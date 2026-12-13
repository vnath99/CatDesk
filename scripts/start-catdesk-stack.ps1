[CmdletBinding()]
param(
    [ValidateSet("plan", "recover")][string]$Mode = "plan",
    [string]$Workspace = "",
    [string]$ConfigPath = (Join-Path ([Environment]::GetFolderPath("UserProfile")) ".catdesk\config.toml"),
    [int]$ReadyTimeoutSeconds = 180,
    [string]$ExpectedBuildSha256 = "",
    [string]$RollbackFromSha256 = "",
    [switch]$RollbackFailedPromotion,
    [string]$BuildFingerprintPath = "",
    [string]$TunnelClientPath = "",
    [switch]$BackendOnly,
    [switch]$HandoffBackendOnly,
    [int]$ExpectedOwnerPid,
    [string]$ExpectedOwnerCreatedUtc,
    [switch]$ConfirmRetainedSelection,
    [switch]$Execute
)

$ErrorActionPreference = "Stop"
if ([string]::IsNullOrWhiteSpace($Workspace)) {
    if ([string]::IsNullOrWhiteSpace($PSScriptRoot)) { throw "script root is unavailable" }
    $Workspace = Join-Path $PSScriptRoot ".."
}
if ([string]::IsNullOrWhiteSpace($BuildFingerprintPath)) {
    $BuildFingerprintPath = Join-Path $Workspace "target\release\catdesk.exe.sha256"
}

function Resolve-TrustedBootstrapHelperPath {
    param([string]$Path, [string]$FailureMessage)
    if ([string]::IsNullOrWhiteSpace($Path)) { throw $FailureMessage }
    try { $item = Get-Item -LiteralPath $Path -Force -ErrorAction Stop } catch { throw $FailureMessage }
    if (-not ($item -is [System.IO.FileInfo]) -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) { throw $FailureMessage }
    $expectedPath = [IO.Path]::GetFullPath($Path)
    $resolvedPath = [IO.Path]::GetFullPath($item.FullName)
    if (-not $resolvedPath.Equals($expectedPath,[StringComparison]::OrdinalIgnoreCase)) { throw $FailureMessage }
    return $resolvedPath
}

$releaseRecoveryHelper = Resolve-TrustedBootstrapHelperPath -Path (Join-Path $PSScriptRoot 'catdesk-release-recovery.ps1') -FailureMessage "release recovery helper identity is invalid"
. $releaseRecoveryHelper
$script:BootstrapSeams = @{}
# Tool metadata and current tunnel-client status can legitimately include a
# large generated catalog. Keep capture bounded, but do not reject the known
# healthy runtime merely because its ordinary list/status response exceeds the
# historical 64 KiB threshold.
$script:MaxMcpReplyBytes = 1048576
$script:MaxTunnelClientOutputBytes = 1048576
$script:MaxTunnelClientCommandMilliseconds = 30000
$script:MaxCodexProbeOutputBytes = 65536
$script:MaxCodexProbeMilliseconds = 5000
# T-0333: every helper reachable from one-command recovery has a parent-side
# deadline. Wake repair gets a deliberately larger budget because its own
# native children are independently bounded and may install the pinned venv.
$script:MaxRecoveryHelperOutputBytes = 65536
$script:MaxWakeRuntimeProbeMilliseconds = 5000
$script:MaxWakeRepairMilliseconds = 1500000
$script:MaxOfficialMigrationMilliseconds = 30000
# Windows networking/CIM providers are external observation dependencies. Keep
# their recovery-facing inventory probes behind the same finite child boundary
# used for other one-command recovery helpers.
$script:MaxWindowsInventoryProbeMilliseconds = 5000
$script:MaxWindowsInventoryProbeOutputBytes = 65536
$script:WindowsInventoryProbeHelperPath = Join-Path $PSScriptRoot 'query-catdesk-windows-inventory.ps1'

function Invoke-BootstrapSeam {
    param([string]$Name, [object[]]$Arguments, [scriptblock]$Default)
    if ($script:BootstrapSeams.ContainsKey($Name)) { return & $script:BootstrapSeams[$Name] @Arguments }
    return & $Default @Arguments
}

function Write-RedactedStatus {
    param([string]$State, [string]$Detail, [string]$RecoverySource = '', [string]$Gate = '')
    $result = [ordered]@{ State = $State; Detail = $Detail }
    if ($RecoverySource) { $result.RecoverySource = $RecoverySource }
    if ($Gate) { $result.Gate = $Gate }
    [pscustomobject]$result | ConvertTo-Json -Compress
}

function Test-CatDeskInteractiveDesktop {
    # Session zero and non-interactive hosts must remain daemon-only.  This is
    # intentionally a lifecycle decision, not a GUI ownership mechanism.
    $interactive = Invoke-BootstrapSeam -Name 'GuiInteractiveDesktop' -Arguments @() -Default {
        if (-not [Environment]::UserInteractive) { return $false }
        try {
            $process = Get-Process -Id $PID -ErrorAction Stop
            return [int]$process.SessionId -gt 0
        } catch {
            return $false
        }
    }
    return [bool]$interactive
}

function Resolve-VerifiedInstalledWakeHost {
    param(
        [string]$Root,
        [string]$WakeRoot = (Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'CatDeskWake')
    )
    $selectorPath = Join-Path $Root '.catdesk\wake-bridge\owner.json'
    # Missing means the documented legacy default; all other lookup
    # failures are ambiguous and must not authorize a Python fallback.
    try {
        $selectorItem = Get-Item -LiteralPath $selectorPath -Force -ErrorAction Stop
    } catch [System.Management.Automation.ItemNotFoundException] {
        return $null
    } catch {
        throw 'wake owner selector is unavailable'
    }
    if (-not ($selectorItem -is [System.IO.FileInfo]) -or ($selectorItem.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0 -or $selectorItem.Length -gt 512) {
        throw 'wake owner selector is invalid'
    }
    try { $selector = [IO.File]::ReadAllText($selectorItem.FullName) | ConvertFrom-Json -ErrorAction Stop } catch { throw 'wake owner selector is invalid' }
    if ($selector.schemaVersion -ne 1) { throw 'wake owner selector is invalid' }
    if ([string]$selector.owner -eq 'legacy_python') { return $null }
    if ([string]$selector.owner -ne 'independent_v1') { throw 'wake owner selector is invalid' }

    $pointerPath = Join-Path $WakeRoot 'current.json'
    if (-not (Test-Path -LiteralPath $pointerPath -PathType Leaf)) { throw 'WakeHost installation pointer is unavailable' }
    $pointerItem = Get-Item -LiteralPath $pointerPath -Force -ErrorAction Stop
    if (-not ($pointerItem -is [System.IO.FileInfo]) -or ($pointerItem.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0 -or $pointerItem.Length -gt 4096) {
        throw 'WakeHost installation pointer is invalid'
    }
    try { $pointer = [IO.File]::ReadAllText($pointerItem.FullName) | ConvertFrom-Json -ErrorAction Stop } catch { throw 'WakeHost installation pointer is invalid' }
    if ($pointer.schemaVersion -ne 1 -or $pointer.directory -notmatch '^[A-Za-z0-9][A-Za-z0-9_.-]{0,199}$' -or $pointer.directory.Contains('..') -or [string]$pointer.hostSha256 -notmatch '^[A-Fa-f0-9]{64}$') {
        throw 'WakeHost installation pointer is invalid'
    }
    $wakeHostPath = Resolve-TrustedBootstrapHelperPath -Path (Join-Path $WakeRoot ("versions\" + $pointer.directory + '\CatDeskWakeHost.exe')) -FailureMessage 'WakeHost installed executable identity is invalid'
    $actualHash = (Get-FileHash -LiteralPath $wakeHostPath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actualHash -ne ([string]$pointer.hostSha256).ToLowerInvariant()) { throw 'WakeHost installation hash mismatch' }
    return $wakeHostPath
}

function Start-CatDeskWakeHost {
    param(
        [string]$Root,
        [string]$WakeRoot = (Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'CatDeskWake')
    )
    $wakeHostPath = Resolve-VerifiedInstalledWakeHost -Root $Root -WakeRoot $WakeRoot
    if (-not $wakeHostPath) { return $false }
    Invoke-BootstrapSeam -Name 'WakeHostStart' -Arguments @($wakeHostPath) -Default {
        param($wakeHost)
        # Checking control.json in PowerShell and then calling start would
        # race an operator stop. The selected host owns the complete decision.
        # An older host must yield Wake pending, never an unconditional start.
        $reply = Invoke-BoundedRecoveryHelper -FileName $wakeHost -Arguments @('recover-if-running') -TimeoutMilliseconds 10000 -FailureMessage 'WakeHost conditional recovery unavailable'
        $decision = $reply.Stdout | ConvertFrom-Json -ErrorAction Stop
        if ($decision -isnot [pscustomobject] -or $decision.ok -isnot [bool] -or !$decision.ok -or $decision.runningRequested -isnot [bool]) {
            throw 'WakeHost conditional recovery response invalid'
        }
    }
    return $true
}

function Start-CatDeskBinagotchyGui {
    param($Canonical, [string]$Root)
    if (-not (Test-CatDeskInteractiveDesktop)) { return $false }
    # The native mode has a fixed, zero-parameter contract and owns its own
    # local single-instance/foreground behavior.  It only reads durable
    # observability state; this lifecycle engine remains daemon/tunnel owner.
    Invoke-BootstrapSeam -Name 'GuiLaunch' -Arguments @($Canonical, $Root) -Default {
        param($identity, $workspaceRoot)
        $wakeRoot = Join-Path $env:LOCALAPPDATA 'CatDeskWake'
        $pointerPath = Join-Path $wakeRoot 'current.json'
        if (Test-Path -LiteralPath $pointerPath) {
            $pointer = Get-Content -LiteralPath $pointerPath -Raw | ConvertFrom-Json
            if ($pointer.schemaVersion -ne 1 -or $pointer.directory -notmatch '^[A-Za-z0-9][A-Za-z0-9_.-]{0,199}$' -or $pointer.directory.Contains('..')) { throw 'Binagotchy installation pointer invalid' }
            $companion = Join-Path $wakeRoot ("versions\" + $pointer.directory + '\CatDeskBinagotchy.exe')
            if ((Get-FileHash -LiteralPath $companion -Algorithm SHA256).Hash -ne $pointer.binagotchySha256) { throw 'Binagotchy installation hash mismatch' }
            Start-Process -FilePath $companion -ArgumentList '--catdesk-binagotchy-cli' -WorkingDirectory $workspaceRoot -WindowStyle Normal | Out-Null
            return
        }
        Start-Process -FilePath $identity.Path -ArgumentList '--catdesk-binagotchy-cli' -WorkingDirectory $workspaceRoot -WindowStyle Normal | Out-Null
    }
    return $true
}

function Get-RemainingReadinessMilliseconds {
    param([datetime]$Deadline = [datetime]::MaxValue, [int]$RequestedMilliseconds)
    if ($RequestedMilliseconds -lt 1 -or $RequestedMilliseconds -gt $script:MaxTunnelClientCommandMilliseconds) {
        throw "bounded runtime command timeout is invalid"
    }
    if ($Deadline -eq [datetime]::MaxValue) { return $RequestedMilliseconds }
    $remaining = [int][Math]::Floor(($Deadline - [DateTime]::UtcNow).TotalMilliseconds)
    if ($remaining -lt 1) { throw "readiness deadline elapsed before official runtime command" }
    return [Math]::Min($RequestedMilliseconds, $remaining)
}

function ConvertTo-NativeCommandLineArgument {
    param([string]$Value)
    if ($null -eq $Value -or $Value.Length -eq 0) { return '""' }
    if ($Value -notmatch '[\s"]') { return $Value }
    $escaped = [regex]::Replace($Value, '(\\*)"', '$1$1\"')
    $escaped = [regex]::Replace($escaped, '(\\+)$', '$1$1')
    return '"' + $escaped + '"'
}

function Initialize-BoundedNativeProcessType {
    if ("CatDesk.BoundedNativeProcess" -as [type]) { return }
    Add-Type -TypeDefinition @'
using System;
using System.Diagnostics;
using System.IO;
using System.Text;
using System.Threading.Tasks;
namespace CatDesk {
    public sealed class BoundedNativeResult {
        public string Stdout;
        public string Stderr;
        public bool Overflow;
        public bool TimedOut;
        public bool TerminationFailed;
        public bool OutputDrainTimedOut;
        public int ExitCode;
    }
    internal sealed class BoundedCapture {
        internal string Text;
        internal bool Overflow;
    }
    public static class BoundedNativeProcess {
        private static BoundedCapture Read(StreamReader reader, int maximum) {
            var text = new StringBuilder();
            var buffer = new char[4096];
            var total = 0;
            var overflow = false;
            int read;
            while ((read = reader.Read(buffer, 0, buffer.Length)) > 0) {
                total += Encoding.UTF8.GetByteCount(buffer, 0, read);
                if (total > maximum) { overflow = true; continue; }
                text.Append(buffer, 0, read);
            }
            return new BoundedCapture { Text = text.ToString(), Overflow = overflow };
        }
        public static BoundedNativeResult Run(string fileName, string arguments, int timeoutMilliseconds, int maximumOutputBytes) {
            var start = new ProcessStartInfo(fileName, arguments);
            start.UseShellExecute = false;
            start.CreateNoWindow = true;
            start.RedirectStandardInput = true;
            start.RedirectStandardOutput = true;
            start.RedirectStandardError = true;
            using (var process = Process.Start(start)) {
                if (process == null) throw new InvalidOperationException("official runtime command did not start");
                process.StandardInput.Close();
                var stdout = Task.Factory.StartNew(() => Read(process.StandardOutput, maximumOutputBytes));
                var stderr = Task.Factory.StartNew(() => Read(process.StandardError, maximumOutputBytes));
                var timedOut = !process.WaitForExit(timeoutMilliseconds);
                if (timedOut) {
                    try { process.Kill(); } catch (InvalidOperationException) {}
                    // `Kill()` is best-effort on older Windows/.NET hosts. Never
                    // turn its post-kill wait into an unbounded lifecycle hang:
                    // this is a one-shot status child, not the external runtime.
                    if (!process.WaitForExit(2000)) {
                        return new BoundedNativeResult {
                            TimedOut = true,
                            TerminationFailed = true,
                            ExitCode = -1,
                            Stdout = "",
                            Stderr = "",
                        };
                    }
                }
                if (timedOut) {
                    // A wrapper process can exit while one of its children still
                    // inherits the redirected pipe handles. Never convert the
                    // bounded process timeout into an unbounded capture drain.
                    return new BoundedNativeResult {
                        TimedOut = true,
                        ExitCode = process.ExitCode,
                        Stdout = "",
                        Stderr = "",
                    };
                }
                // Process exit is not sufficient to prove the redirected streams
                // are closed: a descendant can inherit those handles after its
                // wrapper exits. Bound the successful-parent drain as well, and
                // fail closed rather than accept potentially incomplete output.
                if (!Task.WaitAll(new Task[] { stdout, stderr }, 2000)) {
                    return new BoundedNativeResult {
                        TimedOut = false,
                        OutputDrainTimedOut = true,
                        ExitCode = process.ExitCode,
                        Stdout = "",
                        Stderr = "",
                    };
                }
                return new BoundedNativeResult {
                    Stdout = stdout.Result.Text,
                    Stderr = stderr.Result.Text,
                    Overflow = stdout.Result.Overflow || stderr.Result.Overflow,
                    TimedOut = false,
                    OutputDrainTimedOut = false,
                    ExitCode = process.ExitCode,
                };
            }
        }
    }
}
'@
}

function Invoke-BoundedTunnelClient {
    param([string]$ClientPath, [string[]]$Arguments, [int]$TimeoutMilliseconds)
    if (-not $ClientPath -or -not (Test-Path -LiteralPath $ClientPath -PathType Leaf)) {
        throw "official runtime client unavailable"
    }
    if ($TimeoutMilliseconds -lt 1 -or $TimeoutMilliseconds -gt $script:MaxTunnelClientCommandMilliseconds) {
        throw "bounded runtime command timeout is invalid"
    }
    Initialize-BoundedNativeProcessType
    $commandLine = [string]::Join(" ", @($Arguments | ForEach-Object { ConvertTo-NativeCommandLineArgument -Value $_ }))
    $result = [CatDesk.BoundedNativeProcess]::Run($ClientPath, $commandLine, $TimeoutMilliseconds, $script:MaxTunnelClientOutputBytes)
    if ($result.TimedOut) {
        if ($result.TerminationFailed) { throw "official runtime command exceeded bounded timeout and did not terminate" }
        throw "official runtime command exceeded bounded timeout and was killed"
    }
    if ($result.OutputDrainTimedOut) { throw "official runtime command output drain exceeded bounded timeout" }
    if ($result.Overflow) { throw "official runtime command output exceeded bounded capture" }
    if ($result.ExitCode -ne 0) { throw "official runtime command failed" }
    return [pscustomobject]@{ Stdout = $result.Stdout; Stderr = $result.Stderr }
}

function Invoke-SilentLoopbackHttp {
    param([string]$Uri, [string]$Method = "Get", [string]$ContentType = "", [string]$Body = "", [int]$TimeoutSeconds = 5, [hashtable]$Headers = @{})
    $priorProgressPreference = $ProgressPreference
    try {
        $ProgressPreference = "SilentlyContinue"
        if ($Method -eq "Post") {
            return Invoke-WebRequest -Uri $Uri -Method Post -ContentType $ContentType -Body $Body -Headers $Headers -UseBasicParsing -MaximumRedirection 0 -TimeoutSec $TimeoutSeconds
        }
        return Invoke-WebRequest -Uri $Uri -Headers $Headers -UseBasicParsing -MaximumRedirection 0 -TimeoutSec $TimeoutSeconds
    } finally {
        $ProgressPreference = $priorProgressPreference
    }
}

function Get-VerifiedBuildFingerprint {
    param([string]$FingerprintPath)
    $item = Get-Item -LiteralPath $FingerprintPath -Force -ErrorAction SilentlyContinue
    if ($item -isnot [IO.FileInfo]) { throw "verified release fingerprint is unavailable" }
    if ($item.Length -lt 1 -or $item.Length -gt 128 -or
        ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw "verified release fingerprint is malformed" }
    $candidate = [IO.File]::ReadAllText($item.FullName).Trim()
    if ($candidate -notmatch '^[A-Fa-f0-9]{64}$') { throw "verified release fingerprint is malformed" }
    return $candidate.ToLowerInvariant()
}

function Get-RequestedCatDeskFingerprint([string]$Root, [string]$ExpectedHash, [string]$FingerprintPath) {
    $expected = $ExpectedHash.Trim().ToLowerInvariant()
    if ($expected -and $expected -cnotmatch '^[a-f0-9]{64}$') { throw "verified release fingerprint is malformed" }
    if ($FingerprintPath) {
        $canonical = Join-Path $Root 'target\release\catdesk.exe.sha256'
        $reference = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($FingerprintPath)
        if (-not $reference.Equals($canonical, [StringComparison]::OrdinalIgnoreCase)) {
            $recorded = Get-VerifiedBuildFingerprint -FingerprintPath $reference
            if ($expected -and $recorded -cne $expected) { throw "canonical CatDesk build fingerprint did not match" }
            return $recorded
        }
    }
    return $expected
}

function Get-CanonicalCatDeskIdentity {
    param([string]$Root, [string]$ExpectedHash, [string]$FingerprintPath)
    $rootPath = Resolve-CatDeskRecoveryRoot $Root
    $path = Join-Path $rootPath "target\release\catdesk.exe"
    try {
        $path = Assert-CatDeskRecoveryContainedPath $rootPath $path 'canonical release binary' -AllowMissingLeaf
        $manifest = Assert-CatDeskRecoveryContainedPath $rootPath "$path.sha256" 'canonical release fingerprint' -AllowMissingLeaf
    } catch { throw "canonical CatDesk release path is unsafe" }
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { throw "canonical CatDesk executable is unavailable" }
    $expected = Get-RequestedCatDeskFingerprint $rootPath $ExpectedHash $FingerprintPath
    $recorded = Get-VerifiedBuildFingerprint -FingerprintPath $manifest
    $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $path).Hash.ToLowerInvariant()
    if ($hash -cne $recorded -or ($expected -and $hash -cne $expected)) {
        throw "canonical CatDesk build fingerprint did not match"
    }
    [pscustomobject]@{ Path = $path; Sha256 = $hash }
}

function Read-OfficialRuntimeProcessMode {
    param([string]$Path)
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { return "MISSING" }
    $text = [IO.File]::ReadAllText($Path); if ($text.Length -gt 1048576) { throw "config is too large" }
    $lines = [regex]::Split($text, "`r?`n"); $sections = @()
    for ($i=0; $i -lt $lines.Count; $i++) { $t=$lines[$i].Trim(); if ($t.StartsWith("[") -and $t -notmatch '^\[[A-Za-z0-9_.-]+\]\s*(#.*)?$') { throw "config is malformed" }; if ($t -match '^\[([A-Za-z0-9_.-]+)\]\s*(?:#.*)?$') { $sections += [pscustomobject]@{Name=$Matches[1];Start=$i} } }
    $tunnel=@($sections|Where-Object Name -eq "tunnel"); $openai=@($sections|Where-Object Name -eq "openai_tunnel")
    if ($tunnel.Count -ne 1 -or $openai.Count -ne 1) { throw "config tunnel sections are ambiguous" }
    $endFor={param($section) $next=@($sections|Where-Object Start -gt $section.Start|Select-Object -First 1).Start; if ($null -eq $next) {$lines.Count} else {$next}}
    $tunnelEnd=&$endFor $tunnel[0]; $m=@(); for($i=$tunnel[0].Start+1;$i -lt $tunnelEnd;$i++){if($lines[$i].Trim() -match '^mode\s*=\s*"([^"]+)"\s*(?:#.*)?$'){$m+=$Matches[1]}}
    if ($m.Count -ne 1 -or $m[0] -ne "openai_secure_tunnel") { throw "config is not an unambiguous secure tunnel configuration" }
    $openaiEnd=&$endFor $openai[0]; $p=@(); for($i=$openai[0].Start+1;$i -lt $openaiEnd;$i++){if($lines[$i].Trim() -match '^process_mode\s*=\s*"([^"]+)"\s*(?:#.*)?$'){$p+=$Matches[1]}}
    if ($p.Count -ne 1) { throw "config process mode is missing or ambiguous" }; return $p[0]
}

function Get-ConfiguredRuntimeAlias {
    param([string]$Path)
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { throw "runtime alias is unavailable" }
    $text=[IO.File]::ReadAllText($Path);if($text.Length -gt 1048576){throw "runtime alias is invalid"}
    $section="";$sections=0;$aliases=@()
    foreach($line in [regex]::Split($text,"`r?`n")){$trim=$line.Trim();if($trim -match '^\[([A-Za-z0-9_.-]+)\]\s*(?:#.*)?$'){$section=$Matches[1];if($section -eq "openai_tunnel"){$sections++};continue};if($section -eq "openai_tunnel" -and $trim -match '^runtime_alias\s*=\s*"([^"]+)"\s*(?:#.*)?$'){$aliases+=$Matches[1]}}
    if($sections -ne 1 -or $aliases.Count -gt 1){throw "runtime alias is invalid"}
    $alias=if($aliases.Count -eq 0){"catdesk-local"}else{$aliases[0].Trim()}
    if($alias -notmatch '^[A-Za-z0-9_.-]{1,64}$'){throw "runtime alias is invalid"}
    return $alias
}

function Find-TunnelClient {
    param([string]$ExplicitPath, [string]$UserProfilePath = ([Environment]::GetFolderPath("UserProfile")))
    # Recovery must not grant executable-selection authority to caller PATH.
    # An explicit operator-supplied path is authoritative by construction.
    if($ExplicitPath){
        if(Test-Path -LiteralPath $ExplicitPath -PathType Leaf){return (Resolve-Path -LiteralPath $ExplicitPath -ErrorAction Stop).Path}
        return $null
    }
    # Default discovery is durable CatDesk authority, not an operator override.
    # Reject leaf reparse points and path-identity drift before allowing the
    # client to attest the externally owned official runtime.
    foreach($candidate in @(
        (Join-Path $UserProfilePath ".catdesk\tools\tunnel-client\current\tunnel-client.exe"),
        (Join-Path $UserProfilePath ".catdesk\tools\tunnel-client\tunnel-client.exe")
    )){
        if(-not(Test-Path -LiteralPath $candidate -PathType Leaf)){continue}
        try{$item=Get-Item -LiteralPath $candidate -Force -ErrorAction Stop}catch{continue}
        if(-not($item -is [System.IO.FileInfo])){continue}
        if(($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0){continue}
        $expectedPath=[IO.Path]::GetFullPath($candidate)
        $resolvedPath=[IO.Path]::GetFullPath($item.FullName)
        if(-not $resolvedPath.Equals($expectedPath,[StringComparison]::OrdinalIgnoreCase)){continue}
        return $resolvedPath
    }
    return $null
}

function Get-ConfiguredLocalMcp {
    param([string]$Path, [IO.FileStream]$PinnedFile)
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { throw "configured local MCP endpoint is unavailable" }
    if ($null -ne $PinnedFile) {
        if (-not $PinnedFile.CanRead -or $PinnedFile.Length -gt 1048576 -or
            $PinnedFile.Name -ine [IO.Path]::GetFullPath($Path)) { throw 'configured local MCP endpoint is invalid' }
        $PinnedFile.Position = 0
        $reader = [IO.StreamReader]::new($PinnedFile, [Text.UTF8Encoding]::new($false, $true), $true, 4096, $true)
        try { $text = $reader.ReadToEnd() } finally { $reader.Dispose() }
    } else {
        $text = [IO.File]::ReadAllText($Path)
    }
    if ($text.Length -gt 1048576) { throw 'configured local MCP endpoint is invalid' }
    $section=""; $sections=0; $bindHost=$null; $port=$null; $route=$null
    foreach($line in [regex]::Split($text,"`r?`n")) {
        $trim=$line.Trim()
        if ($null -ne $PinnedFile) {
            if ($trim.StartsWith('#')) { continue }
            # Multi-line strings and unsupported table syntax cannot supply endpoint authority.
            if ($trim.Contains('"""') -or $trim.Contains(([string][char]39 * 3)) -or
                ($trim.StartsWith('[') -and $trim -cnotmatch '^\[[A-Za-z0-9_.-]+\]\s*(?:#.*)?$')) {
                throw 'configured local MCP endpoint is invalid'
            }
        }
        if($trim -match '^\[([A-Za-z0-9_.-]+)\]\s*(?:#.*)?$') {$section=$Matches[1];if($section -ceq "mcp"){$sections++};continue}
        if ($null -ne $PinnedFile -and $trim -and
            ($section -ceq 'mcp' -or $section -ceq '') -and $trim -cnotmatch '^[A-Za-z0-9_-]+\s*=') {
            # Quoted, escaped or dotted names can redefine an apparent simple key.
            throw 'configured local MCP endpoint is invalid'
        }
        if($section -cne "mcp"){continue}
        if($trim -cmatch '^bind_host\s*=\s*"([^"]+)"\s*(?:#.*)?$'){if($null -ne $bindHost){throw "configured local MCP endpoint is invalid"};$bindHost=$Matches[1];continue}
        if($trim -cmatch '^port\s*=\s*(\d+)\s*(?:#.*)?$'){if($null -ne $port){throw "configured local MCP endpoint is invalid"};$digits=$Matches[1];if ($null -ne $PinnedFile -and $digits -cnotmatch '^[1-9][0-9]{0,4}$'){throw 'configured local MCP endpoint is invalid'};$port=[int]$digits;continue}
        if($trim -cmatch '^route_id\s*=\s*"([^"]+)"\s*(?:#.*)?$'){if($null -ne $route){throw "configured local MCP endpoint is invalid"};$route=$Matches[1];continue}
        if ($null -ne $PinnedFile -and $trim -match '^(?:bind_host|port|route_id)\b') {
            throw 'configured local MCP endpoint is invalid'
        }
    }
    if($sections -ne 1 -or $bindHost -notin @("127.0.0.1","localhost","::1") -or $port -lt 1 -or $port -gt 65535 -or $route -notmatch '^[A-Za-z0-9_-]{24,96}$'){throw "configured local MCP endpoint is invalid"}
    if ($null -ne $PinnedFile -and ($bindHost -cne '127.0.0.1' -or $route -match 'placeholder|redacted')) {
        throw 'configured local MCP endpoint is invalid'
    }
    $authority=if($bindHost -eq "::1"){"[$bindHost]"}else{$bindHost}
    [pscustomobject]@{Port=$port; Uri="http://$authority`:$port/$route/mcp"}
}

function Get-LoopbackCatDeskListener {
    param([int]$Port, $Canonical)
    Invoke-BootstrapSeam -Name "Listener" -Arguments @($Port,$Canonical) -Default {
        param($probePort,$identity)
        # Windows can legitimately expose one IPv4 and one IPv6 loopback Listen
        # row for the same process. Bound the accepted shape to that dual-stack
        # pair, then require every row to have the same owner before trusting the
        # exact process/path/hash identity. Distinct owners or a third row remain
        # ambiguous and fail closed.
        $listeners=@(Invoke-BoundedWindowsInventoryProbe -Mode Listener -Port $probePort)
        if($listeners.Count -gt 2){throw "multiple local MCP listeners are ambiguous"}; if($listeners.Count -eq 0){return $null}
        $ownerPids=@($listeners|ForEach-Object{[int]$_.OwningProcess}|Select-Object -Unique)
        if($ownerPids.Count -ne 1){throw "multiple local MCP listeners are ambiguous"}
        $ownerPid=[int]$ownerPids[0]
        $rows=@(Invoke-BoundedWindowsInventoryProbe -Mode Process -ProcessId $ownerPid)
        if($rows.Count -ne 1){throw "local MCP port is not a verifiable CatDesk process"}
        $row=$rows[0];$creationTimeUtc=$null
        try{$creationTimeUtc=([DateTime]$row.CreationDate).ToUniversalTime().ToString('o')}catch{}
        $executablePath=[string]$row.ExecutablePath;$commandLine=[string]$row.CommandLine
        if([string]$row.Name -ne 'catdesk.exe' -or $ownerPid -lt 1 -or [string]::IsNullOrWhiteSpace($creationTimeUtc) -or [string]::IsNullOrWhiteSpace($executablePath) -or $commandLine -notmatch '(?i)(?:^|\s)--catdesk-daemon(?:\s|$)'){throw "local MCP port is not a verifiable CatDesk process"}
        $actual=(Resolve-Path -LiteralPath $executablePath -ErrorAction Stop).Path;$actualHash=(Get-FileHash -Algorithm SHA256 -LiteralPath $actual).Hash.ToLowerInvariant()
        $ownerMode = if ($commandLine -cmatch '\s--catdesk-daemon\s+--backend-only\s*$') {
            'BACKEND_ONLY'
        } elseif ($commandLine -cmatch '\s--catdesk-daemon\s*$') {
            'FULL_STACK'
        } else {
            'UNVERIFIED'
        }
        [pscustomobject]@{ListenAddresses=@($listeners | ForEach-Object { $_.LocalAddress });Pid=$ownerPid;CreationTimeUtc=$creationTimeUtc;Path=$actual;Sha256=$actualHash;MatchesCanonical=($actual.Equals([string]$identity.Path,[StringComparison]::OrdinalIgnoreCase) -and $actualHash -eq [string]$identity.Sha256);OwnerMode=$ownerMode}
    }
}

function Test-CatDeskPinnedProcessMatchesRecoveryIdentity {
    param($Process,[string]$SelectedCreation,[string]$SelectedPath)
    try {
        # Force the OS handle first; StartTime/Path are then observations of the
        # exact pinned process object rather than a second PID-only lookup.
        $null=$Process.Handle
        # Win32_Process.CreationDate is exposed at microsecond precision while
        # Process.StartTime can retain 100ns ticks. Normalize both to the CIM
        # precision boundary; this preserves instance identity without rejecting
        # the same process for sub-microsecond representation loss.
        $selectedTicks=[DateTime]::Parse($SelectedCreation).ToUniversalTime().Ticks
        $processTicks=$Process.StartTime.ToUniversalTime().Ticks
        $selectedMicros=[long]($selectedTicks - ($selectedTicks % 10))
        $processMicros=[long]($processTicks - ($processTicks % 10))
        $sameCreation=($selectedMicros -eq $processMicros)
        $processPath=(Resolve-Path -LiteralPath $Process.Path -ErrorAction Stop).Path
        return ($sameCreation -and $processPath.Equals($SelectedPath,[StringComparison]::OrdinalIgnoreCase))
    } catch {
        return $false
    }
}

function Get-CatDeskListenerProcessInstanceForRecovery {
    param($Candidate)
    return Invoke-BootstrapSeam -Name 'ListenerProcessInstance' -Arguments @($Candidate) -Default {
        param($selected)
        $processId=[int]$selected.Pid;$selectedCreation=[string]$selected.CreationTimeUtc;$selectedPath=[string]$selected.Path;$selectedHash=[string]$selected.Sha256
        if($processId -lt 1 -or [string]::IsNullOrWhiteSpace($selectedCreation) -or [string]::IsNullOrWhiteSpace($selectedPath) -or $selectedHash -notmatch '^[a-f0-9]{64}$'){throw "CatDesk listener process instance is ambiguous"}
        $rows=@(Invoke-BoundedWindowsInventoryProbe -Mode Process -ProcessId $processId)
        if($rows.Count -eq 0){return $null};if($rows.Count -ne 1){throw "CatDesk listener process instance is ambiguous"}
        $row=$rows[0];$currentCreation=$null
        try{$currentCreation=([DateTime]$row.CreationDate).ToUniversalTime().ToString('o')}catch{}
        $executablePath=[string]$row.ExecutablePath;$commandLine=[string]$row.CommandLine
        if([string]$row.Name -ne 'catdesk.exe' -or $currentCreation -ne $selectedCreation -or [string]::IsNullOrWhiteSpace($executablePath) -or $commandLine -notmatch '(?i)(?:^|\s)--catdesk-daemon(?:\s|$)'){throw "CatDesk listener process instance changed before recovery mutation"}
        try{
            $actualPath=(Resolve-Path -LiteralPath $executablePath -ErrorAction Stop).Path;$actualHash=(Get-FileHash -Algorithm SHA256 -LiteralPath $actualPath).Hash.ToLowerInvariant()
            if(-not $actualPath.Equals($selectedPath,[StringComparison]::OrdinalIgnoreCase) -or $actualHash -ne $selectedHash){throw 'identity mismatch'}
            $process=Get-Process -Id $processId -ErrorAction Stop
            if(-not(Test-CatDeskPinnedProcessMatchesRecoveryIdentity -Process $process -SelectedCreation $selectedCreation -SelectedPath $selectedPath)){throw 'identity mismatch'}
            return $process
        }catch{
            if($_.Exception.Message -eq 'identity mismatch'){throw "CatDesk listener process instance changed before recovery mutation"}
            throw "CatDesk listener process instance is ambiguous"
        }
    }
}

function Test-CatDeskListenerStillMatchesRecoveryCandidate {
    param($LocalMcp,$Canonical,$Candidate)
    $current=Get-LoopbackCatDeskListener -Port $LocalMcp.Port -Canonical $Canonical
    if($null -eq $current){return $true}
    return ([int]$current.Pid -eq [int]$Candidate.Pid -and [string]$current.CreationTimeUtc -eq [string]$Candidate.CreationTimeUtc -and [string]$current.Path -eq [string]$Candidate.Path -and [string]$current.Sha256 -eq [string]$Candidate.Sha256)
}

function Stop-CatDeskListenerProcessForRecovery {
    param($LocalMcp,$Canonical,$Candidate,[string]$FailureMessage)
    $process=Get-CatDeskListenerProcessInstanceForRecovery -Candidate $Candidate
    if($null -eq $process){return $false}
    if(-not(Test-CatDeskListenerStillMatchesRecoveryCandidate -LocalMcp $LocalMcp -Canonical $Canonical -Candidate $Candidate)){throw "CatDesk listener changed before recovery mutation"}
    try{$process.Kill()}catch [InvalidOperationException]{return $true}
    if(-not $process.WaitForExit(30000)){throw $FailureMessage}
    return $true
}

function Get-CatDeskDaemonProcessCandidates {
    param($Canonical)
    return @(Invoke-BootstrapSeam -Name "DaemonProcesses" -Arguments @($Canonical) -Default {
        param($identity)
        # A process name alone is never recovery authority.  Inspect only bounded
        # catdesk.exe rows, require the fixed daemon token, then bind each candidate
        # to the exact canonical path+hash before any stop decision is possible.
        # Scan enough rows to account for normal concurrent CatDesk processes
        # before applying the exact daemon-token/path/hash filter. Truncating
        # an arbitrary first handful can silently miss the only stale canonical
        # daemon on a busy host. The one-extra-row shape keeps enumeration
        # bounded while making an overload explicitly ambiguous and fail-closed.
        $rows = @(Invoke-BoundedWindowsInventoryProbe -Mode Daemons)
        if ($rows.Count -gt 64) { throw "too many CatDesk process rows are ambiguous" }
        $candidates = @()
        foreach ($row in $rows) {
            $commandLine = [string]$row.CommandLine
            if ($commandLine -notmatch '(?i)(?:^|\s)--catdesk-daemon(?:\s|$)') { continue }
            $processId = [int]$row.ProcessId
            $executablePath = [string]$row.ExecutablePath
            $creationTimeUtc = $null
            try { $creationTimeUtc = ([DateTime]$row.CreationDate).ToUniversalTime().ToString('o') } catch {}
            if ($processId -lt 1 -or [string]::IsNullOrWhiteSpace($executablePath) -or [string]::IsNullOrWhiteSpace($creationTimeUtc)) {
                throw "CatDesk daemon process identity is ambiguous"
            }
            try {
                $actualPath = (Resolve-Path -LiteralPath $executablePath -ErrorAction Stop).Path
                $actualHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $actualPath).Hash.ToLowerInvariant()
            } catch {
                throw "CatDesk daemon process identity is ambiguous"
            }
            $pathMatches = $actualPath.Equals([string]$identity.Path, [StringComparison]::OrdinalIgnoreCase)
            $candidates += [pscustomobject]@{
                Pid = $processId
                CreationTimeUtc = $creationTimeUtc
                MatchesCanonical = ($pathMatches -and $actualHash -eq [string]$identity.Sha256)
            }
        }
        return @($candidates)
    })
}

function Get-CatDeskDaemonProcessInstanceForRecovery {
    param($Canonical, $Candidate)
    return Invoke-BootstrapSeam -Name 'DaemonProcessInstance' -Arguments @($Canonical, $Candidate) -Default {
        param($identity, $selected)
        $processId = [int]$selected.Pid
        $selectedCreation = [string]$selected.CreationTimeUtc
        if ($processId -lt 1 -or [string]::IsNullOrWhiteSpace($selectedCreation)) {
            throw "CatDesk daemon process instance is ambiguous"
        }
        $rows = @(Invoke-BoundedWindowsInventoryProbe -Mode Process -ProcessId $processId)
        if ($rows.Count -eq 0) { return $null }
        if ($rows.Count -ne 1) { throw "CatDesk daemon process instance is ambiguous" }
        $row = $rows[0]
        $commandLine = [string]$row.CommandLine
        $executablePath = [string]$row.ExecutablePath
        $currentCreation = $null
        try { $currentCreation = ([DateTime]$row.CreationDate).ToUniversalTime().ToString('o') } catch {}
        if ($commandLine -notmatch '(?i)(?:^|\s)--catdesk-daemon(?:\s|$)' -or [string]::IsNullOrWhiteSpace($executablePath) -or $currentCreation -ne $selectedCreation) {
            throw "CatDesk daemon process instance changed before recovery mutation"
        }
        try {
            $actualPath = (Resolve-Path -LiteralPath $executablePath -ErrorAction Stop).Path
            $actualHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $actualPath).Hash.ToLowerInvariant()
            if (-not $actualPath.Equals([string]$identity.Path, [StringComparison]::OrdinalIgnoreCase) -or $actualHash -ne [string]$identity.Sha256) {
                throw "identity mismatch"
            }
            $process = Get-Process -Id $processId -ErrorAction Stop
            if (-not (Test-CatDeskPinnedProcessMatchesRecoveryIdentity -Process $process -SelectedCreation $selectedCreation -SelectedPath ([string]$identity.Path))) { throw "identity mismatch" }
            return $process
        } catch {
            if ($_.Exception.Message -eq 'identity mismatch') { throw "CatDesk daemon process instance changed before recovery mutation" }
            throw "CatDesk daemon process instance is ambiguous"
        }
    }
}

function Stop-StaleCanonicalCatDeskDaemonForRecovery {
    param($Canonical, $LocalMcp)
    # Listener ownership remains the strongest live signal. Re-check before
    # discovery and once more after pinning the exact process instance so a
    # daemon that becomes ready during recovery is never mistaken for stale.
    if ($null -ne (Get-LoopbackCatDeskListener -Port $LocalMcp.Port -Canonical $Canonical)) { return $false }
    $candidates = @(Get-CatDeskDaemonProcessCandidates -Canonical $Canonical)
    if ($candidates.Count -eq 0) { return $false }
    if (@($candidates | Where-Object { -not $_.MatchesCanonical }).Count -gt 0) {
        throw "noncanonical CatDesk daemon process is ambiguous"
    }
    if ($candidates.Count -ne 1) { throw "multiple canonical CatDesk daemon processes are ambiguous" }
    $candidate = $candidates[0]
    $process = Get-CatDeskDaemonProcessInstanceForRecovery -Canonical $Canonical -Candidate $candidate
    if ($null -eq $process) { return $false }
    if ($null -ne (Get-LoopbackCatDeskListener -Port $LocalMcp.Port -Canonical $Canonical)) { return $false }
    try {
        $process.Kill()
    } catch [InvalidOperationException] {
        # The pinned process exited after identity proof. The stale instance is
        # already gone; importantly, no replacement PID can be targeted here.
        return $true
    }
    if (-not $process.WaitForExit(30000)) { throw "stale canonical CatDesk daemon did not stop" }
    return $true
}

function Invoke-BoundedCodexProbe {
    param($Command,[string[]]$Arguments,[string]$FailureMessage)
    $source=[string]$Command.Source
    if([string]::IsNullOrWhiteSpace($source) -or -not(Test-Path -LiteralPath $source -PathType Leaf)){throw "Codex CLI is unavailable"}
    $extension=[IO.Path]::GetExtension($source).ToLowerInvariant()
    $fileName=$source
    $commandLine=[string]::Join(" ", @($Arguments | ForEach-Object { ConvertTo-NativeCommandLineArgument -Value $_ }))
    if($extension -in @('.cmd','.bat')){
        $fileName=Resolve-TrustedWindowsCommandPromptPath
        # The Codex arguments are fixed internal tokens. The source comes from
        # Get-Command and Windows paths cannot contain a literal quote.
        $commandLine='/d /s /c ""'+$source+'" '+([string]::Join(' ',[string[]]$Arguments))+'"'
    } elseif($extension -eq '.ps1') {
        $fileName=Resolve-TrustedWindowsPowerShellPath
        $wrapped=@('-NoProfile','-NonInteractive','-ExecutionPolicy','Bypass','-File',$source)+$Arguments
        $commandLine=[string]::Join(" ", @($wrapped | ForEach-Object { ConvertTo-NativeCommandLineArgument -Value $_ }))
    }
    Initialize-BoundedNativeProcessType
    $result=[CatDesk.BoundedNativeProcess]::Run($fileName,$commandLine,$script:MaxCodexProbeMilliseconds,$script:MaxCodexProbeOutputBytes)
    if($result.TimedOut){
        if($result.TerminationFailed){throw "Codex CLI probe exceeded bounded timeout and did not terminate"}
        throw "Codex CLI probe exceeded bounded timeout and was killed"
    }
    if($result.OutputDrainTimedOut){throw "Codex CLI probe output drain exceeded bounded timeout"}
    if($result.Overflow){throw "Codex CLI probe output exceeded bounded capture"}
    if($result.ExitCode -ne 0){throw $FailureMessage}
}

function Resolve-TrustedCurrentUserCodexCommand {
    param([string]$CurrentUserNpmRoot = "")
    # T-0343: recovery prerequisite checks must not let caller PATH choose the
    # Codex executable. Preserve the established explicit recovery override,
    # otherwise use only the deterministic current-user npm command directory.
    $candidates=[Collections.Generic.List[string]]::new()
    $explicit=[string]$env:CATDESK_CODEX_CLI_EXECUTABLE
    if(-not [string]::IsNullOrWhiteSpace($explicit)){
        $candidates.Add($explicit)
    } else {
        $npmRoot=$CurrentUserNpmRoot
        if([string]::IsNullOrWhiteSpace($npmRoot)){
            $appData=[Environment]::GetFolderPath('ApplicationData')
            if([string]::IsNullOrWhiteSpace($appData)){throw "Codex current-user installation directory is unavailable"}
            $npmRoot=Join-Path $appData 'npm'
        }
        foreach($leaf in @('codex.exe','codex.cmd','codex.ps1')){$candidates.Add((Join-Path $npmRoot $leaf))}
    }
    foreach($candidate in $candidates){
        if([string]::IsNullOrWhiteSpace($candidate) -or -not(Test-Path -LiteralPath $candidate -PathType Leaf)){continue}
        try {$item=Get-Item -LiteralPath $candidate -Force -ErrorAction Stop} catch {continue}
        if(-not($item -is [System.IO.FileInfo])){continue}
        if(($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0){continue}
        $expectedPath=[IO.Path]::GetFullPath($candidate)
        $resolvedPath=[IO.Path]::GetFullPath($item.FullName)
        if(-not $resolvedPath.Equals($expectedPath,[StringComparison]::OrdinalIgnoreCase)){continue}
        return [pscustomobject]@{Source=$resolvedPath}
    }
    throw "Codex CLI is unavailable"
}

function Test-CodexOnDemandPrerequisites {
    $codex=Resolve-TrustedCurrentUserCodexCommand
    Invoke-BoundedCodexProbe -Command $codex -Arguments @('--version') -FailureMessage "Codex CLI is not runnable"
    Invoke-BoundedCodexProbe -Command $codex -Arguments @('login','status') -FailureMessage "Codex current-user authentication is unavailable"
}

function Resolve-TrustedWindowsCommandPromptPath {
    $systemDirectory=[Environment]::SystemDirectory
    if([string]::IsNullOrWhiteSpace($systemDirectory)){throw "trusted Windows command processor system directory is unavailable"}
    $candidate=Join-Path $systemDirectory "cmd.exe"
    try {$item=Get-Item -LiteralPath $candidate -Force -ErrorAction Stop} catch {throw "trusted Windows command processor executable is unavailable"}
    if(-not($item -is [System.IO.FileInfo])){throw "trusted Windows command processor identity is invalid"}
    if(($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0){throw "trusted Windows command processor executable is a reparse point"}
    $expectedPath=[IO.Path]::GetFullPath($candidate)
    $resolvedPath=[IO.Path]::GetFullPath($item.FullName)
    if(-not $resolvedPath.Equals($expectedPath,[StringComparison]::OrdinalIgnoreCase)){throw "trusted Windows command processor identity drifted"}
    return $resolvedPath
}

function Resolve-TrustedWindowsPowerShellPath {
    $systemDirectory=[Environment]::SystemDirectory
    if([string]::IsNullOrWhiteSpace($systemDirectory)){throw "trusted Windows PowerShell system directory is unavailable"}
    $candidate=Join-Path $systemDirectory "WindowsPowerShell\v1.0\powershell.exe"
    try {$item=Get-Item -LiteralPath $candidate -Force -ErrorAction Stop} catch {throw "trusted Windows PowerShell executable is unavailable"}
    if(-not($item -is [System.IO.FileInfo])){throw "trusted Windows PowerShell identity is invalid"}
    if(($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0){throw "trusted Windows PowerShell executable is a reparse point"}
    $expectedPath=[IO.Path]::GetFullPath($candidate)
    $resolvedPath=[IO.Path]::GetFullPath($item.FullName)
    if(-not $resolvedPath.Equals($expectedPath,[StringComparison]::OrdinalIgnoreCase)){throw "trusted Windows PowerShell identity drifted"}
    return $resolvedPath
}

function Invoke-BoundedRecoveryHelper {
    param([string]$FileName,[string[]]$Arguments,[int]$TimeoutMilliseconds,[string]$FailureMessage)
    if([string]::IsNullOrWhiteSpace($FileName) -or -not(Test-Path -LiteralPath $FileName -PathType Leaf)){throw $FailureMessage}
    Initialize-BoundedNativeProcessType
    $commandLine=[string]::Join(" ", @($Arguments | ForEach-Object { ConvertTo-NativeCommandLineArgument -Value $_ }))
    $result=[CatDesk.BoundedNativeProcess]::Run($FileName,$commandLine,$TimeoutMilliseconds,$script:MaxRecoveryHelperOutputBytes)
    if($result.TimedOut){
        if($result.TerminationFailed){throw "$FailureMessage; bounded helper did not terminate"}
        throw "$FailureMessage; bounded helper timed out"
    }
    if($result.OutputDrainTimedOut){throw "$FailureMessage; bounded helper output drain timed out"}
    if($result.Overflow){throw "$FailureMessage; bounded helper output exceeded capture"}
    if($result.ExitCode -ne 0){throw $FailureMessage}
    return $result
}

function Invoke-BoundedWindowsInventoryProbe {
    param(
        [ValidateSet('Listener','Process','Daemons')][string]$Mode,
        [int]$Port = 0,
        [int]$ProcessId = 0,
        [string]$HelperPath = ''
    )
    $helper = if ([string]::IsNullOrWhiteSpace($HelperPath)) { [string]$script:WindowsInventoryProbeHelperPath } else { $HelperPath }
    # Project-owned PowerShell helpers are executable recovery authority. Keep
    # inventory observation on the same exact, non-reparse leaf identity policy
    # as release recovery, wake repair, migration, and interrupted promotion.
    $resolvedPath = Resolve-TrustedBootstrapHelperPath -Path $helper -FailureMessage 'Windows inventory probe helper identity is invalid'
    $powershell = Resolve-TrustedWindowsPowerShellPath
    $arguments = @('-NoProfile','-NonInteractive','-ExecutionPolicy','Bypass','-File',$resolvedPath,'-Mode',$Mode)
    if ($Mode -eq 'Listener') {
        if ($Port -lt 1 -or $Port -gt 65535) { throw 'Windows inventory listener port is invalid' }
        $arguments += @('-Port',[string]$Port)
    } elseif ($Mode -eq 'Process') {
        if ($ProcessId -lt 1) { throw 'Windows inventory process id is invalid' }
        $arguments += @('-ProcessId',[string]$ProcessId)
    }
    Initialize-BoundedNativeProcessType
    $commandLine = [string]::Join(' ', @($arguments | ForEach-Object { ConvertTo-NativeCommandLineArgument -Value $_ }))
    $result = [CatDesk.BoundedNativeProcess]::Run($powershell,$commandLine,$script:MaxWindowsInventoryProbeMilliseconds,$script:MaxWindowsInventoryProbeOutputBytes)
    if ($result.TimedOut) {
        if ($result.TerminationFailed) { throw 'Windows inventory probe exceeded bounded timeout and did not terminate' }
        throw 'Windows inventory probe exceeded bounded timeout and was killed'
    }
    if ($result.OutputDrainTimedOut) { throw 'Windows inventory probe output drain exceeded bounded timeout' }
    if ($result.Overflow) { throw 'Windows inventory probe output exceeded bounded capture' }
    if ($result.ExitCode -ne 0) { throw 'Windows inventory probe failed' }
    $text = [string]$result.Stdout
    if ([string]::IsNullOrWhiteSpace($text)) { throw 'Windows inventory probe returned no result' }
    try { $parsed = $text | ConvertFrom-Json -ErrorAction Stop } catch { throw 'Windows inventory probe result is invalid' }
    if ($null -eq $parsed -or $null -eq $parsed.PSObject.Properties['Rows']) { throw 'Windows inventory probe result is invalid' }
    return @($parsed.Rows)
}

function Test-WakeBridgeRuntime {
    param([string]$Root)
    Invoke-BootstrapSeam -Name "WakeRuntime" -Arguments @($Root) -Default {
        param($workspace)
        try {
            $independentHost = Resolve-VerifiedInstalledWakeHost -Root $workspace
            if ($independentHost) {
                # The independent WakeHost supersedes the retired Python venv.
                # Status is read-only and checks the version-pinned executable;
                # it does not start a stopped owner or touch any browser.
                $observed = Invoke-BoundedRecoveryHelper -FileName $independentHost -Arguments @('status') -TimeoutMilliseconds $script:MaxWakeRuntimeProbeMilliseconds -FailureMessage 'independent WakeHost status unavailable'
                if ($observed.ExitCode -ne 0 -or $observed.Overflow -or $observed.OutputDrainTimedOut) { return $false }
                $status = [string]$observed.Stdout | ConvertFrom-Json -ErrorAction Stop
                if ($status.protocolVersion -ne 1 -or $status.host -notin @('RUNNING','STOPPED') -or
                    $null -eq $status.targets -or $null -eq $status.targets.catdesk -or
                    [string]$status.targets.catdesk.digest -notmatch '^[a-fA-F0-9]{64}$' -or
                    [int]$status.targets.catdesk.generation -lt 1) { return $false }
                return $true
            }
            # The provisioned wake venv interpreter is executable recovery
            # authority just like project-owned PowerShell helpers. A leaf
            # existence check alone would allow a reparse-point replacement to
            # redirect plan/recover before the bounded probe even starts.
            $python=Resolve-TrustedBootstrapHelperPath -Path (Join-Path $workspace ".catdesk\wake-bridge\venv\Scripts\python.exe") -FailureMessage "wake runtime interpreter identity is invalid"
            $result=Invoke-BoundedRecoveryHelper -FileName $python -Arguments @('-c','import sys, seleniumbase; raise SystemExit(0 if sys.version_info >= (3,10) else 1)') -TimeoutMilliseconds $script:MaxWakeRuntimeProbeMilliseconds -FailureMessage "wake runtime probe did not complete"
            return ($result.ExitCode -eq 0)
        } catch {return $false}
    }
}

function Invoke-WakeBridgeRuntimeRepair {
    param([string]$Root)
    Invoke-BootstrapSeam -Name "WakeRepair" -Arguments @($Root) -Default {
        param($workspace)
        # If independent_v1 is selected, repairing the retired Python venv
        # cannot repair the active WakeHost. Refuse instead of mutating it.
        $independentHost = Resolve-VerifiedInstalledWakeHost -Root $workspace
        if ($independentHost) { throw 'independent wake repair requires installed host authority' }
        $repair=Resolve-TrustedBootstrapHelperPath -Path (Join-Path $workspace "scripts\repair_wake_bridge_environment.ps1") -FailureMessage "wake runtime repair helper identity is invalid"
        $powershell=Resolve-TrustedWindowsPowerShellPath
        $null=Invoke-BoundedRecoveryHelper -FileName $powershell -Arguments @('-NoProfile','-NonInteractive','-ExecutionPolicy','Bypass','-File',$repair) -TimeoutMilliseconds $script:MaxWakeRepairMilliseconds -FailureMessage "wake runtime repair did not complete"
    }
}

function Invoke-OrderedOfficialRuntimeMigration {
    param([string]$SetupScript,[string]$Path)
    $trustedSetupScript=Resolve-TrustedBootstrapHelperPath -Path $SetupScript -FailureMessage "secure MCP setup helper identity is invalid"
    $powershell=Resolve-TrustedWindowsPowerShellPath
    $null=Invoke-BoundedRecoveryHelper -FileName $powershell -Arguments @('-NoProfile','-NonInteractive','-ExecutionPolicy','Bypass','-File',$trustedSetupScript,'-Mode','migrate','-ConfigPath',$Path,'-PreserveExistingMigrationBackup') -TimeoutMilliseconds $script:MaxOfficialMigrationMilliseconds -FailureMessage "official runtime migration did not complete"
}

function New-LocalMcpReadinessResult {
    param([bool]$Ready,[string]$Gate)
    if($Gate -notin @(
        'READY',
        'LOCAL_MCP_LISTENER_MISSING',
        'LOCAL_MCP_LISTENER_IDENTITY_MISMATCH',
        'LOCAL_MCP_LAUNCHED_PROCESS_MISMATCH',
        'LOCAL_MCP_RESPONSE_TIMEOUT',
        'LOCAL_MCP_RESPONSE_UNAVAILABLE',
        'LOCAL_MCP_RESPONSE_INVALID',
        'LOCAL_MCP_PROTOCOL_UNREADY',
        'LOCAL_MCP_BACKEND_ONLY_UNSUPPORTED', 'LOCAL_MCP_AUTH_TOKEN_INVALID', 'LOCAL_MCP_AUTH_SCOPE_INVALID'
    )){throw 'local MCP readiness gate is invalid'}
    return [pscustomobject]@{Ready=$Ready;Gate=$Gate}
}

function Get-ConfiguredLocalMcpAuthToken {
    $environment = [Environment]::GetEnvironmentVariables([EnvironmentVariableTarget]::Process)
    if ($environment.Contains('CATDESK_MCP_AUTH_TOKEN')) {
        # An explicit per-process setting belongs to this owner, including an
        # isolated development owner. Never replace an invalid explicit value
        # with another credential or an unauthenticated launch.
        $token = [string]$environment['CATDESK_MCP_AUTH_TOKEN']
    } else {
        try {
            $token = Invoke-BootstrapSeam -Name 'LocalMcpUserAuthToken' -Arguments @() -Default {
                [Environment]::GetEnvironmentVariable('CATDESK_MCP_AUTH_TOKEN', 'User')
            }
        } catch { throw 'LOCAL_MCP_AUTH_TOKEN_INVALID' }
        if ($null -eq $token -or $token -ceq '') { return $null }
        if ($token -isnot [string]) { throw 'LOCAL_MCP_AUTH_TOKEN_INVALID' }
    }
    # Match server::valid_mcp_auth_token: >=24 ASCII graphic bytes, no trim.
    if ($token -cnotmatch '\A[\x21-\x7E]{24,}\z') { throw 'LOCAL_MCP_AUTH_TOKEN_INVALID' }
    return $token
}

function Get-LocalMcpProbeHeaders {
    param($LocalMcp)
    $token = Get-ConfiguredLocalMcpAuthToken
    if ($null -eq $token) { return @{} }
    $uri = $null
    if (-not [Uri]::TryCreate([string]$LocalMcp.Uri, [UriKind]::Absolute, [ref]$uri) -or
        $uri.Scheme -cne 'http' -or $uri.Host -cne '127.0.0.1' -or
        $uri.Port -ne [int]$LocalMcp.Port -or $uri.UserInfo -or $uri.Query -or $uri.Fragment -or
        $uri.AbsolutePath -cnotmatch '\A/[A-Za-z0-9_-]{24,96}/mcp\z') {
        throw 'LOCAL_MCP_AUTH_SCOPE_INVALID'
    }
    return @{ Authorization = 'Bearer ' + $token }
}

function Test-LocalMcpProbeTimeout {
    param([Exception]$Exception)
    return ($Exception -is [System.Net.WebException] -and $Exception.Status -eq [System.Net.WebExceptionStatus]::Timeout) -or
        ([string]$Exception.Message -match '(?i)timed out|timeout')
}

function Get-LocalMcpReadiness {
    param($LocalMcp,$Canonical,$ExpectedDaemonProcess=$null,[switch]$RequireBearer)
    $observed=Invoke-BootstrapSeam -Name "LocalMcp" -Arguments @($LocalMcp,$Canonical,$ExpectedDaemonProcess,[bool]$RequireBearer) -Default {
        param($endpoint,$identity,$expectedProcess,$requireAuth)
        try { $headers = Get-LocalMcpProbeHeaders -LocalMcp $endpoint } catch {
            $gate = if ($_.Exception.Message -eq 'LOCAL_MCP_AUTH_SCOPE_INVALID') { 'LOCAL_MCP_AUTH_SCOPE_INVALID' } else { 'LOCAL_MCP_AUTH_TOKEN_INVALID' }
            return New-LocalMcpReadinessResult -Ready $false -Gate $gate
        }
        $listener=Get-LoopbackCatDeskListener -Port $endpoint.Port -Canonical $identity
        if($null -eq $listener){return New-LocalMcpReadinessResult -Ready $false -Gate 'LOCAL_MCP_LISTENER_MISSING'}
        if(-not $listener.MatchesCanonical){return New-LocalMcpReadinessResult -Ready $false -Gate 'LOCAL_MCP_LISTENER_IDENTITY_MISMATCH'}
        if($null -ne $expectedProcess){
            # A recovery invocation that launched the daemon must prove that the
            # exact process it launched owns the listener. Canonical path/hash
            # equivalence alone is insufficient because another canonical daemon
            # can race the launch and otherwise be mistaken for our child.
            if([int]$listener.Pid -ne [int]$expectedProcess.Id){return New-LocalMcpReadinessResult -Ready $false -Gate 'LOCAL_MCP_LAUNCHED_PROCESS_MISMATCH'}
            if(-not(Test-CatDeskPinnedProcessMatchesRecoveryIdentity -Process $expectedProcess -SelectedCreation ([string]$listener.CreationTimeUtc) -SelectedPath ([string]$identity.Path))){return New-LocalMcpReadinessResult -Ready $false -Gate 'LOCAL_MCP_LAUNCHED_PROCESS_MISMATCH'}
        }
        if ($requireAuth) {
            if (-not $headers.ContainsKey('Authorization')) {
                return New-LocalMcpReadinessResult -Ready $false -Gate 'LOCAL_MCP_AUTH_TOKEN_INVALID'
            }
            $negativeProbe = '{"jsonrpc":"2.0","id":"catdesk-bootstrap-anonymous","method":"tools/list","params":{}}'
            $unauthorized = $false
            try {
                $response = Invoke-BootstrapSeam -Name 'LocalMcpHttp' -Arguments @($endpoint.Uri,$negativeProbe,@{}) -Default {
                    param($uri,$body,$probeHeaders)
                    Invoke-SilentLoopbackHttp -Uri $uri -Method Post -ContentType 'application/json' -Body $body -TimeoutSeconds 3 -Headers $probeHeaders
                }
                $unauthorized = $null -ne $response -and [int]$response.StatusCode -eq 401
            } catch {
                $failure = $_.Exception.PSObject.Properties['Response']
                $unauthorized = $null -ne $failure -and $null -ne $failure.Value -and [int]$failure.Value.StatusCode -eq 401
                if (-not $unauthorized -and (Test-LocalMcpProbeTimeout $_.Exception)) {
                    return New-LocalMcpReadinessResult -Ready $false -Gate 'LOCAL_MCP_RESPONSE_TIMEOUT'
                }
            }
            if (-not $unauthorized) {
                return New-LocalMcpReadinessResult -Ready $false -Gate 'LOCAL_MCP_PROTOCOL_UNREADY'
            }
        }
        foreach($request in @(
            @{jsonrpc="2.0";id="catdesk-bootstrap-initialize";method="initialize";params=@{protocolVersion="2025-03-26";capabilities=@{};clientInfo=@{name="catdesk-bootstrap";version="1"}}},
            @{jsonrpc="2.0";id="catdesk-bootstrap-tools";method="tools/list";params=@{}}
        )) {
            try {
                $response=Invoke-BootstrapSeam -Name "LocalMcpHttp" -Arguments @($endpoint.Uri,($request|ConvertTo-Json -Compress -Depth 5),$headers) -Default { param($uri,$body,$probeHeaders) Invoke-SilentLoopbackHttp -Uri $uri -Method Post -ContentType "application/json" -Body $body -TimeoutSeconds 5 -Headers $probeHeaders }
            } catch {
                $timedOut = Test-LocalMcpProbeTimeout $_.Exception
                return New-LocalMcpReadinessResult -Ready $false -Gate $(if($timedOut){'LOCAL_MCP_RESPONSE_TIMEOUT'}else{'LOCAL_MCP_RESPONSE_UNAVAILABLE'})
            }
            if($null -eq $response -or $response.StatusCode -lt 200 -or $response.StatusCode -ge 300){return New-LocalMcpReadinessResult -Ready $false -Gate 'LOCAL_MCP_RESPONSE_UNAVAILABLE'}
            $content=[string]$response.Content
            if($content.Length -gt $script:MaxMcpReplyBytes){return New-LocalMcpReadinessResult -Ready $false -Gate 'LOCAL_MCP_RESPONSE_INVALID'}
            try{$parsed=$content|ConvertFrom-Json -ErrorAction Stop}catch{return New-LocalMcpReadinessResult -Ready $false -Gate 'LOCAL_MCP_RESPONSE_INVALID'}
            # Successful JSON-RPC responses normally omit error. Inspect the
            # member before reading it so caller strict mode cannot turn a
            # healthy installed backend into a redacted ACTION_REQUIRED.
            if($parsed -isnot [System.Management.Automation.PSCustomObject]){return New-LocalMcpReadinessResult -Ready $false -Gate 'LOCAL_MCP_RESPONSE_INVALID'}
            if($parsed.PSObject.Properties['error'] -and $parsed.error){return New-LocalMcpReadinessResult -Ready $false -Gate 'LOCAL_MCP_PROTOCOL_UNREADY'}
            if(-not $parsed.PSObject.Properties['result'] -or $parsed.result -isnot [System.Management.Automation.PSCustomObject]){return New-LocalMcpReadinessResult -Ready $false -Gate 'LOCAL_MCP_PROTOCOL_UNREADY'}
            $rpcResult=$parsed.result
            if($request.method -eq "initialize" -and (-not $rpcResult.PSObject.Properties['serverInfo'] -or $rpcResult.serverInfo -isnot [System.Management.Automation.PSCustomObject])){return New-LocalMcpReadinessResult -Ready $false -Gate 'LOCAL_MCP_PROTOCOL_UNREADY'}
            if($request.method -eq "tools/list"){
                if(-not $rpcResult.PSObject.Properties['tools']){return New-LocalMcpReadinessResult -Ready $false -Gate 'LOCAL_MCP_PROTOCOL_UNREADY'}
                $names=@()
                foreach($tool in @($rpcResult.tools)){
                    if($tool -isnot [System.Management.Automation.PSCustomObject] -or -not $tool.PSObject.Properties['name'] -or $tool.name -isnot [string]){return New-LocalMcpReadinessResult -Ready $false -Gate 'LOCAL_MCP_PROTOCOL_UNREADY'}
                    $names+=$tool.name
                }
                if($names -notcontains "catdesk_instruction" -or $names -notcontains "delegated_run_list"){return New-LocalMcpReadinessResult -Ready $false -Gate 'LOCAL_MCP_PROTOCOL_UNREADY'}
            }
        }
        if ($requireAuth) {
            # Release health must describe one process instance across both
            # anonymous rejection and the authenticated MCP exchange.
            try {
                $after = Get-LoopbackCatDeskListener -Port $endpoint.Port -Canonical $identity
            } catch {
                return New-LocalMcpReadinessResult -Ready $false -Gate 'LOCAL_MCP_LISTENER_IDENTITY_MISMATCH'
            }
            if ($null -eq $after) {
                return New-LocalMcpReadinessResult -Ready $false -Gate 'LOCAL_MCP_LISTENER_MISSING'
            }
            if (-not $after.MatchesCanonical -or [int]$listener.Pid -lt 1 -or -not $listener.CreationTimeUtc -or
                $after.Pid -ne $listener.Pid -or $after.CreationTimeUtc -cne $listener.CreationTimeUtc) {
                return New-LocalMcpReadinessResult -Ready $false -Gate 'LOCAL_MCP_LISTENER_IDENTITY_MISMATCH'
            }
        }
        return New-LocalMcpReadinessResult -Ready $true -Gate 'READY'
    }
    if($observed -is [bool]){return New-LocalMcpReadinessResult -Ready ([bool]$observed) -Gate $(if($observed){'READY'}else{'LOCAL_MCP_RESPONSE_UNAVAILABLE'})}
    if($null -eq $observed -or $null -eq $observed.PSObject.Properties['Ready'] -or $null -eq $observed.PSObject.Properties['Gate']){throw 'local MCP readiness result is invalid'}
    return New-LocalMcpReadinessResult -Ready ([bool]$observed.Ready) -Gate ([string]$observed.Gate)
}

function Test-LocalMcpReadiness {
    param($LocalMcp,$Canonical,$ExpectedDaemonProcess=$null)
    return [bool](Get-LocalMcpReadiness -LocalMcp $LocalMcp -Canonical $Canonical -ExpectedDaemonProcess $ExpectedDaemonProcess).Ready
}

function Get-AuthoritativeRuntimeBase {
    param($Status,[string]$Alias)
    $url=$null; foreach($name in @("health_url","healthUrl","health_base_url","healthBaseUrl","runtime_health_url","runtimeHealthUrl")){if($Status.PSObject.Properties[$name] -and $Status.$name){$url=[string]$Status.$name;break}}
    if(-not $url){foreach($name in @("health_url_file","healthUrlFile","runtime_health_url_file","runtimeHealthUrlFile")){if($Status.PSObject.Properties[$name] -and $Status.$name){$file=[string]$Status.$name;$leaf=[IO.Path]::GetFileName($file);$parent=[IO.Path]::GetFileName([IO.Path]::GetDirectoryName($file));$approved=($leaf -eq "$Alias.health-url" -or $leaf -eq "$Alias.health_url" -or ($leaf -eq "$Alias.url" -and $parent -eq "health"));if(-not $approved){throw "runtime health state is invalid"};$info=Get-Item -LiteralPath $file -ErrorAction Stop;if($info.PSIsContainer -eq $true -or $info.Length -gt 4096){throw "runtime health state is invalid"};$url=(Get-Content -LiteralPath $file -TotalCount 1).Trim();break}}}
    if(-not $url){throw "runtime health state is unavailable"};$parsed=[Uri]$url
    if($parsed.Scheme -ne "http" -or -not $parsed.IsLoopback -or $parsed.UserInfo -or $parsed.Query -or $parsed.Fragment -or $parsed.Port -eq 3220){throw "runtime health state is invalid"}
    return $parsed.GetLeftPart([UriPartial]::Authority)
}

function New-OfficialRuntimeVerificationResult {
    param([bool]$Verified, [string]$Gate)
    if ($Gate -notin @(
        'READY', 'RUNTIME_CLIENT_UNAVAILABLE', 'RUNTIME_STATUS_TIMEOUT',
        'RUNTIME_STATUS_OVERSIZED', 'RUNTIME_STATUS_COMMAND_FAILED',
        'RUNTIME_STATUS_INVALID', 'RUNTIME_STATUS_UNAVAILABLE',
        'RUNTIME_STATUS_NOT_READY', 'RUNTIME_STATUS_TRANSIENT',
        'RUNTIME_HEALTH_REFERENCE_INVALID', 'RUNTIME_HEALTHZ_UNAVAILABLE',
        'RUNTIME_HEALTHZ_FAILED', 'RUNTIME_READYZ_UNAVAILABLE',
        'RUNTIME_READYZ_FAILED', 'RUNTIME_MCP_AUTH_REQUIRED',
        'RUNTIME_MCP_PROBE_TIMED_OUT', 'RUNTIME_MCP_PROBE_UNVERIFIED', 'LOCAL_MCP_PENDING'
    )) { throw 'runtime verification gate is invalid' }
    return [pscustomobject]@{ Verified = $Verified; Gate = $Gate }
}

function Get-CatDeskRuntimeMcpReadyBodyGate {
    param($Body)
    if ($Body -is [byte[]]) {
        if ($Body.Length -gt 1024) { return 'MCP_PROBE_UNVERIFIED' }
        try { $Body = [Text.UTF8Encoding]::new($false,$true).GetString($Body) }
        catch { return 'MCP_PROBE_UNVERIFIED' }
    }
    if ($Body -isnot [string] -or $Body.Length -gt 1024) { return 'MCP_PROBE_UNVERIFIED' }
    $text = $Body.Trim()
    if ($text -ceq 'ready') { return 'READY' }
    if ($text.StartsWith('ready (mcp initialize requires auth:',[StringComparison]::Ordinal)) { return 'MCP_AUTH_REQUIRED' }
    if ($text.StartsWith('ready (mcp startup probe timed out:',[StringComparison]::Ordinal)) { return 'MCP_PROBE_TIMED_OUT' }
    return 'MCP_PROBE_UNVERIFIED'
}

function Get-OfficialRuntimeVerification {
    param([string]$Root,[int]$TimeoutSeconds,[string]$Alias,[string]$ClientPath,[datetime]$Deadline = [datetime]::MaxValue)
    $gate = 'RUNTIME_STATUS_TRANSIENT'
    try {
        if($script:BootstrapSeams.ContainsKey("Runtime")){
            $verified = [bool](& $script:BootstrapSeams["Runtime"] $Root $TimeoutSeconds)
            return New-OfficialRuntimeVerificationResult -Verified $verified -Gate $(if($verified){'READY'}else{'RUNTIME_STATUS_NOT_READY'})
        }
        $gate = 'RUNTIME_STATUS_TRANSIENT'
        $status=Invoke-BootstrapSeam -Name "RuntimeStatus" -Arguments @($Root,$TimeoutSeconds,$Alias,$ClientPath,$Deadline) -Default {param($workspace,$timeout,$runtimeAlias,$clientPath,$commandDeadline)if(-not $clientPath){throw "official runtime client unavailable"};$timeoutMilliseconds=Get-RemainingReadinessMilliseconds -Deadline $commandDeadline -RequestedMilliseconds ([Math]::Min($timeout * 1000,$script:MaxTunnelClientCommandMilliseconds));$result=Invoke-BoundedTunnelClient -ClientPath $clientPath -Arguments @("runtimes","status",$runtimeAlias,"--json") -TimeoutMilliseconds $timeoutMilliseconds;$json=$result.Stdout;if($json.Length -gt $script:MaxTunnelClientOutputBytes){throw "runtime status unavailable"};$json|ConvertFrom-Json -ErrorAction Stop}
        if($null -eq $status){return New-OfficialRuntimeVerificationResult -Verified $false -Gate 'RUNTIME_STATUS_UNAVAILABLE'}
        # Runtime versions publish different optional aliases. Read only
        # present properties so a strict-mode caller does not turn a healthy
        # process_running/healthy/ready response into RUNTIME_STATUS_TRANSIENT.
        $fields=@{}
        foreach($name in @('status','state','running','process_running','processRunning','healthy','health_ok','healthOk','ready','isReady')){
            $property=$status.PSObject.Properties[$name]
            if($null -ne $property){$fields[$name]=$property.Value}
        }
        $state=if($fields['status']){[string]$fields['status']}elseif($fields['state']){[string]$fields['state']}else{""}
        $running=[bool]($fields['running'] -or $fields['process_running'] -or $fields['processRunning'] -or $state -in @("running","ready","connected"));$healthy=[bool]($fields['healthy'] -or $fields['health_ok'] -or $fields['healthOk'] -or $state -in @("healthy","ready","connected"));$ready=[bool]($fields['ready'] -or $fields['isReady'] -or $state -in @("ready","connected"))
        if(-not($running -and $healthy -and $ready)){return New-OfficialRuntimeVerificationResult -Verified $false -Gate 'RUNTIME_STATUS_NOT_READY'}
        $gate = 'RUNTIME_HEALTH_REFERENCE_INVALID'
        $base=Get-AuthoritativeRuntimeBase -Status $status -Alias $Alias
        foreach($path in @("healthz","readyz")){
            $gate = if($path -eq 'healthz'){'RUNTIME_HEALTHZ_UNAVAILABLE'}else{'RUNTIME_READYZ_UNAVAILABLE'}
            $response=Invoke-BootstrapSeam -Name "RuntimeHttp" -Arguments @("$base/$path") -Default {param($uri) Invoke-SilentLoopbackHttp -Uri $uri -TimeoutSeconds 5}
            if($null -eq $response){return New-OfficialRuntimeVerificationResult -Verified $false -Gate $gate}
            if($response.StatusCode -lt 200 -or $response.StatusCode -ge 300){
                $failedGate = if($path -eq 'healthz'){'RUNTIME_HEALTHZ_FAILED'}else{'RUNTIME_READYZ_FAILED'}
                return New-OfficialRuntimeVerificationResult -Verified $false -Gate $failedGate
            }
            if ($path -ceq 'readyz') {
                # Native runtimes can return HTTP200 and top-level ready=true
                # for an MCP authentication challenge or startup-probe timeout.
                $content = $response.PSObject.Properties['Content']
                $bodyGate = if ($null -eq $content) { 'MCP_PROBE_UNVERIFIED' } else { Get-CatDeskRuntimeMcpReadyBodyGate -Body $content.Value }
                if ($bodyGate -cne 'READY') {
                    return New-OfficialRuntimeVerificationResult -Verified $false -Gate ('RUNTIME_' + $bodyGate)
                }
            }
        }
        return New-OfficialRuntimeVerificationResult -Verified $true -Gate 'READY'
    } catch {
        $message = [string]$_.Exception.Message
        $mapped = if($message -eq 'official runtime client unavailable'){'RUNTIME_CLIENT_UNAVAILABLE'}
            elseif($message -match 'bounded timeout|deadline elapsed'){'RUNTIME_STATUS_TIMEOUT'}
            elseif($message -match 'bounded capture|output exceeded'){'RUNTIME_STATUS_OVERSIZED'}
            elseif($message -match 'command failed|did not start'){'RUNTIME_STATUS_COMMAND_FAILED'}
            elseif($message -match 'ConvertFrom-Json|JSON|runtime status unavailable'){'RUNTIME_STATUS_INVALID'}
            else{$gate}
        return New-OfficialRuntimeVerificationResult -Verified $false -Gate $mapped
    }
}

function Test-OfficialRuntimeVerified {
    param([string]$Root,[int]$TimeoutSeconds,[string]$Alias,[string]$ClientPath,[datetime]$Deadline = [datetime]::MaxValue)
    return [bool](Get-OfficialRuntimeVerification -Root $Root -TimeoutSeconds $TimeoutSeconds -Alias $Alias -ClientPath $ClientPath -Deadline $Deadline).Verified
}

function Wait-FullStackReadiness {
    param([string]$Root,$LocalMcp,[int]$TimeoutSeconds,$Canonical,[string]$Alias,[string]$ClientPath,[int]$PollMilliseconds = 500,[datetime]$Deadline = [datetime]::MaxValue,$ExpectedDaemonProcess=$null)
    if($PollMilliseconds -lt 1 -or $PollMilliseconds -gt 5000){throw "readiness poll interval is invalid"}
    if($Deadline -eq [datetime]::MaxValue){$deadline=[DateTime]::UtcNow.AddSeconds($TimeoutSeconds)}else{$deadline=$Deadline}
    $lastLocal="LOCAL_MCP_RESPONSE_UNAVAILABLE";$lastRuntime="RUNTIME_STATUS_UNAVAILABLE"
    while([DateTime]::UtcNow -lt $deadline){
        $local=Get-LocalMcpReadiness -LocalMcp $LocalMcp -Canonical $Canonical -ExpectedDaemonProcess $ExpectedDaemonProcess
        $runtime=Get-OfficialRuntimeVerification -Root $Root -TimeoutSeconds 5 -Alias $Alias -ClientPath $ClientPath -Deadline $deadline
        $lastLocal=[string]$local.Gate;$lastRuntime=[string]$runtime.Gate
        if($local.Ready -and $runtime.Verified){return $true}
        Start-Sleep -Milliseconds $PollMilliseconds
    }
    throw "full stack did not reach verified readiness; local_mcp=$lastLocal; official_runtime=$lastRuntime"
}

function Get-RedactedReadinessFailureGate {
    param([string]$Message)
    # Local readiness is independently meaningful. Preserve the bounded local
    # failure class even when the externally owned runtime is healthy.
    if($Message -match 'local_mcp=(LOCAL_MCP_[A-Z0-9_]+)'){
        $gate=[string]$Matches[1]
        [void](New-LocalMcpReadinessResult -Ready $false -Gate $gate)
        return $gate
    }
    if($Message -match 'local_mcp=PENDING'){return 'LOCAL_MCP_RESPONSE_UNAVAILABLE'}
    if($Message -match 'official_runtime=([A-Z0-9_]+)'){
        $gate = [string]$Matches[1]
        [void](New-OfficialRuntimeVerificationResult -Verified $false -Gate $gate)
        return $gate
    }
    return 'RUNTIME_STATUS_TRANSIENT'
}

function Save-RedactedRecoveryEvidence {
    param([string]$Root,[string]$State,[string]$Gate)
    if($State -notin @('CONNECTED_VERIFIED','CORE_CONNECTED_WAKE_PENDING','TRANSPORT_VERIFICATION_FAILED')){throw 'recovery evidence state is invalid'}
    if($State -eq 'CORE_CONNECTED_WAKE_PENDING'){
        if($Gate -cne 'WAKE_RUNTIME_NOT_READY'){throw 'recovery evidence gate is invalid'}
    } elseif($State -eq 'TRANSPORT_VERIFICATION_FAILED' -and $Gate -clike 'LOCAL_MCP_*' -and $Gate -cne 'LOCAL_MCP_PENDING') {
        [void](New-LocalMcpReadinessResult -Ready $false -Gate $Gate)
    } else {
        [void](New-OfficialRuntimeVerificationResult -Verified ($State -eq 'CONNECTED_VERIFIED') -Gate $Gate)
    }
    $rootPath = Resolve-CatDeskRecoveryRoot $Root
    $control = Join-Path $rootPath '.catdesk'
    if(-not(Test-Path -LiteralPath $control)){New-Item -ItemType Directory -Path $control -ErrorAction Stop|Out-Null}
    $controlItem=Get-Item -LiteralPath $control -Force -ErrorAction Stop
    if(-not $controlItem.PSIsContainer -or ($controlItem.Attributes -band [IO.FileAttributes]::ReparsePoint)){throw 'recovery evidence control directory is invalid'}
    $directory=Join-Path $control 'recovery-evidence'
    if(-not(Test-Path -LiteralPath $directory)){New-Item -ItemType Directory -Path $directory -ErrorAction Stop|Out-Null}
    $directoryItem=Get-Item -LiteralPath $directory -Force -ErrorAction Stop
    if(-not $directoryItem.PSIsContainer -or ($directoryItem.Attributes -band [IO.FileAttributes]::ReparsePoint)){throw 'recovery evidence directory is invalid'}
    $path=Join-Path $directory 'latest.json'
    if(Test-Path -LiteralPath $path){$item=Get-Item -LiteralPath $path -Force -ErrorAction Stop;if($item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)){throw 'recovery evidence file is invalid'}}
    $record=[ordered]@{schemaVersion=1;observedAtUtc=[DateTime]::UtcNow.ToString('o');state=$State;gate=$Gate}
    Write-CatDeskAtomicUtf8 -Path $path -Text ($record|ConvertTo-Json -Compress)
    $item=Get-Item -LiteralPath $path -Force -ErrorAction Stop
    if($item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -or $item.Length -gt 1024){throw 'recovery evidence write validation failed'}
}

function Get-CanonicalReleaseRecoveryAssessment([string]$Root, [string]$ExpectedHash, [string]$FingerprintPath = '') {
    # LKG assessment applies to a broken pair outside a reviewed transaction.
    $startupGate = Get-CatDeskReleaseStartupGate -Root $Root
    if ($startupGate -cne 'READY') {
        return [pscustomobject]@{ State = $startupGate; RecoverySource = '' }
    }
    try { $expected = Get-RequestedCatDeskFingerprint (Resolve-CatDeskRecoveryRoot $Root) $ExpectedHash $FingerprintPath }
    catch { return [pscustomobject]@{ State = 'RECOVERY_RELEASE_AUTHORITY_REQUIRED'; RecoverySource = '' } }
    try {
        [void](Select-CatDeskRecoveryRelease -Root $Root -ExpectedHash $expected -AllowRetainedPredecessor:(-not [string]::IsNullOrWhiteSpace($ExpectedHash)))
    } catch {
        $gate = [string]$_.Exception.Message
        if ($gate -cnotin @('LKG_AUTHORITY_MISSING', 'LKG_AUTHORITY_AMBIGUOUS_OR_DAMAGED')) {
            $gate = 'RECOVERY_RELEASE_AUTHORITY_REQUIRED'
        }
        return [pscustomobject]@{ State = $gate; RecoverySource = '' }
    }
    return [pscustomobject]@{ State = 'RECOVERY_READY'; RecoverySource = 'LAST_KNOWN_GOOD' }
}

function Stop-CanonicalPathCatDeskForReleaseRepair([string]$Root, [string]$Config) {
    $local=Get-ConfiguredLocalMcp -Path $Config
    $canonicalPath=[IO.Path]::GetFullPath((Join-Path $Root 'target\release\catdesk.exe'))
    if(-not(Test-Path -LiteralPath $canonicalPath -PathType Leaf)){return $false}
    $currentHash=Get-CatDeskRecoverySha256 $canonicalPath
    $observedCanonical=[pscustomobject]@{Path=$canonicalPath;Sha256=$currentHash}
    $listener=Get-LoopbackCatDeskListener -Port $local.Port -Canonical $observedCanonical
    if($null -eq $listener){return $false}
    if(-not $listener.MatchesCanonical){throw "release repair listener does not own the canonical path and bytes"}
    return (Stop-CatDeskListenerProcessForRecovery -LocalMcp $local -Canonical $observedCanonical -Candidate $listener -FailureMessage "canonical CatDesk did not stop for release repair")
}

function Repair-CanonicalReleaseForRecovery {
    param([string]$Root, [string]$Config, [string]$ExpectedHash, [switch]$AllowRetainedPredecessor)
    if (-not (Test-CatDeskPromotionStartupReady -Root $Root)) {
        throw 'RECOVERY_RELEASE_AUTHORITY_REQUIRED'
    }
    $trusted = Select-CatDeskRecoveryRelease -Root $Root -ExpectedHash $ExpectedHash -AllowRetainedPredecessor:$AllowRetainedPredecessor
    $canonicalBinary = Join-Path $Root 'target\release\catdesk.exe'
    $actualHash = $null
    if (Test-Path -LiteralPath $canonicalBinary -PathType Leaf) {
        try { $actualHash = Get-CatDeskRecoverySha256 $canonicalBinary } catch { $actualHash = $null }
    }
    if ($actualHash -ne $trusted.Hash) {
        [void](Stop-CanonicalPathCatDeskForReleaseRepair -Root $Root -Config $Config)
    }
    $restored = Restore-CatDeskCanonicalFromLastKnownGood -Root $Root -ExpectedHash $ExpectedHash -AllowRetainedPredecessor:$AllowRetainedPredecessor
    return [pscustomobject]@{ Source = 'LAST_KNOWN_GOOD'; RestoredBinary = $restored.RestoredBinary; RestoredManifest = $restored.RestoredManifest; Hash = $restored.Hash }
}

function Test-BackendOnlySupport {
    param($Canonical, [int]$TimeoutMilliseconds = 5000)
    $raw = Invoke-BootstrapSeam -Name 'BackendOnlySupport' -Arguments @($Canonical, $TimeoutMilliseconds) -Default {
        param($identity, $timeout)
        (Invoke-BoundedRecoveryHelper -FileName $identity.Path -Arguments @('--catdesk-daemon', '--backend-only', '--check-support') -TimeoutMilliseconds $timeout -FailureMessage 'backend-only support is unavailable').Stdout
    }
    $text = [string]$raw
    if ($text.Length -gt 1024) { return $false }
    try {
        $support = $text | ConvertFrom-Json -ErrorAction Stop
        return ($support -isnot [array] -and @($support.PSObject.Properties).Count -eq 5 -and
            $support.schemaVersion -eq 1 -and $support.mode -ceq 'LOCAL_BACKEND_ONLY' -and
            $support.supported -is [bool] -and $support.supported -and
            $support.stateCreated -is [bool] -and -not $support.stateCreated -and
            $support.servicesStarted -is [bool] -and -not $support.servicesStarted)
    } catch { return $false }
}

function New-CanonicalDaemonStartInfo {
    param($Canonical, [string]$Root, [string]$Config, [switch]$BackendOnly)
    $token = Get-ConfiguredLocalMcpAuthToken
    $info = [Diagnostics.ProcessStartInfo]::new()
    $info.FileName = $Canonical.Path
    $info.Arguments = if ($BackendOnly) { '--catdesk-daemon --backend-only' } else { '--catdesk-daemon' }
    $info.WorkingDirectory = $Root
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.WindowStyle = [Diagnostics.ProcessWindowStyle]::Hidden
    $info.EnvironmentVariables['WORKSPACE_ROOT'] = $Root
    $info.EnvironmentVariables['CATDESK_BACKEND_CONFIG_PATH'] = $Config
    if ($null -ne $token) { $info.EnvironmentVariables['CATDESK_MCP_AUTH_TOKEN'] = $token }
    return $info
}

function Start-CanonicalDaemon {
    param($Canonical, [string]$Root, [string]$Config, [switch]$BackendOnly)
    Invoke-BootstrapSeam -Name 'DaemonStart' -Arguments @($Canonical, $Root, $Config, [bool]$BackendOnly) -Default {
        param($identity, $workspaceRoot, $configPath, $localOnly)
        $info = New-CanonicalDaemonStartInfo -Canonical $identity -Root $workspaceRoot -Config $configPath -BackendOnly:$localOnly
        $process = [Diagnostics.Process]::Start($info)
        $null = $process.Handle
        return $process
    }
}

function Start-BackendOnlyDaemon {
    param($Canonical, [string]$Root, [string]$Config)
    Invoke-BootstrapSeam -Name 'BackendOnlyStart' -Arguments @($Canonical, $Root, $Config) -Default {
        param($identity, $workspaceRoot, $configPath)
        Start-CanonicalDaemon -Canonical $identity -Root $workspaceRoot -Config $configPath -BackendOnly
    }
}

function Get-BackendOnlyUtcNow {
    [datetime](Invoke-BootstrapSeam -Name 'BackendOnlyUtcNow' -Arguments @() -Default { [DateTime]::UtcNow })
}

function Get-ExactBackendRollbackSelection {
    param([string]$Root, [System.IO.FileStream]$Lease)
    if ($Mode -cne 'recover' -or -not $Execute -or -not $BackendOnly -or -not $ConfirmRetainedSelection -or
        $null -eq $Lease -or (Get-CatDeskReleaseStartupGate -Root $Root -HeldLifecycleLease $Lease) -cne 'READY') {
        throw 'exact rollback requires the active backend-only recovery lease'
    }
    if ($RollbackFromSha256 -notmatch '^[a-f0-9]{64}$' -or $ExpectedBuildSha256 -notmatch '^[a-f0-9]{64}$' -or
        $RollbackFromSha256 -eq $ExpectedBuildSha256) { throw 'exact rollback requires two distinct artifact identities' }
    $expected = Get-RequestedCatDeskFingerprint $Root $ExpectedBuildSha256 $BuildFingerprintPath
    $selection = Get-CatDeskRetainedReleasePredecessor -Root $Root -ExpectedHash $expected
    if ($null -eq $selection -or $selection.Current.Hash -ne $RollbackFromSha256) {
        throw 'requested release identities do not match the selected rollback slots'
    }
    return $selection
}

function Get-SupervisedBackendRollbackSelection {
    param([string]$Root, [System.IO.FileStream]$Lease)
    if (-not $RollbackFailedPromotion -or $Mode -cne 'recover' -or -not $Execute -or -not $BackendOnly -or
        $ExpectedBuildSha256 -or $RollbackFromSha256 -or $null -eq $Lease -or
        (Get-CatDeskReleaseStartupGate -Root $Root -HeldLifecycleLease $Lease) -cne 'READY' -or
        (Get-RequestedCatDeskFingerprint $Root '' $BuildFingerprintPath)) {
        throw 'automatic rollback is outside the scoped release lease'
    }
    $pointer = Read-CatDeskLkgPointer $Root
    if ($null -eq $pointer) { return }
    # Require a completed reviewed promotion of the selected slot. A bare
    # LKG pointer, a launch failure or runtime health cannot supply authority.
    $promotion = Get-CatDeskReviewedPromotionAuthority -Root $Root -Canonical $pointer
    $other = if ($pointer.Slot -ceq 'slot-a') { 'slot-b' } else { 'slot-a' }
    $previous = Read-CatDeskLkgSlot -Root $Root -Slot $other
    if ($null -eq $previous) { return }
    $selection = Get-CatDeskRetainedReleasePredecessor -Root $Root -ExpectedHash $previous.Hash
    if ($null -ne $selection -and $selection.Current.Slot -ceq $pointer.Slot -and
        $selection.Current.Generation -eq $pointer.Generation -and $selection.Current.Hash -ceq $pointer.Hash) {
        # The script's successful disk handoff can precede the native result.
        # A missing, unbound or ambiguous terminal outcome grants no rollback.
        $native = @{}
        foreach ($name in @('authorization.json','claim.json','result.json')) {
            $path = Assert-CatDeskRecoveryContainedPath $Root (Join-Path $Root ".catdesk\promotion-control\$name") 'supervised rollback promotion record'
            $item = Get-Item -LiteralPath $path -Force -ErrorAction Stop
            if ($item.PSIsContainer -or $item.Length -lt 1 -or $item.Length -gt 8192) { throw 'native promotion record is invalid' }
            $native[$name] = ConvertFrom-CatDeskLiteralJson ([IO.File]::ReadAllText($path))
        }
        $auth = $native['authorization.json']; $claim = $native['claim.json']; $result = $native['result.json']
        if ($auth.schemaVersion -ne 1 -or $claim.schemaVersion -ne 1 -or $result.schemaVersion -ne 1 -or
            $auth.localBackendOnly -isnot [bool] -or -not $auth.localBackendOnly -or
            ($auth.generation -isnot [int] -and $auth.generation -isnot [long]) -or $auth.generation -lt 1 -or
            $auth.authorizationId -cne $promotion.authorizationId -or $auth.transactionId -cne $promotion.transactionId -or
            $auth.claimId -cnotmatch '^[a-f0-9]{32}$' -or -not $auth.candidateRelativePath -or
            $auth.priorCanonicalSha256 -cne $selection.Previous.Hash -or $auth.candidateSha256 -cne $pointer.Hash -or
            $claim.state -cne 'CLAIMED_PENDING' -or $claim.transactionId -cne $auth.transactionId -or
            $claim.authorizationId -cne $auth.authorizationId -or $claim.claimId -cne $auth.claimId -or
            $claim.candidateRelativePath -cne $auth.candidateRelativePath -or
            $result.state -cne 'PROMOTION_COMPLETED' -or $result.servingState -cne 'STOPPED_AFTER_BOUNDED_OWNER' -or
            $result.transactionId -cne $auth.transactionId -or $result.authorizationGeneration -ne $auth.generation -or
            $result.candidateSha256 -cne $auth.candidateSha256) { throw 'native promotion outcome is not uniquely complete' }
        $selection | Add-Member -NotePropertyName Promotion -NotePropertyValue $promotion -PassThru
    }
}

function Invoke-ExactBackendRollback {
    param([string]$Root, [System.IO.FileStream]$Lease)
    try {
        $selection = Get-ExactBackendRollbackSelection -Root $Root -Lease $Lease
        $canonical = Get-CanonicalCatDeskIdentity -Root $Root -ExpectedHash ''
        if ($canonical.Sha256 -ceq $selection.Previous.Hash) {
            # A prior rollback already restored the exact pair. Authenticate it
            # and confirm the selection without relaunching the failed image.
            Invoke-BackendOnlyBootstrap -Root $Root -Canonical $canonical -RetainedSelection $selection -StoppedLifecycleLease $Lease
            return
        }
        if ($canonical.Sha256 -cne $selection.Current.Hash) { throw 'rollback source is not the selected release' }
    } catch {
        Write-RedactedStatus 'RECOVERY_RELEASE_AUTHORITY_REQUIRED' 'exact rollback selection or canonical pair could not be verified'
        return
    }
    Invoke-BackendOnlyBootstrap -Root $Root -Canonical $canonical -StoppedLifecycleLease $Lease -RollbackSelection $selection
}

function Invoke-BackendOnlyBootstrap {
    param([string]$Root, $Canonical, $RetainedSelection, [System.IO.FileStream]$StoppedLifecycleLease, $RollbackSelection, $SupervisedSelection)
    # Release repair before this function retains its existing integrity/owner
    # gates and helper timeouts. Only local convergence is capped here; a probe
    # already in flight retains its existing finite per-call timeout.
    $deadline = (Get-BackendOnlyUtcNow).AddSeconds([Math]::Min(60, $ReadyTimeoutSeconds))
    $local = Get-ConfiguredLocalMcp -Path $ConfigPath
    try {
        $headers = Get-LocalMcpProbeHeaders -LocalMcp $local
        if (!$headers.ContainsKey('Authorization')) {
            if ($null -ne $RetainedSelection -or $null -ne $RollbackSelection) { throw 'LOCAL_MCP_AUTH_TOKEN_INVALID' }
            $SupervisedSelection = $null
        }
    } catch {
        $gate = if ($_.Exception.Message -eq 'LOCAL_MCP_AUTH_SCOPE_INVALID') { 'LOCAL_MCP_AUTH_SCOPE_INVALID' } else { 'LOCAL_MCP_AUTH_TOKEN_INVALID' }
        Write-RedactedStatus 'TRANSPORT_VERIFICATION_FAILED' 'local MCP authentication scope refused' '' $gate; return
    }
    $existing = Get-LoopbackCatDeskListener -Port $local.Port -Canonical $Canonical
    if ($null -ne $RollbackSelection -and ($existing -or @(Get-CatDeskDaemonProcessCandidates -Canonical $Canonical).Count)) {
        Write-RedactedStatus 'RECOVERY_RELEASE_AUTHORITY_REQUIRED' 'rollback cannot replace an existing or ambiguous backend owner'
        return
    }
    if ($existing -and -not $existing.MatchesCanonical) {
        Write-RedactedStatus 'TRANSPORT_VERIFICATION_FAILED' 'local backend owner refused' '' 'LOCAL_MCP_LISTENER_IDENTITY_MISMATCH'; return
    }
    if ($Mode -eq 'plan' -or -not $Execute) {
        $ready = Get-LocalMcpReadiness -LocalMcp $local -Canonical $Canonical
        if ($ready.Ready) { Write-RedactedStatus 'LOCAL_BACKEND_READY' 'local backend only; other layers not examined' }
        else { Write-RedactedStatus 'TRANSPORT_VERIFICATION_FAILED' 'local backend is not ready' '' ([string]$ready.Gate) }
        return
    }
    $started = $null
    if (-not $existing) {
        $remaining = [Math]::Min(5000, [Math]::Max(1, [int]($deadline - (Get-BackendOnlyUtcNow)).TotalMilliseconds))
        try { $supported = Test-BackendOnlySupport -Canonical $Canonical -TimeoutMilliseconds $remaining } catch { $supported = $false }
        if (-not $supported) { Write-RedactedStatus 'TRANSPORT_VERIFICATION_FAILED' 'verified image does not support backend-only startup' '' 'LOCAL_MCP_BACKEND_ONLY_UNSUPPORTED'; return }
        # Do not retire any stale process until its verified replacement has
        # proved this closed mode. No foreign listener or same-path racer wins.
        $launchHash = $ExpectedBuildSha256
        $launchFingerprint = $BuildFingerprintPath
        if ($RollbackFromSha256 -or $null -ne $SupervisedSelection -or ($RollbackFailedPromotion -and $null -ne $RetainedSelection)) {
            if (@(Get-CatDeskDaemonProcessCandidates -Canonical $Canonical).Count) {
                Write-RedactedStatus 'RECOVERY_RELEASE_AUTHORITY_REQUIRED' 'a backend owner appeared before rollback launch'
                return
            }
            if ($null -ne $RollbackSelection) {
                $launchHash = $RollbackSelection.Current.Hash
                $launchFingerprint = ''
            }
        } else {
            [void](Stop-StaleCanonicalCatDeskDaemonForRecovery -Canonical $Canonical -LocalMcp $local)
        }
        if (Get-LoopbackCatDeskListener -Port $local.Port -Canonical $Canonical) { throw 'local backend listener changed before launch' }
        $rechecked = Get-CanonicalCatDeskIdentity -Root $Root -ExpectedHash $launchHash -FingerprintPath $launchFingerprint
        if ($rechecked.Path -cne $Canonical.Path -or $rechecked.Sha256 -cne $Canonical.Sha256) { throw 'local backend release changed before launch' }
        if ((Get-BackendOnlyUtcNow) -lt $deadline) { $started = Start-BackendOnlyDaemon -Canonical $Canonical -Root $Root -Config $ConfigPath }
    }
    $provenSelection = if ($null -ne $RollbackSelection) { $RollbackSelection } else { $SupervisedSelection }
    $lastGate = 'LOCAL_MCP_RESPONSE_UNAVAILABLE'
    while ((Get-BackendOnlyUtcNow) -lt $deadline) {
        $ready = Get-LocalMcpReadiness -LocalMcp $local -Canonical $Canonical -ExpectedDaemonProcess $started -RequireBearer:($null -ne $RetainedSelection -or $null -ne $RollbackSelection -or $null -ne $SupervisedSelection)
        if ($ready.Ready) {
            if ($null -ne $RollbackSelection) {
                Write-RedactedStatus 'ROLLBACK_CURRENT_BACKEND_READY' 'the exact selected backend passed authenticated MCP'
                return
            }
            if ($null -ne $RetainedSelection) {
                try {
                    Confirm-CatDeskRecoveredPredecessor -Root $Root -Selection $RetainedSelection -HeldLifecycleLease $StoppedLifecycleLease
                } catch {
                    Write-RedactedStatus 'RECOVERY_RELEASE_AUTHORITY_REQUIRED' 'authenticated backend is ready but retained selection could not be confirmed'
                    return
                }
            }
            $source = if (($RollbackFromSha256 -or $RollbackFailedPromotion) -and $null -ne $RetainedSelection) { 'LAST_KNOWN_GOOD' } else { '' }
            Write-RedactedStatus 'LOCAL_BACKEND_READY' 'local backend only; Wake, GUI and official runtime not examined or started' $source
            return
        }
        $lastGate = [string]$ready.Gate
        # Existing canonical listeners are not recycled on a timeout: the full
        # path's external-readiness proof is deliberately not weakened here.
        if ($existing -or $lastGate -in @('LOCAL_MCP_AUTH_TOKEN_INVALID','LOCAL_MCP_AUTH_SCOPE_INVALID','LOCAL_MCP_LISTENER_IDENTITY_MISMATCH','LOCAL_MCP_LAUNCHED_PROCESS_MISMATCH')) { break }
        if ($started -is [Diagnostics.Process] -and $started.HasExited) {
            if ($null -ne $provenSelection -and $started.ExitCode -ne 0 -and $lastGate -ceq 'LOCAL_MCP_LISTENER_MISSING') {
                try {
                    if ($null -ne $SupervisedSelection) {
                        $observed = Get-SupervisedBackendRollbackSelection -Root $Root -Lease $StoppedLifecycleLease
                        if ($null -eq $observed -or $observed.Promotion.transactionId -cne $SupervisedSelection.Promotion.transactionId -or
                            $observed.Promotion.authorizationId -cne $SupervisedSelection.Promotion.authorizationId) {
                            throw 'reviewed promotion authority changed'
                        }
                    } else {
                        $observed = Get-ExactBackendRollbackSelection -Root $Root -Lease $StoppedLifecycleLease
                    }
                    if ($observed.Current.Slot -cne $provenSelection.Current.Slot -or
                        $observed.Current.Generation -ne $provenSelection.Current.Generation -or
                        $observed.Previous.Slot -cne $provenSelection.Previous.Slot -or
                        $observed.Previous.Generation -ne $provenSelection.Previous.Generation -or
                        $observed.Previous.Hash -cne $provenSelection.Previous.Hash -or
                        (Get-CanonicalCatDeskIdentity -Root $Root -ExpectedHash $observed.Current.Hash).Sha256 -cne $Canonical.Sha256 -or
                        @(Get-CatDeskDaemonProcessCandidates -Canonical $Canonical).Count -or
                        (Get-LoopbackCatDeskListener -Port $local.Port -Canonical $Canonical)) {
                        throw 'rollback source or process ownership changed'
                    }
                    [void](Restore-CatDeskCanonicalRelease -Root $Root -Trusted $observed.Previous)
                    $restored = Get-CanonicalCatDeskIdentity -Root $Root -ExpectedHash $observed.Previous.Hash -FingerprintPath $BuildFingerprintPath
                } catch {
                    Write-RedactedStatus 'RECOVERY_RELEASE_AUTHORITY_REQUIRED' 'exact rollback could not restore and verify the retained pair'
                    return
                }
                Invoke-BackendOnlyBootstrap -Root $Root -Canonical $restored -RetainedSelection $observed -StoppedLifecycleLease $StoppedLifecycleLease
                return
            }
            Write-RedactedStatus 'TRANSPORT_VERIFICATION_FAILED' 'owned backend exited before verified readiness' '' 'LOCAL_MCP_LAUNCHED_PROCESS_EXITED'
            return
        }
        Start-Sleep -Milliseconds 250
    }
    Write-RedactedStatus 'TRANSPORT_VERIFICATION_FAILED' 'bounded local backend readiness did not converge' '' $lastGate
}

function Test-IndependentBackendHandoffHost {
    [bool](Invoke-BootstrapSeam -Name 'IndependentHandoffHost' -Arguments @() -Default {
        if (-not ('CatDesk.BackendHandoffHost' -as [type])) {
            Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
namespace CatDesk {
    public static class BackendHandoffHost {
        [DllImport("kernel32.dll")]
        private static extern IntPtr GetCurrentProcess();
        [DllImport("kernel32.dll")]
        private static extern bool IsProcessInJob(IntPtr process, IntPtr job, out bool contained);
        public static bool IsIndependent() {
            bool contained;
            return IsProcessInJob(GetCurrentProcess(), IntPtr.Zero, out contained) && !contained;
        }
    }
}
'@
        }
        [CatDesk.BackendHandoffHost]::IsIndependent()
    })
}

function Wait-BackendHandoffOwner {
    param($Process, $Local, $Canonical, [string]$OwnerMode, [DateTime]$Deadline)
    while ((Get-BackendOnlyUtcNow) -lt $Deadline -and -not $Process.HasExited) {
        $listener = Get-LoopbackCatDeskListener -Port $Local.Port -Canonical $Canonical
        if ($null -ne $listener) {
            if (-not $listener.MatchesCanonical -or $listener.Pid -ne $Process.Id -or
                $listener.OwnerMode -cne $OwnerMode) { return $false }
            if ($Process.HasExited -or (Get-BackendOnlyUtcNow) -ge $Deadline) { return $false }
            $probe = Get-LocalMcpReadiness -LocalMcp $Local -Canonical $Canonical -ExpectedDaemonProcess $Process -RequireBearer
            if ($probe.Ready) { return (-not $Process.HasExited -and (Get-BackendOnlyUtcNow) -lt $Deadline) }
            # A slow local MCP startup can time out after the listener first appears.
            # Recheck ownership on the next poll before another authenticated probe.
            if ($probe.Gate -cne 'LOCAL_MCP_RESPONSE_TIMEOUT') { return $false }
        }
        Start-Sleep -Milliseconds 250
    }
    return $false
}

function Invoke-BackendOnlyHandoff {
    param([string]$Root, [System.IO.FileStream]$StoppedLifecycleLease)
    if ($ExpectedBuildSha256 -cnotmatch '\A[a-f0-9]{64}\z' -or $ExpectedOwnerPid -le 0 -or
        $ExpectedOwnerCreatedUtc -cnotmatch '\A[0-9TZ+:.\-]{20,33}\z') {
        Write-RedactedStatus 'BACKEND_HANDOFF_EXPECTED_IDENTITY_REQUIRED' 'pass the exact original owner and verified release identity'
        return
    }
    if ($Execute -and $null -eq $StoppedLifecycleLease) {
        Write-RedactedStatus 'BACKEND_HANDOFF_RELEASE_UNAVAILABLE' 'handoff requires the canonical lifecycle lease'
        return
    }
    if ((Get-CatDeskReleaseStartupGate -Root $Root -HeldLifecycleLease $StoppedLifecycleLease) -cne 'READY') {
        Write-RedactedStatus 'BACKEND_HANDOFF_RELEASE_UNAVAILABLE' 'canonical lifecycle gate refused the handoff'
        return
    }
    $canonical = Get-CanonicalCatDeskIdentity -Root $Root -ExpectedHash $ExpectedBuildSha256 -FingerprintPath $BuildFingerprintPath
    $local = Get-ConfiguredLocalMcp -Path $ConfigPath
    $original = Get-LoopbackCatDeskListener -Port $local.Port -Canonical $canonical
    if ($null -eq $original -or -not $original.MatchesCanonical -or $original.OwnerMode -cne 'FULL_STACK' -or
        $original.Pid -ne $ExpectedOwnerPid -or $original.CreationTimeUtc -cne $ExpectedOwnerCreatedUtc) {
        Write-RedactedStatus 'BACKEND_HANDOFF_OWNER_CHANGED' 'the exact full-stack listener could not be established'
        return
    }
    $daemons = @(Get-CatDeskDaemonProcessCandidates -Canonical $canonical)
    if ($daemons.Count -ne 1 -or -not $daemons[0].MatchesCanonical -or
        $daemons[0].Pid -ne $original.Pid -or $daemons[0].CreationTimeUtc -cne $original.CreationTimeUtc) {
        Write-RedactedStatus 'BACKEND_HANDOFF_OWNER_CHANGED' 'another daemon or stale process identity prevents the handoff'
        return
    }
    if (-not (Test-BackendOnlySupport -Canonical $canonical) -or
        -not (Get-LocalMcpReadiness -LocalMcp $local -Canonical $canonical -RequireBearer).Ready) {
        Write-RedactedStatus 'BACKEND_HANDOFF_PREFLIGHT_REFUSED' 'backend-only support or authenticated local MCP was unverified'
        return
    }
    if (-not $Execute) {
        Write-RedactedStatus 'BACKEND_HANDOFF_FULL_STACK_ROLLBACK_UNQUALIFIED' 'original owner verified; rollback can start transport and dispatch eligible work'
        return
    }

    try {
        $stopped = Stop-CatDeskListenerProcessForRecovery -LocalMcp $local -Canonical $canonical -Candidate $original -FailureMessage 'canonical owner exit was unproven'
    } catch {
        Write-RedactedStatus 'BACKEND_HANDOFF_RECOVERY_REQUIRED' 'original owner exit is unproven'
        return
    }
    if (-not $stopped) {
        Write-RedactedStatus 'BACKEND_HANDOFF_OWNER_CHANGED' 'the original listener changed before stop'
        return
    }
    $replacement = $null
    try {
        if ((Get-LoopbackCatDeskListener -Port $local.Port -Canonical $canonical) -or
            @(Get-CatDeskDaemonProcessCandidates -Canonical $canonical).Count) {
            throw 'a listener or daemon appeared before launch'
        }
        $rechecked = Get-CanonicalCatDeskIdentity -Root $Root -ExpectedHash $ExpectedBuildSha256 -FingerprintPath $BuildFingerprintPath
        if ($rechecked.Path -cne $canonical.Path -or $rechecked.Sha256 -cne $canonical.Sha256) {
            throw 'canonical identity changed after stop'
        }
        $replacement = Start-BackendOnlyDaemon -Canonical $rechecked -Root $Root -Config $ConfigPath
        $deadline = (Get-BackendOnlyUtcNow).AddSeconds([Math]::Min(60,$ReadyTimeoutSeconds))
        if (Wait-BackendHandoffOwner -Process $replacement -Local $local -Canonical $canonical -OwnerMode 'BACKEND_ONLY' -Deadline $deadline) {
            Write-RedactedStatus 'BACKEND_HANDOFF_LOCAL_READY' 'same installed release verified under its backend-only owner'
            return
        }
    } catch {
        # Reconcile exact child and listener ownership before any restoration.
    }
    if ($null -ne $replacement -and -not $replacement.HasExited) {
        try {
            $replacement.Kill()
            if (-not $replacement.WaitForExit(5000)) { throw 'replacement process exit unproven' }
        } catch {
            Write-RedactedStatus 'BACKEND_HANDOFF_RECOVERY_REQUIRED' 'replacement exit is unproven'
            return
        }
    }
    try {
        if ((Get-LoopbackCatDeskListener -Port $local.Port -Canonical $canonical) -or
            @(Get-CatDeskDaemonProcessCandidates -Canonical $canonical).Count) {
            throw 'listener or daemon exists before restoration'
        }
        $retained = Get-CanonicalCatDeskIdentity -Root $Root -ExpectedHash $ExpectedBuildSha256 -FingerprintPath $BuildFingerprintPath
        $restored = Start-CanonicalDaemon -Canonical $retained -Root $Root -Config $ConfigPath
        $deadline = (Get-BackendOnlyUtcNow).AddSeconds([Math]::Min(60,$ReadyTimeoutSeconds))
        if (Wait-BackendHandoffOwner -Process $restored -Local $local -Canonical $retained -OwnerMode 'FULL_STACK' -Deadline $deadline) {
            Write-RedactedStatus 'BACKEND_HANDOFF_FULL_STACK_RESTORED' 'same installed release restored after handoff refusal'
            return
        }
    } catch {
        # Leave the existing supervisor to reconcile the exact local owner.
    }
    Write-RedactedStatus 'BACKEND_HANDOFF_RECOVERY_REQUIRED' 'check the installed local owner before further action'
}

function Invoke-CanonicalStackBootstrap {
    $root=(Resolve-Path -LiteralPath $Workspace -ErrorAction Stop).Path
    if($ReadyTimeoutSeconds -lt 5 -or $ReadyTimeoutSeconds -gt 180){throw 'readiness timeout is invalid'}
    if ($HandoffBackendOnly -and $Execute) {
        if (-not (Test-IndependentBackendHandoffHost)) {
            Write-RedactedStatus 'BACKEND_HANDOFF_INDEPENDENT_OWNER_REQUIRED' 'persistent handoff requires an independent operator process'
        } else {
            # A failed handoff restores full-stack startup, which can dispatch due Wake work.
            # Keep the installed owner serving until that rollback can honor the maintenance scope.
            Write-RedactedStatus 'BACKEND_HANDOFF_FULL_STACK_ROLLBACK_UNQUALIFIED' 'rollback can start transport and dispatch eligible work'
        }
        return
    }
    if($Mode -eq 'plan' -or -not $Execute){Invoke-CanonicalStackBootstrapCore;return}
    $lease=$null
    try{
        try{$lease=Enter-CatDeskStoppedLifecycleLease -Root $root}catch{
            $cause = $_.Exception.GetBaseException()
            if ($cause -is [IO.IOException] -and $cause.HResult -eq [int]0x80070020) {
                Write-RedactedStatus 'RELEASE_LIFECYCLE_BUSY' 'canonical lifecycle owner holds the Windows lease'
            } else {
                Write-RedactedStatus 'RECOVERY_RELEASE_AUTHORITY_REQUIRED' 'canonical lifecycle owner lease is unavailable'
            }
            return
        }
        Invoke-CanonicalStackBootstrapCore -StoppedLifecycleLease $lease
    }finally{if($null -ne $lease){$lease.Dispose()}}
}

function Invoke-CanonicalStackBootstrapCore {
    param([System.IO.FileStream]$StoppedLifecycleLease=$null)
    $root=(Resolve-Path -LiteralPath $Workspace -ErrorAction Stop).Path;if($ReadyTimeoutSeconds -lt 5 -or $ReadyTimeoutSeconds -gt 180){throw "readiness timeout is invalid"}
    if ($HandoffBackendOnly) {
        Invoke-BackendOnlyHandoff -Root $root -StoppedLifecycleLease $StoppedLifecycleLease
        return
    }
    # The original reviewed transaction owns a split pair as well as a
    # matching one. Check both journals before ordinary LKG recovery.
    $startupGate = Get-CatDeskReleaseStartupGate -Root $root -HeldLifecycleLease $StoppedLifecycleLease
    if ($startupGate -cne 'READY') {
        Write-RedactedStatus $startupGate 'canonical startup is waiting for release ownership or reconciliation'
        return
    }
    if ($RollbackFromSha256) {
        Invoke-ExactBackendRollback -Root $root -Lease $StoppedLifecycleLease
        return
    }
    $supervisedSelection = $null
    if ($RollbackFailedPromotion) {
        try { $supervisedSelection = Get-SupervisedBackendRollbackSelection -Root $root -Lease $StoppedLifecycleLease } catch {}
    }
    if ($null -ne $supervisedSelection) {
        # Recover an interrupted predecessor write only from the known binary
        # and one of its two measured fingerprint values, never a third image.
        try {
            $binary = Assert-CatDeskRecoveryContainedPath $root (Join-Path $root 'target\release\catdesk.exe') 'rollback binary' -AllowMissingLeaf
            $measured = if (Test-Path -LiteralPath $binary -PathType Leaf) { Get-CatDeskRecoverySha256 $binary } else { '' }
            if ($measured -ceq $supervisedSelection.Previous.Hash) {
                $fingerprint = Assert-CatDeskRecoveryContainedPath $root "$binary.sha256" 'rollback fingerprint'
                $recorded = Get-VerifiedBuildFingerprint -FingerprintPath $fingerprint
                if ($recorded -cnotin @($measured, $supervisedSelection.Current.Hash)) {
                    throw 'unrecognized interrupted rollback fingerprint'
                }
                if ($recorded -cne $measured) {
                    $local = Get-ConfiguredLocalMcp -Path $ConfigPath
                    $identity = [pscustomobject]@{Path=$binary;Sha256=$measured}
                    if (!(Get-LocalMcpProbeHeaders -LocalMcp $local).ContainsKey('Authorization') -or
                        @(Get-CatDeskDaemonProcessCandidates -Canonical $identity).Count -or
                        (Get-LoopbackCatDeskListener -Port $local.Port -Canonical $identity)) {
                        throw 'interrupted rollback ownership is unproven'
                    }
                    [void](Restore-CatDeskCanonicalFromLastKnownGood -Root $root -ExpectedHash $measured -AllowRetainedPredecessor)
                }
                $restored = Get-CanonicalCatDeskIdentity -Root $root -ExpectedHash $measured
                Invoke-BackendOnlyBootstrap -Root $root -Canonical $restored -RetainedSelection $supervisedSelection -StoppedLifecycleLease $StoppedLifecycleLease
                return
            }
        } catch {
            Write-RedactedStatus 'RECOVERY_RELEASE_AUTHORITY_REQUIRED' 'interrupted supervised rollback requires its retained release evidence'
            return
        }
    }
    $releaseRestored=$false;$releaseRecoverySource=''
    try {
        $canonical=Get-CanonicalCatDeskIdentity -Root $root -ExpectedHash $ExpectedBuildSha256 -FingerprintPath $BuildFingerprintPath
    } catch {
        if ($_.Exception.Message -ceq "canonical CatDesk release path is unsafe") {
            Write-RedactedStatus 'RECOVERY_RELEASE_AUTHORITY_REQUIRED' 'canonical release paths are unsafe'
            return
        }
        if($Mode -eq "recover" -and -not $Execute){
            $assessment = Get-CanonicalReleaseRecoveryAssessment -Root $root -ExpectedHash $ExpectedBuildSha256 -FingerprintPath $BuildFingerprintPath
            Write-RedactedStatus $assessment.State "trusted reviewed release recovery assessment" $assessment.RecoverySource
            return
        }
        if($Mode -ne "recover"){throw}
        try {
            $requested = Get-RequestedCatDeskFingerprint $root $ExpectedBuildSha256 $BuildFingerprintPath
            $pinnedPredecessor = $BackendOnly -and -not [string]::IsNullOrWhiteSpace($ExpectedBuildSha256)
            $recovery=Repair-CanonicalReleaseForRecovery -Root $root -Config $ConfigPath -ExpectedHash $requested -AllowRetainedPredecessor:$pinnedPredecessor
            $canonical=Get-CanonicalCatDeskIdentity -Root $root -ExpectedHash $requested -FingerprintPath $BuildFingerprintPath
            $releaseRestored=$true;$releaseRecoverySource=[string]$recovery.Source
        } catch {
            $authorityState = if ($_.Exception.Message -eq 'LKG_AUTHORITY_MISSING') { 'LKG_AUTHORITY_MISSING' } elseif ($_.Exception.Message -eq 'LKG_AUTHORITY_AMBIGUOUS_OR_DAMAGED') { 'LKG_AUTHORITY_AMBIGUOUS_OR_DAMAGED' } else { 'RECOVERY_RELEASE_AUTHORITY_REQUIRED' }
            Write-RedactedStatus $authorityState "trusted reviewed release recovery was unavailable or unproven"
            return
        }
    }
    # Detect a journal that appeared during the identity or recovery checks.
    $startupGate = Get-CatDeskReleaseStartupGate -Root $root -HeldLifecycleLease $StoppedLifecycleLease
    if ($startupGate -cne 'READY') {
        Write-RedactedStatus $startupGate 'canonical startup is waiting for release ownership or reconciliation'
        return
    }
    if ($BackendOnly) {
        $retainedSelection = $null
        if ($ConfirmRetainedSelection -and $Mode -ceq 'recover' -and $Execute -and $ExpectedBuildSha256) {
            try {
                # A valid, exact predecessor already on disk also permits readback
                # after a prior command stopped between repair and confirmation.
                $retainedSelection = Get-CatDeskRetainedReleasePredecessor -Root $root -ExpectedHash $canonical.Sha256
            } catch {
                Write-RedactedStatus 'RECOVERY_RELEASE_AUTHORITY_REQUIRED' 'retained selection evidence could not be verified'
                return
            }
        }
        $eligibleFailure = if ($null -ne $supervisedSelection -and -not $releaseRestored -and
            $canonical.Sha256 -ceq $supervisedSelection.Current.Hash) { $supervisedSelection } else { $null }
        Invoke-BackendOnlyBootstrap -Root $root -Canonical $canonical -RetainedSelection $retainedSelection -StoppedLifecycleLease $StoppedLifecycleLease -SupervisedSelection $eligibleFailure
        return
    }
    $localMcp=Get-ConfiguredLocalMcp -Path $ConfigPath;$runtimeAlias=Get-ConfiguredRuntimeAlias -Path $ConfigPath;$client=Find-TunnelClient -ExplicitPath $TunnelClientPath;if(-not $client){throw "official runtime client unavailable"};$setup=Join-Path $root "scripts\setup-secure-mcp.ps1";$diskMode=Read-OfficialRuntimeProcessMode -Path $ConfigPath;$existing=Get-LoopbackCatDeskListener -Port $localMcp.Port -Canonical $canonical;$launched=$false
    [void](Get-LocalMcpProbeHeaders -LocalMcp $localMcp)
    Test-CodexOnDemandPrerequisites
    $wakeReady=Test-WakeBridgeRuntime -Root $root
    if($Mode -eq "plan"){
        if($diskMode -eq "external_foreground"){Write-RedactedStatus "ORDERED_MIGRATION_REQUIRED" "redacted preflight";return}
        if($diskMode -ne "official_runtime"){Write-RedactedStatus "OFFICIAL_RUNTIME_REQUIRED" "redacted preflight";return}
        if($existing -and -not $existing.MatchesCanonical){Write-RedactedStatus "CANONICAL_RELOAD_REQUIRED" "redacted preflight";return}
        $localPlan=Get-LocalMcpReadiness -LocalMcp $localMcp -Canonical $canonical
        if(-not $localPlan.Ready){Write-RedactedStatus "LOCAL_MCP_NOT_READY" "redacted preflight" "" ([string]$localPlan.Gate);return}
        $runtimePlan=Get-OfficialRuntimeVerification -Root $root -TimeoutSeconds 5 -Alias $runtimeAlias -ClientPath $client
        if(-not $runtimePlan.Verified){Write-RedactedStatus "OFFICIAL_RUNTIME_NOT_READY" "redacted preflight" "" ([string]$runtimePlan.Gate);return}
        if(-not $wakeReady){Write-RedactedStatus "PREFLIGHT_CORE_READY_WAKE_PENDING" "local MCP and official runtime verified; Wake runtime pending" "" 'WAKE_RUNTIME_NOT_READY';return}
        Write-RedactedStatus "PREFLIGHT_READY" "local MCP and official runtime verified; Codex app-server remains on-demand"
        return
    }
    if(-not $Execute){throw "recovery requires -Execute after a successful plan"};if($diskMode -ne "official_runtime" -and $diskMode -ne "external_foreground"){throw "official runtime configuration is unavailable or unverified"}
    # A daemon can remain alive after losing its listener.  Previously that shape
    # looked identical to "no daemon", so recovery launched a second copy that
    # could not converge while the stale canonical process still held runtime
    # ownership.  Recover only the exact unambiguous canonical daemon case; a
    # foreign or multiple daemon process remains fail-closed.
    if($null -eq $existing){[void](Stop-StaleCanonicalCatDeskDaemonForRecovery -Canonical $canonical -LocalMcp $localMcp);$existing=Get-LoopbackCatDeskListener -Port $localMcp.Port -Canonical $canonical}
    $mustRestart=($null -ne $existing -and (-not $existing.MatchesCanonical -or $diskMode -eq "external_foreground"));if($mustRestart){[void](Stop-CatDeskListenerProcessForRecovery -LocalMcp $localMcp -Canonical $canonical -Candidate $existing -FailureMessage "verified CatDesk did not stop");$afterStop=Get-LoopbackCatDeskListener -Port $localMcp.Port -Canonical $canonical;if($null -ne $afterStop){throw "CatDesk listener replacement appeared during recovery mutation"};$existing=$null}
    if($diskMode -eq "external_foreground"){Invoke-OrderedOfficialRuntimeMigration -SetupScript $setup -Path $ConfigPath;if((Read-OfficialRuntimeProcessMode -Path $ConfigPath) -ne "official_runtime"){throw "official runtime migration was not durable"}}
    # A canonical listener can remain alive while its MCP request path stops
    # answering. Distinguish that downstream failure from a tunnel failure.
    # Only the exact timeout + independently healthy official-runtime shape may
    # recycle the pinned local daemon; no tunnel connect/stop/create operation is
    # performed here. Every other local failure remains fail-closed/readiness-only.
    if($null -ne $existing -and $existing.MatchesCanonical -and $diskMode -eq "official_runtime"){
        $localBeforeRecovery=Get-LocalMcpReadiness -LocalMcp $localMcp -Canonical $canonical
        if(-not $localBeforeRecovery.Ready -and [string]$localBeforeRecovery.Gate -eq 'LOCAL_MCP_RESPONSE_TIMEOUT'){
            $runtimeBeforeLocalRecovery=Get-OfficialRuntimeVerification -Root $root -TimeoutSeconds 5 -Alias $runtimeAlias -ClientPath $client
            if($runtimeBeforeLocalRecovery.Verified -and [string]$runtimeBeforeLocalRecovery.Gate -eq 'READY'){
                [void](Stop-CatDeskListenerProcessForRecovery -LocalMcp $localMcp -Canonical $canonical -Candidate $existing -FailureMessage "timed-out canonical CatDesk MCP did not stop")
                $afterLocalRecoveryStop=Get-LoopbackCatDeskListener -Port $localMcp.Port -Canonical $canonical
                if($null -ne $afterLocalRecoveryStop){throw "CatDesk listener replacement appeared during local MCP timeout recovery"}
                $existing=$null
            }
        }
    }
    # Prerequisite repair/migration phases are independently bounded above. Start
    # the final convergence budget only after they complete so one recover command
    # retains the full readiness window even after a long but successful repair.
    $readinessDeadline=[DateTime]::UtcNow.AddSeconds($ReadyTimeoutSeconds)
    $launchedDaemonProcess=$null
    if(-not $existing){
        $launchedDaemonProcess=Start-CanonicalDaemon -Canonical $canonical -Root $root -Config $ConfigPath
        # Pin the exact child immediately. Readiness below must bind to this
        # process instance rather than accepting a canonical same-path racer.
        $null=$launchedDaemonProcess.Handle
        $launched=$true
    }
    # The official runtime is externally owned. A transient status/health
    # observation does not prove the canonical daemon is bad, so never recycle a
    # verified existing daemon merely to retry the external-runtime probe. The
    # bounded convergence loop below retries both gates and reports its final
    # fixed reason without taking tunnel ownership.
    try {
        Wait-FullStackReadiness -Root $root -LocalMcp $localMcp -TimeoutSeconds $ReadyTimeoutSeconds -Canonical $canonical -Alias $runtimeAlias -ClientPath $client -Deadline $readinessDeadline -ExpectedDaemonProcess $launchedDaemonProcess|Out-Null
    } catch {
        $gate=Get-RedactedReadinessFailureGate -Message ([string]$_.Exception.Message)
        Save-RedactedRecoveryEvidence -Root $root -State 'TRANSPORT_VERIFICATION_FAILED' -Gate $gate
        Write-RedactedStatus 'TRANSPORT_VERIFICATION_FAILED' 'bounded local/runtime readiness did not converge' '' $gate
        return
    }
    # Core recovery checkpoint: local/runtime health may re-use an already-matching
    # reviewed LKG, but operational health alone must never mint or advance rollback
    # authority. A healthy valid canonical pair remains restartable even when LKG
    # authority is missing; broken-pair recovery still requires reviewed authority.
    $operationalPair=Get-CatDeskCanonicalPairEvidence $root
    try { [void](Save-CatDeskLastKnownGoodRelease -Root $root -Canonical $operationalPair -Source 'operational_verified') } catch {}
    # Wake is a separate layer. Finish bounded core convergence first so an
    # unavailable or unrepairable Wake runtime cannot prevent local MCP and
    # official-runtime recovery. The installed host still owns its own state.
    if(-not $wakeReady){
        try {
            Invoke-WakeBridgeRuntimeRepair -Root $root
            $wakeReady=Test-WakeBridgeRuntime -Root $root
        } catch { $wakeReady=$false }
    }
    if($wakeReady){
        try { [void](Start-CatDeskWakeHost -Root $root) } catch { $wakeReady=$false }
    }
    # Wake repair or host start may outlast the first core observation. Recheck
    # the exact daemon and externally owned runtime immediately before writing
    # either full or partial recovery evidence.
    try {
        Wait-FullStackReadiness -Root $root -LocalMcp $localMcp -TimeoutSeconds $ReadyTimeoutSeconds -Canonical $canonical -Alias $runtimeAlias -ClientPath $client -Deadline ([DateTime]::UtcNow.AddSeconds($ReadyTimeoutSeconds)) -ExpectedDaemonProcess $launchedDaemonProcess|Out-Null
    } catch {
        $gate=Get-RedactedReadinessFailureGate -Message ([string]$_.Exception.Message)
        Save-RedactedRecoveryEvidence -Root $root -State 'TRANSPORT_VERIFICATION_FAILED' -Gate $gate
        Write-RedactedStatus 'TRANSPORT_VERIFICATION_FAILED' 'bounded local/runtime readiness did not converge' '' $gate
        return
    }
    $recoveryState=if($wakeReady){'CONNECTED_VERIFIED'}else{'CORE_CONNECTED_WAKE_PENDING'}
    $recoveryGate=if($wakeReady){'READY'}else{'WAKE_RUNTIME_NOT_READY'}
    Save-RedactedRecoveryEvidence -Root $root -State $recoveryState -Gate $recoveryGate
    # A GUI failure must not alter the verified daemon/tunnel result.  The UI
    # is a separate observer/control surface that can be relaunched later.
    try { [void](Start-CatDeskBinagotchyGui -Canonical $canonical -Root $root) } catch {}
    if($wakeReady){
        Write-RedactedStatus "CONNECTED_VERIFIED" "local MCP and official runtime verified" $releaseRecoverySource
    } else {
        Write-RedactedStatus "CORE_CONNECTED_WAKE_PENDING" "local MCP and official runtime verified; Wake runtime pending" '' 'WAKE_RUNTIME_NOT_READY'
    }
}

if($MyInvocation.InvocationName -ne '.'){Invoke-CanonicalStackBootstrap}
