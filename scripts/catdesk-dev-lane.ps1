[CmdletBinding()]
param(
    [Parameter(Mandatory = $true, Position = 0)]
    [ValidateSet('status', 'build', 'verify', 'storage-status')]
    [string]$Command,
    # BEGIN_STORAGE_ADMISSION_PARAMETER
    [hashtable]$StorageBudget,
    # END_STORAGE_ADMISSION_PARAMETER
    [ValidateRange(0, [long]::MaxValue)]
    [long]$StorageWarningFreeBytes = 64GB,
    [switch]$UseLocalTarget,
    [string]$LocalTargetBase = ''
)

# T-0478 R1: source-only developer loop, deliberately NOT a runtime launcher.
# This facade never installs CatDesk, starts a daemon, changes production
# configuration, owns the official Secure MCP tunnel, or submits Wake events.
# Source build/test execution remains on the normal operator's Rust toolchain;
# runtime execution is already provided separately by operator web-dev-runtime
# run-backend/run-project-backend; use that existing isolated owner, not a
# duplicate 'run' action or protected production promotion.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Assert-RegularFile([string]$Path) {
    $item = Get-Item -LiteralPath $Path -Force -ErrorAction Stop
    if (-not ($item -is [System.IO.FileInfo]) -or
        ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
        throw 'DEVELOPMENT_INPUT_UNSAFE'
    }
    return $item
}

function Invoke-FixedCommand([string]$Program, [string[]]$Arguments) {
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw 'DEVELOPMENT_COMMAND_FAILED'
    }
}

# BEGIN_STORAGE_ADMISSION_FUNCTIONS
function Invoke-DevLaneStoragePreflight([hashtable]$Budget,[string]$SourceRoot,[string]$TargetRoot,[switch]$DefaultTarget) {
    # Ordinary development only. Never supply a lightweight/reserve/approval
    # override for a compiler workload, or reinterpret a nonzero tool result.
    if ($null -eq $Budget -or $Budget.Count -ne 4 -or
        @('taskId','peakGiB','retainedGiB','rollbackGiB' | Where-Object { !$Budget.ContainsKey($_) }).Count) {
        throw 'DEVELOPMENT_STORAGE_BUDGET_REQUIRED'
    }
    if ($Budget.taskId -isnot [string] -or $Budget.taskId -cnotmatch '\A[A-Za-z0-9][A-Za-z0-9._-]{0,127}\z') {
        throw 'DEVELOPMENT_STORAGE_BUDGET_INVALID'
    }
    $numbers=@{}
    foreach ($key in @('peakGiB','retainedGiB','rollbackGiB')) {
        $value=$Budget[$key]
        if ($value -isnot [int] -and $value -isnot [long] -and $value -isnot [double] -and
            $value -isnot [single] -and $value -isnot [decimal]) { throw 'DEVELOPMENT_STORAGE_BUDGET_INVALID' }
        $value=[double]$value
        if ([double]::IsNaN($value) -or [double]::IsInfinity($value) -or $value -lt 0 -or $value -gt 1048576) {
            throw 'DEVELOPMENT_STORAGE_BUDGET_INVALID'
        }
        $numbers[$key]=$value
    }
    if ($numbers.peakGiB -le 0 -or $numbers.retainedGiB -gt $numbers.peakGiB) {
        throw 'DEVELOPMENT_STORAGE_BUDGET_INVALID'
    }
    $roots=@([IO.Path]::GetFullPath($SourceRoot),[IO.Path]::GetFullPath($TargetRoot))
    if (@($roots | Where-Object { [IO.Path]::GetPathRoot($_) -ine 'C:\' }).Count) {
        throw 'DEVELOPMENT_STORAGE_VOLUME_UNQUALIFIED'
    }
    $profile=[Environment]::GetFolderPath([Environment+SpecialFolder]::UserProfile)
    if ($DefaultTarget) {
        # Reuse the existing redirect policy instead of assuming that Cargo's
        # inherited environment/config still writes to source/target.
        Assert-DevLaneLocalEnvironment @(Get-ChildItem Env:)
        $cursor=$roots[0]
        while ($cursor) {
            foreach ($name in @('config','config.toml')) {
                if (Test-Path -LiteralPath (Join-Path $cursor ('.cargo\'+$name))) { throw 'DEVELOPMENT_STORAGE_TARGET_UNQUALIFIED' }
            }
            $parent=[IO.Directory]::GetParent($cursor);$cursor=if($null -eq $parent){$null}else{$parent.FullName}
        }
        foreach ($name in @('config','config.toml')) {
            if (Test-Path -LiteralPath (Join-Path $profile ('.cargo\'+$name))) { throw 'DEVELOPMENT_STORAGE_TARGET_UNQUALIFIED' }
        }
    }
    $governance=Join-Path $profile 'Documents\Codex\StorageGovernance'
    $guard=Join-Path $governance 'storage_guard.py'
    try {
        $null=Assert-RegularFile $guard
        $null=Assert-RegularFile (Join-Path $governance 'STORAGE_POLICY.md')
    } catch { throw 'DEVELOPMENT_STORAGE_GUARD_UNAVAILABLE' }
    $culture=[Globalization.CultureInfo]::InvariantCulture
    $arguments=@('-I','-B',$guard,'preflight','--owner','CatDesk','--task-id',$Budget.taskId,
        '--peak-gib',$numbers.peakGiB.ToString('R',$culture),
        '--retained-gib',$numbers.retainedGiB.ToString('R',$culture),
        '--rollback-gib',$numbers.rollbackGiB.ToString('R',$culture),
        '--write-root',$roots[0],'--write-root',$roots[1],'--reuse-root',$roots[1])
    try {
        $PSNativeCommandUseErrorActionPreference=$false
        $raw=@(& python @arguments 2>$null)
        $code=$LASTEXITCODE
        if ($code -notin @(0,2) -or $raw.Count -ne 1 -or ([string]$raw[0]).Length -gt 32768) { throw 'INVALID_RECEIPT' }
        $receipt=[string]$raw[0] | ConvertFrom-Json -ErrorAction Stop
        $observed=[DateTimeOffset]::MinValue
        # Core can deserialize ISO JSON timestamps as DateTime; Desktop leaves
        # strings. Never round-trip either through the caller's locale.
        if ($receipt.observed_at -is [DateTimeOffset]) { $observed=$receipt.observed_at }
        elseif ($receipt.observed_at -is [DateTime]) { $observed=[DateTimeOffset]$receipt.observed_at }
        elseif (![DateTimeOffset]::TryParse([string]$receipt.observed_at,$culture,[Globalization.DateTimeStyles]::None,[ref]$observed)) {
            throw 'INVALID_RECEIPT'
        }
        if ($receipt.admitted -isnot [bool] -or $receipt.heavy -isnot [bool] -or !$receipt.heavy -or
            $receipt.owner -cne 'CatDesk' -or $receipt.task_id -cne $Budget.taskId -or
            $receipt.reserve_bytes -ne 50GB -or $receipt.authorization_reference -or
            @($receipt.write_roots).Count -ne 2 -or
            $receipt.write_roots[0] -cne $roots[0] -or $receipt.write_roots[1] -cne $roots[1] -or
            (($code -eq 0) -ne $receipt.admitted)) { throw 'INVALID_RECEIPT' }
        foreach ($pair in @(@('peakGiB','peak_additional_bytes'),@('retainedGiB','expected_retained_bytes'),@('rollbackGiB','rollback_bytes'))) {
            if ($receipt.($pair[1]) -ne [long][Math]::Truncate($numbers[$pair[0]]*1GB)) { throw 'INVALID_RECEIPT' }
        }
        $reasons=@($receipt.reasons)
        if ($reasons.Count -gt 8 -or ($receipt.admitted -and $reasons.Count) -or (!$receipt.admitted -and !$reasons.Count) -or
            @($reasons | Where-Object { $_ -isnot [string] -or $_ -cnotmatch '\A[A-Z_]{1,96}\z' }).Count -or
            ($receipt.free_bytes -isnot [long] -and $receipt.free_bytes -isnot [int]) -or $receipt.free_bytes -lt 0) {
            throw 'INVALID_RECEIPT'
        }
        # A bounded receipt remains available to a caller's private stderr log.
        # Never export tool exceptions or the private workspace/write-root paths.
        [Console]::Error.WriteLine((([ordered]@{schemaVersion=1;mode='DEVELOPMENT_STORAGE_ADMISSION';
            observedUtc=$observed.ToUniversalTime().ToString('o');taskId=$Budget.taskId;admitted=$receipt.admitted;freeBytes=$receipt.free_bytes;
            peakAdditionalBytes=$receipt.peak_additional_bytes;retainedBytes=$receipt.expected_retained_bytes;
            rollbackBytes=$receipt.rollback_bytes;reserveBytes=$receipt.reserve_bytes;
            reasons=$reasons;automaticCleanupAuthorized=$false}) | ConvertTo-Json -Compress))
    } catch { throw 'DEVELOPMENT_STORAGE_ADMISSION_UNAVAILABLE' }
    if (!$receipt.admitted) { throw 'DEVELOPMENT_STORAGE_ADMISSION_REFUSED' }
}
# END_STORAGE_ADMISSION_FUNCTIONS

function Invoke-VerificationCommands {
    # Verification explicitly disables incremental object generation.
    # Override only this process for the synchronous verification commands,
    # then restore the caller's prior value on both success and failure.
    $priorIncremental = Get-Item -LiteralPath 'Env:CARGO_INCREMENTAL' -ErrorAction SilentlyContinue
    $hadIncremental = $null -ne $priorIncremental
    $priorIncrementalValue = if ($hadIncremental) { [string]$priorIncremental.Value } else { $null }
    try {
        $env:CARGO_INCREMENTAL = '0'
        # Documentation continuity is source-only and works with CatDesk down.
        # It cannot grant installation, review, or runtime acceptance authority.
        Invoke-FixedCommand 'python' @('-I', '-B', 'scripts/catdesk_docs.py', 'check')
        Invoke-FixedCommand 'cargo' @('fmt', '--all', '--', '--check')
        Invoke-FixedCommand 'cargo' @('clippy', '--locked', '--offline', '--workspace', '--all-targets', '--all-features', '--', '-D', 'warnings')
        Invoke-FixedCommand 'cargo' @('test', '--locked', '--offline', '--bin', 'catdesk')
    } finally {
        if ($hadIncremental) {
            Set-Item -LiteralPath 'Env:CARGO_INCREMENTAL' -Value $priorIncrementalValue
        } else {
            $env:CARGO_INCREMENTAL = $null
        }
    }
}

function Write-DevLaneStorageAdvisory([string]$SourceRoot, [long]$WarningFreeBytes) {
    # This is a nonfatal reference-volume warning, never build admission.
    # Zero disables automatic observation, including its bounded query.
    if ($WarningFreeBytes -eq 0) { return }
    try {
        $status = Get-DevLaneStorageStatus -SourceRoot $SourceRoot -WarningFreeBytes $WarningFreeBytes
        if ($status.state -ceq 'AVAILABLE' -and !$status.warning) { return }
        $notice = [ordered]@{
            schemaVersion = 1
            mode = 'DEVELOPMENT_STORAGE_ADVISORY'
            reason = 'REFERENCE_VOLUME_COUNTER_UNAVAILABLE'
            availableFreeBytes = $null
            warningFreeBytes = $WarningFreeBytes
            referenceOnly = $true
            effectiveCargoTargetVerified = $false
            admissionGate = $false
        }
        if ($status.state -ceq 'AVAILABLE' -and $status.warning) {
            $notice.reason = 'REFERENCE_VOLUME_LOW_FREE_SPACE'
            $notice.availableFreeBytes = $status.availableFreeBytes
        }
        [Console]::Error.WriteLine(($notice | ConvertTo-Json -Compress))
    } catch {
        # Query, serialization and stderr failures must not change Cargo's
        # invocation, stdout receipt, exit status, exception or environment.
    }
}

function Read-DevLaneVolume([string]$DriveLetter) {
    Get-CimInstance -ClassName Win32_Volume -Filter ("DriveLetter='{0}'" -f $DriveLetter) -OperationTimeoutSec 3 -ErrorAction Stop
}

function Get-DevLaneStorageStatus([string]$SourceRoot, [long]$WarningFreeBytes) {
    $report = [ordered]@{
        schemaVersion = 1
        mode = 'DEVELOPMENT_STORAGE_ADVISORY'
        observedUtc = [DateTimeOffset]::UtcNow.ToString('o')
        referenceTargetPath = [IO.Path]::GetFullPath((Join-Path $SourceRoot 'target'))
        effectiveCargoTargetVerified = $false
        volumeRoot = $null
        volumeId = $null
        availableFreeBytes = $null
        capacityBytes = $null
        warningFreeBytes = $WarningFreeBytes
        warning = $null
        state = 'UNAVAILABLE'
        reason = 'STORAGE_COUNTER_UNAVAILABLE'
        comparisonSemantics = 'BACKGROUND_INCLUSIVE_VOLUME_DELTA_NOT_BUILD_OR_TARGET_ALLOCATION'
        directoryScanPerformed = $false
        admissionGate = $false
    }
    try {
        $volumeRoot = [IO.Path]::GetPathRoot($report.referenceTargetPath)
        # Query one local volume only; never interpolate an arbitrary path into WQL.
        if ($volumeRoot -cnotmatch '\A[A-Za-z]:\\\z') { throw 'UNSUPPORTED_VOLUME' }
        $report.volumeRoot = $volumeRoot
        $volumes = @(Read-DevLaneVolume $volumeRoot.Substring(0, 2))
        if ($volumes.Count -ne 1) { throw 'AMBIGUOUS_VOLUME' }
        $volume = $volumes[0]
        $free = [uint64]0; $capacity = [uint64]0
        if (-not [uint64]::TryParse([string]$volume.FreeSpace, [ref]$free) -or
            -not [uint64]::TryParse([string]$volume.Capacity, [ref]$capacity) -or
            $capacity -eq 0 -or $free -gt $capacity -or
            $volume.DeviceID -isnot [string] -or
            $volume.DeviceID -notmatch '\A\\\\\?\\Volume\{[0-9a-fA-F-]{36}\}\\\z') {
            throw 'INVALID_VOLUME_COUNTER'
        }
        $report.volumeId = $volume.DeviceID
        $report.availableFreeBytes = $free
        $report.capacityBytes = $capacity
        $report.warning = $free -lt $WarningFreeBytes
        $report.state = 'AVAILABLE'
        $report.reason = $null
    } catch {
        # Advisory failure never exports provider exceptions or changes command admission.
        $report.state = 'UNAVAILABLE'
    }
    return [pscustomobject]$report
}

# Opt-in cache placement; the default path below is preserved byte-for-byte.
if ($LocalTargetBase -and -not $UseLocalTarget) { throw 'LOCAL_TARGET_BASE_REQUIRES_OPT_IN' }
if ($UseLocalTarget) {
    if ($Command -cnotin @('build', 'verify')) { throw 'LOCAL_TARGET_OPERATION_REFUSED' }
    $localHelper = Join-Path $PSScriptRoot 'catdesk-dev-lane-local-target.ps1'
    $null = Assert-RegularFile $localHelper
    . $localHelper
    Invoke-DevLaneLocalTarget -Command $Command -SourceRoot ([IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))) -WarningFreeBytes $StorageWarningFreeBytes -LocalTargetBase $LocalTargetBase -StorageBudget $StorageBudget
    return
}

$root = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$rootItem = Get-Item -LiteralPath $root -Force -ErrorAction Stop
if (-not ($rootItem -is [System.IO.DirectoryInfo]) -or
    ($rootItem.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
    throw 'DEVELOPMENT_ROOT_UNSAFE'
}
$null = Assert-RegularFile (Join-Path $root 'Cargo.toml')
$null = Assert-RegularFile (Join-Path $root 'Cargo.lock')
$null = Assert-RegularFile (Join-Path $root 'src\main.rs')

if ($Command -eq 'storage-status') {
    Get-DevLaneStorageStatus -SourceRoot $root -WarningFreeBytes $StorageWarningFreeBytes | ConvertTo-Json -Compress
    return
}

# No caller-provided cwd/path, process ID, URL, release image or credentials.
# Git's toplevel must agree with this fixed source root before any work.
Push-Location -LiteralPath $root
try {
    $gitRoot = (& git rev-parse --show-toplevel 2>$null)
    if ($LASTEXITCODE -ne 0 -or -not $gitRoot -or
        -not [string]::Equals(
            [System.IO.Path]::GetFullPath(([string]$gitRoot).Trim().Replace('/', '\')),
            $root,
            [System.StringComparison]::OrdinalIgnoreCase
        )) { throw 'DEVELOPMENT_GIT_ROOT_MISMATCH' }

    $head = (& git rev-parse --verify HEAD 2>$null)
    if ($LASTEXITCODE -ne 0 -or [string]$head -notmatch '^[0-9a-fA-F]{40}$') {
        throw 'DEVELOPMENT_COMMIT_ID_UNAVAILABLE'
    }
    $head = ([string]$head).ToLowerInvariant()
    # BEGIN_STORAGE_ADMISSION_DEFAULT
    if ($Command -cin @('build','verify')) {
        $localHelper=Join-Path $PSScriptRoot 'catdesk-dev-lane-local-target.ps1'
        $null=Assert-RegularFile $localHelper
        . $localHelper
        Invoke-DevLaneStoragePreflight -Budget $StorageBudget -SourceRoot $root -TargetRoot (Join-Path $root 'target') -DefaultTarget
    }
    # END_STORAGE_ADMISSION_DEFAULT
    $binary = Join-Path $root 'target\debug\catdesk.exe'
    $digest = $null
    if (Test-Path -LiteralPath $binary -PathType Leaf) {
        $null = Assert-RegularFile $binary
        $digest = (Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash.ToLowerInvariant()
    }
    if ($Command -eq 'build') {
        Write-DevLaneStorageAdvisory -SourceRoot $root -WarningFreeBytes $StorageWarningFreeBytes
        Invoke-FixedCommand 'cargo' @('build', '--locked', '--offline', '--bin', 'catdesk')
        $null = Assert-RegularFile $binary
        $digest = (Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash.ToLowerInvariant()
    }
    elseif ($Command -eq 'verify') {
        Write-DevLaneStorageAdvisory -SourceRoot $root -WarningFreeBytes $StorageWarningFreeBytes
        Invoke-VerificationCommands
    }

    $dirty = & git status --porcelain
    if ($LASTEXITCODE -ne 0) { throw 'DEVELOPMENT_GIT_STATUS_UNAVAILABLE' }
    [pscustomobject][ordered]@{
        schemaVersion = 1
        mode = 'DEVELOPMENT_SOURCE_ONLY'
        operation = $Command.ToUpperInvariant()
        sourceCommit = $head
        workingTreeClean = (@($dirty | Where-Object { -not [string]::IsNullOrWhiteSpace([string]$_) }).Count -eq 0)
        debugImageSha256 = $digest
        productionInstallationChanged = $false
        daemonOrBrowserStarted = $false
        isolatedRuntimeReady = $false
    } | ConvertTo-Json -Compress
} finally {
    Pop-Location
}
