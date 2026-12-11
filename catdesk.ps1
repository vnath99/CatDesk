[CmdletBinding()]
param(
    [Parameter(Mandatory = $true, Position = 0)]
    [ValidateSet('install', 'start', 'status', 'diagnose', 'doctor', 'recover', 'stop', 'autostart', 'wake', 'promote', 'handoff-backend-only')]
    [string]$Command,
    [Parameter(Position = 1)]
    [string]$AutostartAction = '',
    [Parameter(Position = 2)]
    [string]$WakeTerminalTaskId = '',
    [string]$Workspace = '',
    [string]$ConfigPath = (Join-Path ([Environment]::GetFolderPath('UserProfile')) '.catdesk\config.toml'),
    [string]$ExpectedBuildSha256 = '',
    [string]$RollbackFromSha256 = '',
    [switch]$RollbackFailedPromotion,
    [string]$BuildFingerprintPath = '',
    [int]$ReadyTimeoutSeconds = 180,
    [switch]$BackendOnly,
    [int]$HandoffOwnerPid,
    [string]$HandoffOwnerCreatedUtc,
    [switch]$ExecuteHandoff,
    [string]$ObservationFile = '',
    [string]$ProjectWorkspace = '',
    [string]$WakeRoot = '',
    [switch]$Human,
    [hashtable]$TestSeams = @{}
)

# The only public consumer lifecycle entry point. Lower-level scripts remain
# internal/advanced implementation details. Routine commands use an existing
# fingerprinted release and never initiate build or release-creation work.
$ErrorActionPreference = 'Stop'
# `$PSScriptRoot` is not reliably populated while PowerShell is evaluating
# parameter default expressions for a script launched through `-File`. Resolve
# facade-relative defaults only after parameter binding has completed.
if ([string]::IsNullOrWhiteSpace($Workspace)) { $Workspace = $PSScriptRoot }
if ([string]::IsNullOrWhiteSpace($BuildFingerprintPath)) {
    $BuildFingerprintPath = Join-Path $Workspace 'target\release\catdesk.exe.sha256'
}
$script:LifecycleSeams = $TestSeams
$engineExpectedPath = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot 'scripts\start-catdesk-stack.ps1'))
try {
    $engineInfo = Get-Item -LiteralPath $engineExpectedPath -Force -ErrorAction Stop
    if (-not ($engineInfo -is [System.IO.FileInfo])) { throw 'canonical lifecycle engine is unavailable' }
    if (($engineInfo.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) { throw 'canonical lifecycle engine is unavailable' }
    $engineObservedPath = [System.IO.Path]::GetFullPath($engineInfo.FullName)
    if (-not [string]::Equals($engineExpectedPath, $engineObservedPath, [System.StringComparison]::OrdinalIgnoreCase)) {
        throw 'canonical lifecycle engine is unavailable'
    }
    $enginePath = $engineObservedPath
    # The dot-sourced lifecycle engine has its own parameter block with several of
    # the same names as this public facade.  Bind every duplicate explicitly:
    # otherwise the helper evaluates its defaults in this scope and can transiently
    # replace caller-bound identity/timeout values (or fail while resolving its
    # own `$PSScriptRoot`).  Retain the snapshots after import as a second barrier
    # against a future helper body assigning one of these public variables.
    $facadeWorkspace = $Workspace
    $facadeConfigPath = $ConfigPath
    $facadeExpectedBuildSha256 = $ExpectedBuildSha256
    $facadeRollbackFromSha256 = $RollbackFromSha256
    $facadeRollbackFailedPromotion = [bool]$RollbackFailedPromotion
    $facadeBuildFingerprintPath = $BuildFingerprintPath
    $facadeReadyTimeoutSeconds = $ReadyTimeoutSeconds
    $facadeBackendOnly = [bool]$BackendOnly
    . $enginePath -Workspace $facadeWorkspace -ConfigPath $facadeConfigPath -ExpectedBuildSha256 $facadeExpectedBuildSha256 -BuildFingerprintPath $facadeBuildFingerprintPath -ReadyTimeoutSeconds $facadeReadyTimeoutSeconds -BackendOnly:$facadeBackendOnly
    $Workspace = $facadeWorkspace
    $ConfigPath = $facadeConfigPath
    $ExpectedBuildSha256 = $facadeExpectedBuildSha256
    $RollbackFromSha256 = $facadeRollbackFromSha256
    $RollbackFailedPromotion = $facadeRollbackFailedPromotion
    $BuildFingerprintPath = $facadeBuildFingerprintPath
    $ReadyTimeoutSeconds = $facadeReadyTimeoutSeconds
    $BackendOnly = $facadeBackendOnly
} catch {
    [pscustomobject][ordered]@{ command = $Command; state = 'STATUS_UNAVAILABLE'; detail = 'stage=LIFECYCLE_INITIALIZATION' } |
        ConvertTo-Json -Compress
    exit 0
}

function Invoke-LifecycleSeam {
    param([string]$Name, [object[]]$Arguments, [scriptblock]$Default)
    if ($script:LifecycleSeams.ContainsKey($Name)) { return & $script:LifecycleSeams[$Name] @Arguments }
    return & $Default @Arguments
}

function Write-LifecycleStatus {
    param([string]$State, [string]$Detail = 'redacted')
    # States are intentionally fixed vocabulary; never project an exception,
    # configured route, tunnel alias, endpoint, credential, or filesystem path.
    [pscustomobject][ordered]@{ command = $Command; state = $State; detail = $Detail } |
        ConvertTo-Json -Compress
}

function New-LifecycleDiagnosticLayer {
    param([string]$Layer, [string]$State, [string]$Gate)
    $allowedLayers = @(
        'LIFECYCLE_ENGINE', 'CANONICAL_RELEASE', 'RECOVERY_AUTHORITY',
        'LOCAL_MCP_CONFIG', 'LOCAL_DAEMON', 'LOCAL_MCP_PROTOCOL',
        'WAKE_RUNTIME', 'OFFICIAL_RUNTIME', 'CODEX_CLI'
    )
    $allowedStates = @('READY', 'DEGRADED', 'FAILED', 'NOT_REQUIRED')
    if ($Layer -notin $allowedLayers -or $State -notin $allowedStates -or
        [string]::IsNullOrWhiteSpace($Gate) -or $Gate -notmatch '^[A-Z0-9_]{1,96}$') {
        throw 'lifecycle diagnostic layer is invalid'
    }
    [pscustomobject][ordered]@{ layer = $Layer; state = $State; gate = $Gate }
}

function Write-LifecycleDiagnosis {
    param(
        [string]$State,
        [string]$PrimaryLayer,
        [string]$NextAction,
        [Collections.Generic.List[object]]$Layers
    )
    if ($State -notin @('HEALTHY', 'DEGRADED', 'RECOVERY_AVAILABLE', 'ACTION_REQUIRED')) {
        throw 'lifecycle diagnosis state is invalid'
    }
    if ($PrimaryLayer -notin @(
        'NONE', 'LIFECYCLE_ENGINE', 'CANONICAL_RELEASE', 'RECOVERY_AUTHORITY',
        'LOCAL_MCP_CONFIG', 'LOCAL_DAEMON', 'LOCAL_MCP_PROTOCOL',
        'WAKE_RUNTIME', 'OFFICIAL_RUNTIME', 'CODEX_CLI'
    )) { throw 'lifecycle diagnosis primary layer is invalid' }
    if ($NextAction -notin @('NONE', 'RUN_RECOVER', 'RUN_INSTALL', 'OPERATOR_ATTENTION')) {
        throw 'lifecycle diagnosis next action is invalid'
    }
    [pscustomobject][ordered]@{
        command = $Command
        state = $State
        primaryLayer = $PrimaryLayer
        nextAction = $NextAction
        layers = @($Layers)
    } | ConvertTo-Json -Compress -Depth 5
}

function Get-LifecycleCanonicalFailureGate {
    param([string]$Message)
    switch ($Message) {
        'CATDESK_CANONICAL_WORKSPACE_RESOLVE' { 'CANONICAL_WORKSPACE_RESOLVE' }
        'CATDESK_CANONICAL_BINARY_MISSING' { 'CANONICAL_BINARY_MISSING' }
        'CATDESK_CANONICAL_FINGERPRINT_MISSING' { 'CANONICAL_FINGERPRINT_MISSING' }
        'CATDESK_CANONICAL_FINGERPRINT_INVALID' { 'CANONICAL_FINGERPRINT_INVALID' }
        'CATDESK_CANONICAL_HASH_MISMATCH' { 'CANONICAL_HASH_MISMATCH' }
        'CATDESK_CANONICAL_IDENTITY_INTERNAL' { 'CANONICAL_IDENTITY_INTERNAL' }
        default { 'CANONICAL_IDENTITY' }
    }
}

function Get-LifecycleLocalMcpReadinessResult {
    param($LocalMcp, $Canonical, [switch]$RequireBearer)
    $observed = Invoke-LifecycleSeam -Name 'LocalMcpReadiness' -Arguments @($LocalMcp, $Canonical, [bool]$RequireBearer) -Default {
        param($endpoint, $identity, $requireAuth)
        Get-LocalMcpReadiness -LocalMcp $endpoint -Canonical $identity -RequireBearer:$requireAuth
    }
    if ($observed -is [bool]) {
        return [pscustomobject]@{
            Ready = [bool]$observed
            Gate = if ($observed) { 'READY' } else { 'LOCAL_MCP_RESPONSE_UNAVAILABLE' }
        }
    }
    if ($null -eq $observed -or $null -eq $observed.PSObject.Properties['Ready'] -or
        $null -eq $observed.PSObject.Properties['Gate']) {
        throw 'local MCP readiness result is invalid'
    }
    $gate = [string]$observed.Gate
    if ($gate -notin @(
        'READY', 'LOCAL_MCP_LISTENER_MISSING', 'LOCAL_MCP_LISTENER_IDENTITY_MISMATCH',
        'LOCAL_MCP_LAUNCHED_PROCESS_MISMATCH', 'LOCAL_MCP_RESPONSE_TIMEOUT',
        'LOCAL_MCP_RESPONSE_UNAVAILABLE', 'LOCAL_MCP_RESPONSE_INVALID',
        'LOCAL_MCP_PROTOCOL_UNREADY', 'LOCAL_MCP_AUTH_TOKEN_INVALID', 'LOCAL_MCP_AUTH_SCOPE_INVALID'
    )) { throw 'local MCP readiness gate is invalid' }
    return [pscustomobject]@{ Ready = [bool]$observed.Ready; Gate = $gate }
}

function Get-LifecycleOfficialRuntimeVerificationResult {
    if ($script:LifecycleSeams.ContainsKey('RuntimeStatus')) {
        $observed = & $script:LifecycleSeams['RuntimeStatus'] $Workspace $ConfigPath
        if ($observed -is [bool]) {
            return [pscustomobject]@{
                Verified = [bool]$observed
                Gate = if ($observed) { 'READY' } else { 'RUNTIME_STATUS_NOT_READY' }
            }
        }
        if ($null -eq $observed -or $null -eq $observed.PSObject.Properties['Verified'] -or
            $null -eq $observed.PSObject.Properties['Gate'] -or $observed.Verified -isnot [bool]) {
            throw 'runtime verification result is invalid'
        }
        $gate = [string]$observed.Gate
        if ($gate -notin @(
            'READY', 'RUNTIME_CLIENT_UNAVAILABLE', 'RUNTIME_STATUS_TIMEOUT',
            'RUNTIME_STATUS_OVERSIZED', 'RUNTIME_STATUS_COMMAND_FAILED',
            'RUNTIME_STATUS_INVALID', 'RUNTIME_STATUS_UNAVAILABLE',
            'RUNTIME_STATUS_NOT_READY', 'RUNTIME_STATUS_TRANSIENT',
            'RUNTIME_HEALTH_REFERENCE_INVALID', 'RUNTIME_HEALTHZ_UNAVAILABLE',
            'RUNTIME_HEALTHZ_FAILED', 'RUNTIME_READYZ_UNAVAILABLE',
            'RUNTIME_READYZ_FAILED', 'RUNTIME_MCP_AUTH_REQUIRED',
            'RUNTIME_MCP_PROBE_TIMED_OUT', 'RUNTIME_MCP_PROBE_UNVERIFIED', 'LOCAL_MCP_PENDING'
        )) { throw 'runtime verification gate is invalid' }
        return [pscustomobject]@{ Verified = [bool]$observed.Verified; Gate = $gate }
    }
    $alias = Get-ConfiguredRuntimeAlias -Path $ConfigPath
    $client = Find-TunnelClient -ExplicitPath ''
    if (-not $client) {
        return [pscustomobject]@{ Verified = $false; Gate = 'RUNTIME_CLIENT_UNAVAILABLE' }
    }
    return Get-OfficialRuntimeVerification -Root $Workspace -TimeoutSeconds 5 -Alias $alias -ClientPath $client
}

function Get-LifecycleCodexCliVerificationResult {
    if ($script:LifecycleSeams.ContainsKey('CodexStatus')) {
        $observed = & $script:LifecycleSeams['CodexStatus']
        if ($observed -is [bool]) {
            return [pscustomobject]@{
                Ready = [bool]$observed
                Gate = if ($observed) { 'READY' } else { 'CODEX_CLI_UNAVAILABLE' }
            }
        }
        if ($null -eq $observed -or $null -eq $observed.PSObject.Properties['Ready'] -or
            $null -eq $observed.PSObject.Properties['Gate']) {
            throw 'Codex CLI verification result is invalid'
        }
        $gate = [string]$observed.Gate
        if ($gate -notin @(
            'READY', 'CODEX_CLI_UNAVAILABLE', 'CODEX_CLI_NOT_RUNNABLE',
            'CODEX_AUTH_UNAVAILABLE', 'CODEX_CLI_CHECK_UNAVAILABLE'
        )) { throw 'Codex CLI verification gate is invalid' }
        return [pscustomobject]@{ Ready = [bool]$observed.Ready; Gate = $gate }
    }
    try {
        Test-CodexOnDemandPrerequisites
        return [pscustomobject]@{ Ready = $true; Gate = 'READY' }
    } catch {
        $gate = switch ([string]$_.Exception.Message) {
            'Codex CLI is unavailable' { 'CODEX_CLI_UNAVAILABLE' }
            'Codex CLI is not runnable' { 'CODEX_CLI_NOT_RUNNABLE' }
            'Codex current-user authentication is unavailable' { 'CODEX_AUTH_UNAVAILABLE' }
            default { 'CODEX_CLI_CHECK_UNAVAILABLE' }
        }
        return [pscustomobject]@{ Ready = $false; Gate = $gate }
    }
}

function Add-LifecycleCodexCliDiagnosticLayer {
    param([Collections.Generic.List[object]]$Layers)
    # Current-user CLI availability is independent of the release pair; it
    # does not grant project writer ownership or recovery authority.
    try {
        $codex = Get-LifecycleCodexCliVerificationResult
        $state = if ($codex.Ready) { 'READY' } else { 'FAILED' }
        [void]$Layers.Add((New-LifecycleDiagnosticLayer -Layer 'CODEX_CLI' -State $state -Gate ([string]$codex.Gate)))
    } catch {
        [void]$Layers.Add((New-LifecycleDiagnosticLayer -Layer 'CODEX_CLI' -State 'FAILED' -Gate 'CODEX_CLI_CHECK_UNAVAILABLE'))
    }
}

function Get-LifecycleCanonicalIdentity {
    Invoke-LifecycleSeam -Name 'CanonicalIdentity' -Arguments @($Workspace, $ExpectedBuildSha256, $BuildFingerprintPath) -Default {
        param($root, $expected, $manifest)
        try {
            $resolvedRoot = (Resolve-Path -LiteralPath $root -ErrorAction Stop).Path
        } catch {
            throw 'CATDESK_CANONICAL_WORKSPACE_RESOLVE'
        }
        try {
            Get-CanonicalCatDeskIdentity -Root $resolvedRoot -ExpectedHash $expected -FingerprintPath $manifest
        } catch {
            # Map only fixed internal lifecycle failures to fixed non-secret
            # categories. Never project the original exception text.
            switch ([string]$_.Exception.Message) {
                'canonical CatDesk executable is unavailable' { throw 'CATDESK_CANONICAL_BINARY_MISSING' }
                'verified release fingerprint is unavailable' { throw 'CATDESK_CANONICAL_FINGERPRINT_MISSING' }
                'verified release fingerprint is malformed' { throw 'CATDESK_CANONICAL_FINGERPRINT_INVALID' }
                'canonical CatDesk build fingerprint did not match' { throw 'CATDESK_CANONICAL_HASH_MISMATCH' }
                default { throw 'CATDESK_CANONICAL_IDENTITY_INTERNAL' }
            }
        }
    }
}

function Get-LifecycleLocalMcp {
    Invoke-LifecycleSeam -Name 'LocalMcp' -Arguments @($ConfigPath) -Default {
        param($path)
        Get-ConfiguredLocalMcp -Path $path
    }
}

function Get-LifecycleListener {
    param($LocalMcp, $Canonical)
    Invoke-LifecycleSeam -Name 'Listener' -Arguments @($LocalMcp, $Canonical) -Default {
        param($endpoint, $identity)
        Get-LoopbackCatDeskListener -Port $endpoint.Port -Canonical $identity
    }
}

function Test-LifecycleLocalMcpReadiness {
    param($LocalMcp, $Canonical)
    return [bool](Get-LifecycleLocalMcpReadinessResult -LocalMcp $LocalMcp -Canonical $Canonical).Ready
}

function Get-LifecycleSha256Hex {
    param([string]$Value)
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        return (($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($Value)) | ForEach-Object { $_.ToString('x2') }) -join '')
    } finally {
        $sha.Dispose()
    }
}

function Get-AutostartSupervisorWorkspaceId {
    param([string]$Root)
    # Only the current trusted facade's companion supplies executable identity
    # logic. A different installed workspace is registration data, not code.
    $supervisor = Join-Path $PSScriptRoot 'scripts\catdesk-autostart-supervisor.ps1'
    $file = Get-Item -LiteralPath $supervisor -Force -ErrorAction Stop
    if ($file -isnot [IO.FileInfo] -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) { throw 'autostart supervisor is unavailable' }
    # Read only the existing owner's identity function, avoiding its script
    # parameter block and any top-level monitor action in this facade's scope.
    $tokens = $null; $errors = $null
    $ast = [Management.Automation.Language.Parser]::ParseFile($file.FullName, [ref]$tokens, [ref]$errors)
    $definitions = @($ast.FindAll({ param($node) $node -is [Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -ceq 'Get-SupervisorWorkspaceId' }, $true))
    if ($errors.Count -ne 0 -or $definitions.Count -ne 1) { throw 'autostart supervisor identity is unavailable' }
    $reader = [scriptblock]::Create($definitions[0].Extent.Text + "`nGet-SupervisorWorkspaceId -Root `$args[0]")
    $identity = & $reader $Root
    if ($identity -isnot [string] -or $identity -cnotmatch '^[0-9a-f]{16}$') { throw 'autostart supervisor identity is unavailable' }
    return $identity
}

function Get-AutostartDefinition {
    param([bool]$LocalOnly = [bool]$BackendOnly)
    $root = (Resolve-Path -LiteralPath $Workspace -ErrorAction Stop).Path
    $directory = Get-Item -LiteralPath $root -Force -ErrorAction Stop
    if ($directory -isnot [IO.DirectoryInfo]) { throw 'autostart workspace is not a directory' }
    # Preserve existing task/Run names and arguments. Only the singleton's
    # directory identity is independent of caller casing.
    $workspaceId = (Get-LifecycleSha256Hex $root).Substring(0, 16)
    # Persist/read the installation's lifecycle, even when this newer facade
    # is invoked from a separate development checkout. Never evaluate that
    # installation's scripts merely to recognize its existing registration.
    $supervisor = Join-Path $root 'scripts\catdesk-autostart-supervisor.ps1'
    foreach ($companion in @((Join-Path $root 'catdesk.ps1'), $supervisor)) {
        $file = Get-Item -LiteralPath $companion -Force -ErrorAction Stop
        if ($file -isnot [IO.FileInfo] -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
            throw 'autostart installation lifecycle is unavailable'
        }
    }
    $supervisorWorkspaceId = Get-AutostartSupervisorWorkspaceId -Root $root
    $powershellHost = Get-AutostartPowerShellHost
    $arguments = '-NoProfile -NonInteractive -WindowStyle Hidden -ExecutionPolicy Bypass -File "{0}" -Workspace "{1}"' -f $supervisor, $root
    $monitorArguments = '-NoProfile -NonInteractive -WindowStyle Hidden -ExecutionPolicy Bypass -File "{0}" -Workspace "{1}" -InitialDelaySeconds 0' -f $supervisor, $root
    if ($LocalOnly) { $arguments += ' -BackendOnly'; $monitorArguments += ' -BackendOnly' }
    $runKeyName = "CatDesk.Autostart.$workspaceId"
    [pscustomobject]@{
        TaskPath = '\'
        TaskName = $runKeyName
        WorkspaceId = $workspaceId
        SupervisorWorkspaceId = $supervisorWorkspaceId
        Execute = $powershellHost
        Arguments = $arguments
        MonitorArguments = $monitorArguments
        BackendOnly = $LocalOnly
        UserId = (Get-AutostartCurrentUser)
        RunKeyPath = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
        RunKeyName = $runKeyName
        RunKeyValue = ('"{0}" {1}' -f $powershellHost, $arguments)
    }
}

function Get-AutostartRegistration {
    $definition = Get-AutostartDefinition
    $alternate = Get-AutostartDefinition -LocalOnly:(-not $BackendOnly)
    $task = Get-AutostartTask -Definition $definition
    $runValue = Get-OwnedAutostartRunKeyValue -Definition $definition
    $taskOwned = Test-OwnedAutostartTask -Task $task -Definition $definition
    $runOwned = Test-OwnedAutostartRunKey -Value $runValue -Definition $definition
    $alternateTaskOwned = Test-OwnedAutostartTask -Task $task -Definition $alternate
    $alternateRunOwned = Test-OwnedAutostartRunKey -Value $runValue -Definition $alternate
    $conflict = ''
    if (($taskOwned -or $runOwned) -and ($alternateTaskOwned -or $alternateRunOwned)) {
        $conflict = 'AUTOSTART_SCOPE_CONFLICT'
    } elseif ($alternateTaskOwned -or $alternateRunOwned) {
        $definition = $alternate
        $taskOwned = $alternateTaskOwned
        $runOwned = $alternateRunOwned
    }
    if (($null -ne $task -and -not $taskOwned) -or
        (-not [string]::IsNullOrWhiteSpace([string]$runValue) -and -not $runOwned)) {
        if (-not $conflict) { $conflict = 'AUTOSTART_CONFLICT' }
    }
    [pscustomobject]@{ Definition = $definition; Task = $task; TaskOwned = $taskOwned; RunOwned = $runOwned; Conflict = $conflict }
}

function Get-AutostartPowerShellHost {
    Invoke-LifecycleSeam -Name 'AutostartPowerShellHost' -Arguments @() -Default {
        # A persisted task/Run entry needs a stable, absolute executable
        # identity. Falling back to the unresolved command name causes a valid
        # entry created by Windows PowerShell to look foreign when the facade
        # is later invoked from a different shell host.
        $command = Get-Command -Name 'powershell.exe' -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($null -ne $command -and $command.Path -and (Test-Path -LiteralPath $command.Path -PathType Leaf)) {
            return (Resolve-Path -LiteralPath $command.Path -ErrorAction Stop).Path
        }
        $currentHost = Join-Path $PSHOME 'powershell.exe'
        if (Test-Path -LiteralPath $currentHost -PathType Leaf) {
            return (Resolve-Path -LiteralPath $currentHost -ErrorAction Stop).Path
        }
        throw 'autostart PowerShell host is unavailable'
    }
}

function Get-AutostartCurrentUser {
    Invoke-LifecycleSeam -Name 'CurrentUser' -Arguments @() -Default {
        [Security.Principal.WindowsIdentity]::GetCurrent().Name
    }
}

function Invoke-WakePolicyMcp {
    param([string]$Tool, [hashtable]$Arguments)
    $canonical = Get-LifecycleCanonicalIdentity
    $local = Get-LifecycleLocalMcp
    $listener = Get-LifecycleListener -LocalMcp $local -Canonical $canonical
    if ($null -eq $listener -or -not $listener.MatchesCanonical) {
        throw 'verified local CatDesk MCP is unavailable'
    }
    $request = @{ jsonrpc = '2.0'; id = 'catdesk-wake-policy'; method = 'tools/call'; params = @{ name = $Tool; arguments = $Arguments } } |
        ConvertTo-Json -Compress -Depth 5
    $response = Invoke-LifecycleSeam -Name 'WakeMcpCall' -Arguments @($local.Uri, $request) -Default {
        param($uri, $body)
        Invoke-SilentLoopbackHttp -Uri $uri -Method Post -ContentType 'application/json' -Body $body -TimeoutSeconds 5
    }
    if ($null -eq $response -or $response.StatusCode -lt 200 -or $response.StatusCode -ge 300) {
        throw 'local CatDesk MCP did not accept the wake policy request'
    }
    $content = [string]$response.Content
    if ($content.Length -eq 0 -or $content.Length -gt 32768) { throw 'local CatDesk MCP returned an invalid wake policy response' }
    $parsed = $content | ConvertFrom-Json -ErrorAction Stop
    if ($parsed.error -or $parsed.result.isError -or $null -eq $parsed.result.structuredContent) {
        throw 'local CatDesk MCP rejected the wake policy request'
    }
    return $parsed.result.structuredContent
}

function Write-WakePolicyStatus {
    param($Policy, [string]$State = 'WAKE_POLICY', [string]$Readiness = 'UNKNOWN')
    $mode = [string]$Policy.mode
    if ($mode -notin @('MANUAL_OFF', 'INDEFINITE', 'THROUGH_TASK', 'UNTIL_PROVIDER_EXHAUSTED')) {
        throw 'local CatDesk MCP returned an invalid wake policy'
    }
    $generation = [uint64]$Policy.generation
    $terminalTaskId = [string]$Policy.terminal_task_id
    if ($Readiness -notin @('READY', 'NOT_READY', 'UNKNOWN')) { throw 'local CatDesk MCP returned an invalid wake readiness state' }
    $stoppingCondition = switch ($mode) {
        'THROUGH_TASK' { "EXACT_TASK:$terminalTaskId" }
        'UNTIL_PROVIDER_EXHAUSTED' { 'PROVIDER_CHAIN_EXHAUSTED' }
        'MANUAL_OFF' { 'MANUAL' }
        default { 'NONE' }
    }
    [pscustomobject][ordered]@{
        command = $Command
        action = $AutostartAction
        state = $State
        mode = $mode
        generation = $generation
        readiness = $Readiness
        stoppingCondition = $stoppingCondition
        stoppedReason = [string]$Policy.stopped_reason
    } | ConvertTo-Json -Compress
}

function Invoke-WakePolicyLifecycle {
    if ($AutostartAction -notin @('status', 'off', 'on', 'through', 'until-exhausted')) {
        throw 'wake requires status, off, on, through <exact-task-id>, or until-exhausted'
    }
    if ($AutostartAction -eq 'through') {
        if ($WakeTerminalTaskId -notmatch '^[A-Za-z0-9_-]{1,128}$') { throw 'wake through requires one exact stable task ID' }
    } elseif ($WakeTerminalTaskId) {
        throw 'wake action does not accept a terminal task ID'
    }
    try {
        $current = Invoke-WakePolicyMcp -Tool 'autonomy_wake_policy_get' -Arguments @{}
        if ($AutostartAction -eq 'status') {
            Write-WakePolicyStatus -Policy $current.policy -Readiness ([string]$current.readiness)
            return
        }
        $mode = switch ($AutostartAction) {
            'off' { 'MANUAL_OFF' }
            'on' { 'INDEFINITE' }
            'through' { 'THROUGH_TASK' }
            'until-exhausted' { 'UNTIL_PROVIDER_EXHAUSTED' }
        }
        $arguments = @{ expectedGeneration = [uint64]$current.policy.generation; mode = $mode }
        if ($AutostartAction -eq 'through') { $arguments.terminalTaskId = $WakeTerminalTaskId }
        $updated = Invoke-WakePolicyMcp -Tool 'autonomy_wake_policy_set' -Arguments $arguments
        Write-WakePolicyStatus -Policy $updated.policy -State 'WAKE_POLICY_UPDATED'
    } catch {
        # Do not reveal local endpoints, configuration, or internal errors.
        Write-LifecycleStatus 'WAKE_POLICY_UNAVAILABLE'
    }
}

function Get-AutostartTask {
    param($Definition)
    Invoke-LifecycleSeam -Name 'ScheduledTaskGet' -Arguments @($Definition) -Default {
        param($expected)
        try { Get-ScheduledTask -TaskPath $expected.TaskPath -TaskName $expected.TaskName -ErrorAction Stop } catch { $null }
    }
}

function Test-AutostartPrincipalIdentity([string]$Observed, [string]$Expected) {
    if ([string]::IsNullOrWhiteSpace($Observed) -or [string]::IsNullOrWhiteSpace($Expected)) { return $false }
    if ($Observed -ieq $Expected) { return $true }
    try {
        $authority = [Security.Principal.SecurityIdentifier]
        $expectedSid = ([Security.Principal.NTAccount]::new($Expected)).Translate($authority)
        $observedSid = if ($Observed -cmatch '^S-1-') { [Security.Principal.SecurityIdentifier]::new($Observed) }
        else { ([Security.Principal.NTAccount]::new($Observed)).Translate($authority) }
        return $observedSid.Equals($expectedSid)
    } catch { return $false }
}

function Test-OwnedAutostartTask {
    param($Task, $Definition)
    if ($null -eq $Task) { return $false }
    $actions = @($Task.Actions)
    if ($actions.Count -ne 1 -or $actions[0].Execute -ne $Definition.Execute -or $actions[0].Arguments -ne $Definition.Arguments) { return $false }
    $principal = $Task.Principal
    if ($null -eq $principal -or [string]$principal.LogonType -cnotin @('Interactive', 'InteractiveToken') -or
        [string]$principal.RunLevel -cne 'Limited' -or -not (Test-AutostartPrincipalIdentity -Observed $principal.UserId -Expected $Definition.UserId)) { return $false }
    $triggers = @($Task.Triggers)
    if ($triggers.Count -ne 1 -or [string]$triggers[0].CimClass.CimClassName -notmatch 'Logon') { return $false }
    $settings = $Task.Settings
    if ($null -eq $settings -or $settings.StartWhenAvailable -ne $true -or
        $settings.DisallowStartIfOnBatteries -ne $false -or $settings.StopIfGoingOnBatteries -ne $false -or
        [string]$settings.MultipleInstances -cne 'IgnoreNew' -or
        -not (Test-UnlimitedAutostartExecutionTime -Limit $settings.ExecutionTimeLimit)) { return $false }
    return $true
}

function Test-UnlimitedAutostartExecutionTime {
    param($Limit)
    if ($Limit -is [TimeSpan]) { return $Limit -eq [TimeSpan]::Zero }
    if ([string]::IsNullOrWhiteSpace([string]$Limit)) { return $false }
    $duration = [TimeSpan]::Zero
    if ([TimeSpan]::TryParse([string]$Limit, [ref]$duration)) { return $duration -eq [TimeSpan]::Zero }
    try { return [Xml.XmlConvert]::ToTimeSpan([string]$Limit) -eq [TimeSpan]::Zero }
    catch { return $false }
}

function Get-OwnedAutostartRunKeyValue {
    param($Definition)
    Invoke-LifecycleSeam -Name 'AutostartRunKeyGet' -Arguments @($Definition) -Default {
        param($expected)
        try {
            $item = Get-ItemProperty -LiteralPath $expected.RunKeyPath -Name $expected.RunKeyName -ErrorAction Stop
            return [string]$item.($expected.RunKeyName)
        } catch {
            return $null
        }
    }
}

function Test-OwnedAutostartRunKey {
    param($Value, $Definition)
    return (-not [string]::IsNullOrWhiteSpace([string]$Value) -and [string]$Value -eq [string]$Definition.RunKeyValue)
}

function Register-OwnedAutostartRunKey {
    param($Definition)
    Invoke-LifecycleSeam -Name 'AutostartRunKeyRegister' -Arguments @($Definition) -Default {
        param($expected)
        if (-not (Test-Path -LiteralPath $expected.RunKeyPath)) {
            [void](New-Item -Path $expected.RunKeyPath -Force)
        }
        Set-ItemProperty -LiteralPath $expected.RunKeyPath -Name $expected.RunKeyName -Value $expected.RunKeyValue -Type String -ErrorAction Stop
    }
}

function Unregister-OwnedAutostartRunKey {
    param($Definition)
    Invoke-LifecycleSeam -Name 'AutostartRunKeyUnregister' -Arguments @($Definition) -Default {
        param($expected)
        Remove-ItemProperty -LiteralPath $expected.RunKeyPath -Name $expected.RunKeyName -ErrorAction Stop
    }
}

function Test-AutostartSupervisorRunning {
    param($Definition)
    Invoke-LifecycleSeam -Name 'AutostartSupervisorRunning' -Arguments @($Definition) -Default {
        param($expected)
        $handle = $null
        try {
            $ids = @($expected.WorkspaceId)
            if ($expected.PSObject.Properties['SupervisorWorkspaceId']) { $ids += $expected.SupervisorWorkspaceId }
            foreach ($id in ($ids | Select-Object -Unique)) {
                if ([Threading.Mutex]::TryOpenExisting("Local\CatDesk.Autostart.$id", [ref]$handle)) {
                    $handle.Dispose()
                    return $true
                }
            }
        } catch {}
        if ($null -ne $handle) { try { $handle.Dispose() } catch {} }
        return $false
    }
}

function New-AutostartSupervisorProcessStartInfo {
    param($Definition)
    $info = [Diagnostics.ProcessStartInfo]::new()
    $info.FileName = $Definition.Execute
    $info.Arguments = $Definition.MonitorArguments
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.WindowStyle = [Diagnostics.ProcessWindowStyle]::Hidden
    # The persisted owner is Windows PowerShell. Inheriting PowerShell 7's
    # module path can select Core-only built-ins and make ordinary commands
    # unavailable. Let the child initialize its host-appropriate module path;
    # do not change the parent environment or the registered command identity.
    $info.EnvironmentVariables.Remove('PSModulePath')
    return $info
}

function Get-AutostartCallerContext {
    Invoke-LifecycleSeam -Name 'AutostartCallerContext' -Arguments @() -Default {
        # Read only this process's effective privilege and reported Job limits.
        # No breakaway, token changes, Job changes or process creation occurs.
        try {
            $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
            try {
                $principal = [Security.Principal.WindowsPrincipal]::new($identity)
                $elevated = $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
            } finally { $identity.Dispose() }
            if (-not ('CatDesk.AutostartCallerJobV1' -as [type])) {
                Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
namespace CatDesk {
    public static class AutostartCallerJobV1 {
        [StructLayout(LayoutKind.Sequential)] struct BasicLimits {
            public long ProcessTime, JobTime;
            public uint Flags;
            public UIntPtr MinWorkingSet, MaxWorkingSet;
            public uint ActiveProcesses;
            public UIntPtr Affinity;
            public uint Priority, Scheduling;
        }
        [StructLayout(LayoutKind.Sequential)] struct IoCounters {
            public ulong ReadOps, WriteOps, OtherOps, ReadBytes, WriteBytes, OtherBytes;
        }
        [StructLayout(LayoutKind.Sequential)] struct ExtendedLimits {
            public BasicLimits Basic;
            public IoCounters Io;
            public UIntPtr ProcessMemory, JobMemory, PeakProcessMemory, PeakJobMemory;
        }
        [DllImport("kernel32.dll")] static extern IntPtr GetCurrentProcess();
        [DllImport("kernel32.dll", SetLastError=true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        static extern bool IsProcessInJob(IntPtr process, IntPtr job, out bool inJob);
        [DllImport("kernel32.dll", SetLastError=true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        static extern bool QueryInformationJobObject(IntPtr job, int infoClass,
            out ExtendedLimits limits, uint size, out uint returned);
        public static bool Read(out bool inJob, out uint flags) {
            flags=0;
            if (!IsProcessInJob(GetCurrentProcess(), IntPtr.Zero, out inJob)) return false;
            if (!inJob) return true;
            ExtendedLimits limits; uint returned;
            uint size=(uint)Marshal.SizeOf(typeof(ExtendedLimits));
            if (!QueryInformationJobObject(IntPtr.Zero, 9, out limits, size, out returned)
                || returned != size) return false;
            flags=limits.Basic.Flags;
            return true;
        }
    }
}
"@ -ErrorAction Stop
            }
            $inJob = $false; $flags = [uint32]0
            if (-not [CatDesk.AutostartCallerJobV1]::Read([ref]$inJob, [ref]$flags)) {
                throw 'autostart caller context query failed'
            }
            [pscustomobject]@{ Verified=$true; Elevated=[bool]$elevated; InWindowsJob=$inJob; KillOnJobClose=([bool]($flags -band 0x2000)) }
        } catch {
            [pscustomobject]@{ Verified=$false; Elevated=$false; InWindowsJob=$false; KillOnJobClose=$false }
        }
    }
}

function Assert-AutostartDirectOwnerContext {
    try { $context = Get-AutostartCallerContext } catch { throw 'AUTOSTART_OWNER_CONTEXT_UNVERIFIED' }
    foreach ($field in @('Verified','Elevated','InWindowsJob','KillOnJobClose')) {
        if ($null -eq $context -or $null -eq $context.PSObject.Properties[$field] -or $context.$field -isnot [bool]) {
            throw 'AUTOSTART_OWNER_CONTEXT_UNVERIFIED'
        }
    }
    if (-not $context.Verified -or ($context.KillOnJobClose -and -not $context.InWindowsJob)) {
        throw 'AUTOSTART_OWNER_CONTEXT_UNVERIFIED'
    }
    if ($context.Elevated) { throw 'AUTOSTART_STANDARD_USER_REQUIRED' }
    if ($context.KillOnJobClose) { throw 'AUTOSTART_INDEPENDENT_OWNER_REQUIRED' }
}

function Start-AutostartSupervisor {
    param($Definition)
    # Recheck at the actual spawn boundary, including a disappearing owner.
    Assert-AutostartDirectOwnerContext
    Invoke-LifecycleSeam -Name 'AutostartSupervisorStart' -Arguments @($Definition) -Default {
        param($expected)
        $process = [Diagnostics.Process]::Start((New-AutostartSupervisorProcessStartInfo -Definition $expected))
        if ($null -eq $process) { throw 'autostart supervisor did not start' }
        $process.Dispose()
    }
}

function Ensure-AutostartSupervisorRunning {
    param($Definition)
    if (Test-AutostartSupervisorRunning -Definition $Definition) { return }
    Start-AutostartSupervisor -Definition $Definition
    $deadline = [DateTime]::UtcNow.AddSeconds(10)
    while ([DateTime]::UtcNow -lt $deadline) {
        if (Test-AutostartSupervisorRunning -Definition $Definition) { return }
        Start-Sleep -Milliseconds 250
    }
    throw 'autostart supervisor did not become ready'
}

function Register-OwnedAutostartTask {
    param($Definition)
    Invoke-LifecycleSeam -Name 'ScheduledTaskRegister' -Arguments @($Definition) -Default {
        param($expected)
        $action = New-ScheduledTaskAction -Execute $expected.Execute -Argument $expected.Arguments
        $trigger = New-ScheduledTaskTrigger -AtLogOn
        $principal = New-ScheduledTaskPrincipal -UserId $expected.UserId -LogonType Interactive -RunLevel Limited
        $settings = New-ScheduledTaskSettingsSet -StartWhenAvailable -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero) -MultipleInstances IgnoreNew -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 5) -Hidden
        Register-ScheduledTask -TaskPath $expected.TaskPath -TaskName $expected.TaskName -Action $action -Trigger $trigger -Principal $principal -Settings $settings | Out-Null
    }
}

function Unregister-OwnedAutostartTask {
    param($Definition)
    Invoke-LifecycleSeam -Name 'ScheduledTaskUnregister' -Arguments @($Definition) -Default {
        param($expected)
        Unregister-ScheduledTask -TaskPath $expected.TaskPath -TaskName $expected.TaskName -Confirm:$false -ErrorAction Stop
    }
}

function Invoke-AutostartLifecycle {
    if ($AutostartAction -notin @('enable', 'status', 'disable')) { throw 'autostart requires enable, status, or disable' }
    try {
        $registration = Get-AutostartRegistration
        if ($registration.Conflict) { Write-LifecycleStatus $registration.Conflict; return }
        $definition = $registration.Definition
        $taskOwned = $registration.TaskOwned
        $runOwned = $registration.RunOwned
        # Status observes either exact existing scope. Enabling must never
        # convert it implicitly; explicit backend-only removal cannot remove a
        # broader full-stack registration. Default disable removes its exact
        # existing known definition, as before.
        if (($taskOwned -or $runOwned) -and $definition.BackendOnly -ne [bool]$BackendOnly -and
            ($AutostartAction -ceq 'enable' -or ($AutostartAction -ceq 'disable' -and $BackendOnly))) {
            Write-LifecycleStatus 'AUTOSTART_SCOPE_CONFLICT'; return
        }
        $scopeDetail = if ($definition.BackendOnly) { 'scope=BACKEND_ONLY' } else { 'scope=FULL_STACK' }
        switch ($AutostartAction) {
            'status' {
                if ($taskOwned -or $runOwned) {
                    if (Test-AutostartSupervisorRunning -Definition $definition) { Write-LifecycleStatus 'AUTOSTART_ENABLED' $scopeDetail }
                    else { Write-LifecycleStatus 'AUTOSTART_REGISTERED_MONITOR_STOPPED' $scopeDetail }
                    return
                }
                if (Test-AutostartSupervisorRunning -Definition $definition) {
                    Write-LifecycleStatus 'AUTOSTART_UNREGISTERED_MONITOR_ACTIVE'; return
                }
                Write-LifecycleStatus 'AUTOSTART_DISABLED'; return
            }
            'enable' {
                # An existing owner's readback needs no launcher authority. A
                # new direct child inherits this process's token and Job, so
                # refuse unsafe/unknown callers before any persistence writes.
                if (-not (Test-AutostartSupervisorRunning -Definition $definition)) {
                    Assert-AutostartDirectOwnerContext
                }
                if (-not $taskOwned -and -not $runOwned) {
                    # Disable only removes persistence. A surviving monitor
                    # has no independently established scope and must exit
                    # before a new registration can label or reuse its guard.
                    if (Test-AutostartSupervisorRunning -Definition $definition) {
                        Write-LifecycleStatus 'AUTOSTART_UNREGISTERED_MONITOR_ACTIVE'; return
                    }
                    $taskRegistered = $false
                    try {
                        Register-OwnedAutostartTask -Definition $definition
                        $registered = Get-AutostartTask -Definition $definition
                        $taskRegistered = Test-OwnedAutostartTask -Task $registered -Definition $definition
                    } catch {
                        $taskRegistered = $false
                    }
                    if (-not $taskRegistered) {
                        # Standard-user Task Scheduler policy differs across Windows
                        # estates.  A fixed current-user Run value is the bounded,
                        # non-elevated persistence fallback; exact ownership is
                        # still required and a same-name mismatch is never replaced.
                        Register-OwnedAutostartRunKey -Definition $definition
                        $runValue = Get-OwnedAutostartRunKeyValue -Definition $definition
                        if (-not (Test-OwnedAutostartRunKey -Value $runValue -Definition $definition)) {
                            throw 'autostart persistence did not match the owned definition'
                        }
                    }
                }
                # Registration-at-logon alone does not protect the current session.
                # Arm the singleton supervisor now and prove its named guard exists
                # before reporting ENABLED, so a subsequent daemon-loss drill cannot
                # strand control between registration and the next logon.
                Ensure-AutostartSupervisorRunning -Definition $definition
                Write-LifecycleStatus 'AUTOSTART_ENABLED' $scopeDetail; return
            }
            'disable' {
                if ($taskOwned) { Unregister-OwnedAutostartTask -Definition $definition }
                if ($runOwned) { Unregister-OwnedAutostartRunKey -Definition $definition }
                # Removing persistence does not stop the live owner or prove
                # quiescence. Reuse the same warning as enable's refusal.
                if (Test-AutostartSupervisorRunning -Definition $definition) {
                    Write-LifecycleStatus 'AUTOSTART_UNREGISTERED_MONITOR_ACTIVE'; return
                }
                Write-LifecycleStatus 'AUTOSTART_DISABLED'; return
            }
        }
    } catch {
        $code = $_.Exception.Message
        Invoke-LifecycleSeam -Name 'AutostartFailure' -Arguments @($code) -Default { param($ignored) }
        if (@('AUTOSTART_STANDARD_USER_REQUIRED','AUTOSTART_INDEPENDENT_OWNER_REQUIRED','AUTOSTART_OWNER_CONTEXT_UNVERIFIED') -ccontains $code) {
            Write-LifecycleStatus $code
        } else {
            Write-LifecycleStatus 'AUTOSTART_UNAVAILABLE'
        }
    }
}

function Invoke-CanonicalRecovery {
    param([string]$RequestedCommand)
    # Recovery is the one public lifecycle operation allowed to repair a broken
    # canonical release pair. Do not require canonical identity here: the
    # recovery engine first reconciles an interrupted reviewed promotion or a
    # persistent last-known-good pair, then revalidates identity before launch.
    $raw = @(Invoke-LifecycleSeam -Name 'Recovery' -Arguments @($enginePath, $Workspace, $ConfigPath, $ExpectedBuildSha256, $BuildFingerprintPath, $ReadyTimeoutSeconds, $RequestedCommand, [bool]$BackendOnly, $RollbackFromSha256, [bool]$RollbackFailedPromotion) -Default {
        param($engine, $root, $config, $expected, $manifest, $timeout, $requested, $backend, $rollbackFrom, $rollbackFailed)
        # Both public start and recover use the same proven, release-only engine.
        $confirmRetainedSelection = $requested -ceq 'recover' -and $backend -and $expected
        & $engine -Mode recover -Workspace $root -ConfigPath $config -ExpectedBuildSha256 $expected -BuildFingerprintPath $manifest -ReadyTimeoutSeconds $timeout -BackendOnly:$backend -ConfirmRetainedSelection:$confirmRetainedSelection -RollbackFromSha256 $rollbackFrom -RollbackFailedPromotion:$rollbackFailed -Execute
    })
    $result = Get-LifecycleRecoveryResult -Raw $raw
    if ($BackendOnly -and $null -ne $result -and $result.State -eq 'LOCAL_BACKEND_READY') {
        $detail = if (($RollbackFromSha256 -or $RollbackFailedPromotion) -and $result.RecoverySource -ceq 'LAST_KNOWN_GOOD') {
            'scope=LOCAL_BACKEND_ONLY; retained predecessor verified and selected'
        } else {
            'scope=LOCAL_BACKEND_ONLY; Wake, GUI and official runtime not examined or started'
        }
        Write-LifecycleStatus 'LOCAL_BACKEND_READY' $detail
        return
    }
    if ($null -ne $result -and $result.State -ceq 'RELEASE_LIFECYCLE_BUSY') {
        Write-LifecycleStatus 'RELEASE_LIFECYCLE_BUSY' 'gate=RELEASE_LIFECYCLE_BUSY'
        return
    }
    if ($null -ne $result -and $result.State -eq 'LKG_AUTHORITY_MISSING') {
        Write-LifecycleStatus 'LKG_AUTHORITY_MISSING'
        return
    }
    if ($null -ne $result -and $result.State -eq 'LKG_AUTHORITY_AMBIGUOUS_OR_DAMAGED') {
        Write-LifecycleStatus 'LKG_AUTHORITY_AMBIGUOUS_OR_DAMAGED'
        return
    }
    if ($null -ne $result -and $result.State -eq 'RECOVERY_RELEASE_AUTHORITY_REQUIRED') {
        Write-LifecycleStatus 'RECOVERY_AUTHORITY_REQUIRED'
        return
    }
    if ($RollbackFromSha256 -and $null -ne $result -and $result.State -ceq 'ROLLBACK_CURRENT_BACKEND_READY') {
        Write-LifecycleStatus 'ROLLBACK_CURRENT_BACKEND_READY' 'same selected release passed authenticated MCP'
        return
    }
    if ($null -ne $result -and $result.State -eq 'CONNECTED_VERIFIED') {
        $state = if ($result.RecoverySource -eq 'INTERRUPTED_PROMOTION') {
            'INTERRUPTED_TRANSACTION_COMPLETED'
        } elseif ($result.RecoverySource -eq 'LAST_KNOWN_GOOD') {
            'RESTORED_KNOWN_GOOD'
        } else {
            'CONNECTED_VERIFIED'
        }
        Write-LifecycleStatus $state 'canonical local daemon and external runtime verified'
        return
    }
    if ($null -ne $result -and $result.State -eq 'CORE_CONNECTED_WAKE_PENDING') {
        Write-LifecycleStatus 'CORE_CONNECTED_WAKE_PENDING' 'gate=WAKE_RUNTIME_NOT_READY'
        return
    }
    if ($null -ne $result -and $result.State -eq 'TRANSPORT_VERIFICATION_FAILED') {
        Write-LifecycleStatus 'TRANSPORT_VERIFICATION_FAILED' "gate=$($result.Gate)"
        return
    }
    Write-LifecycleStatus 'TRANSPORT_VERIFICATION_FAILED'
}

function Get-LifecycleRecoveryResult {
    param([object[]]$Raw)
    $text = [string]::Join("`n", [string[]]$Raw)
    if ($text.Length -gt 4096) { return $null }
    try {
        $parsed = $text | ConvertFrom-Json -ErrorAction Stop
        if ($parsed -is [array] -or $null -eq $parsed) { return $null }
        if ($parsed.State -isnot [string]) { return $null }
        $state = [string]$parsed.State
        if ($parsed.PSObject.Properties['RecoverySource'] -and $parsed.RecoverySource -isnot [string]) { return $null }
        $source = if ($parsed.PSObject.Properties['RecoverySource']) { [string]$parsed.RecoverySource } else { '' }
        if ($state -cnotin @('LOCAL_BACKEND_READY', 'CONNECTED_VERIFIED', 'CORE_CONNECTED_WAKE_PENDING', 'RECOVERY_READY', 'LKG_AUTHORITY_MISSING', 'LKG_AUTHORITY_AMBIGUOUS_OR_DAMAGED', 'RECOVERY_RELEASE_AUTHORITY_REQUIRED', 'RELEASE_LIFECYCLE_BUSY', 'TRANSPORT_VERIFICATION_FAILED', 'ROLLBACK_CURRENT_BACKEND_READY')) {
            return $null
        }
        if ($parsed.PSObject.Properties['Gate'] -and $parsed.Gate -isnot [string]) { return $null }
        $gate = if ($parsed.PSObject.Properties['Gate']) { [string]$parsed.Gate } else { '' }
        $allowedGates = @(
            'RUNTIME_CLIENT_UNAVAILABLE', 'RUNTIME_STATUS_TIMEOUT',
            'RUNTIME_STATUS_OVERSIZED', 'RUNTIME_STATUS_COMMAND_FAILED',
            'RUNTIME_STATUS_INVALID', 'RUNTIME_STATUS_UNAVAILABLE',
            'RUNTIME_STATUS_NOT_READY', 'RUNTIME_STATUS_TRANSIENT',
            'RUNTIME_HEALTH_REFERENCE_INVALID', 'RUNTIME_HEALTHZ_UNAVAILABLE',
            'RUNTIME_HEALTHZ_FAILED', 'RUNTIME_READYZ_UNAVAILABLE',
            'RUNTIME_READYZ_FAILED', 'RUNTIME_MCP_AUTH_REQUIRED',
            'RUNTIME_MCP_PROBE_TIMED_OUT', 'RUNTIME_MCP_PROBE_UNVERIFIED', 'LOCAL_MCP_PENDING',
            'LOCAL_MCP_LISTENER_MISSING', 'LOCAL_MCP_LISTENER_IDENTITY_MISMATCH',
            'LOCAL_MCP_LAUNCHED_PROCESS_MISMATCH', 'LOCAL_MCP_RESPONSE_TIMEOUT',
            'LOCAL_MCP_LAUNCHED_PROCESS_EXITED',
            'LOCAL_MCP_RESPONSE_UNAVAILABLE', 'LOCAL_MCP_RESPONSE_INVALID',
            'LOCAL_MCP_PROTOCOL_UNREADY',
            'LOCAL_MCP_BACKEND_ONLY_UNSUPPORTED', 'LOCAL_MCP_AUTH_TOKEN_INVALID', 'LOCAL_MCP_AUTH_SCOPE_INVALID'
        )
        if ($state -eq 'LOCAL_BACKEND_READY' -and -not $BackendOnly) { return $null }
        if ($BackendOnly -and $state -in @('CONNECTED_VERIFIED', 'CORE_CONNECTED_WAKE_PENDING')) { return $null }
        if ($state -eq 'TRANSPORT_VERIFICATION_FAILED') {
            if ($gate -cnotin $allowedGates) { return $null }
            if ($gate -ceq 'LOCAL_MCP_LAUNCHED_PROCESS_EXITED' -and -not $BackendOnly) { return $null }
        } elseif ($state -eq 'CORE_CONNECTED_WAKE_PENDING') {
            if ($gate -cne 'WAKE_RUNTIME_NOT_READY' -or $source) { return $null }
        } elseif ($gate) {
            return $null
        }
        if ($state -ceq 'RELEASE_LIFECYCLE_BUSY' -and $source) { return $null }
        if ($source -and $source -notin @('LAST_KNOWN_GOOD', 'INTERRUPTED_PROMOTION')) { return $null }
        return [pscustomobject]@{ State = $state; RecoverySource = $source; Gate = $gate }
    } catch {
        return $null
    }
}

function Get-LifecycleRecoveryAssessment {
    $raw = @(Invoke-LifecycleSeam -Name 'RecoveryReadiness' -Arguments @($enginePath, $Workspace, $ConfigPath, $ExpectedBuildSha256, $BuildFingerprintPath, $ReadyTimeoutSeconds) -Default {
        param($engine, $root, $config, $expected, $manifest, $timeout)
        # The engine's recover plan is limited to durable release authority
        # assessment before it can inspect runtime/tunnel state or launch work.
        & $engine -Mode recover -Workspace $root -ConfigPath $config -ExpectedBuildSha256 $expected -BuildFingerprintPath $manifest -ReadyTimeoutSeconds $timeout
    })
    return Get-LifecycleRecoveryResult -Raw $raw
}

function Invoke-InstallPreparation {
    $canonical = Get-LifecycleCanonicalIdentity
    $client = Invoke-LifecycleSeam -Name 'TunnelClient' -Arguments @() -Default { Find-TunnelClient -ExplicitPath '' }
    if (-not $client) {
        $setup = Join-Path $PSScriptRoot 'scripts\setup-secure-mcp.ps1'
        Invoke-LifecycleSeam -Name 'InstallTunnelClient' -Arguments @($setup) -Default {
            param($scriptPath)
            if (-not (Test-Path -LiteralPath $scriptPath -PathType Leaf)) { throw 'secure MCP setup helper is unavailable' }
            & powershell -NoProfile -ExecutionPolicy Bypass -File $scriptPath -Mode install | Out-Null
            if ($LASTEXITCODE -ne 0) { throw 'tunnel client preparation did not complete' }
        }
    }
    Invoke-LifecycleSeam -Name 'CodexPrerequisites' -Arguments @() -Default { Test-CodexOnDemandPrerequisites }
    $wakeReady = Invoke-LifecycleSeam -Name 'WakeRuntime' -Arguments @($Workspace) -Default { param($root) Test-WakeBridgeRuntime -Root $root }
    if (-not $wakeReady) {
        Invoke-LifecycleSeam -Name 'WakeRepair' -Arguments @($Workspace) -Default { param($root) Invoke-WakeBridgeRuntimeRepair -Root $root }
        $wakeReady = Invoke-LifecycleSeam -Name 'WakeRuntime' -Arguments @($Workspace) -Default { param($root) Test-WakeBridgeRuntime -Root $root }
        if (-not $wakeReady) { throw 'wake runtime preparation did not complete' }
    }
    if (-not $canonical.Path -or -not $canonical.Sha256) { throw 'canonical release identity is unavailable' }
    Write-LifecycleStatus 'INSTALL_READY' 'operator authentication and connector binding may still require attention'
}

function Write-LifecycleReleaseFenceStatus([string]$Gate) {
    if ($Gate -ceq 'RELEASE_LIFECYCLE_BUSY') {
        Write-LifecycleStatus $Gate 'gate=RELEASE_LIFECYCLE_BUSY'
    } else {
        Write-LifecycleStatus 'RECOVERY_AUTHORITY_REQUIRED'
    }
}

function Get-NonMutatingStatus {
    # Preserve a fixed, non-secret stage code so a consumer can distinguish
    # which bounded status gate threw without projecting exception text,
    # configured endpoints, tunnel identity, credentials, or filesystem paths.
    $statusStage = 'RECOVERY_AUTHORITY'
    try {
        $startupGate = Get-CatDeskReleaseStartupGate -Root $Workspace
        if ($startupGate -cne 'READY') {
            Write-LifecycleReleaseFenceStatus $startupGate
            return
        }
        $statusStage = 'CANONICAL_IDENTITY'
        $canonical = Get-LifecycleCanonicalIdentity
        $statusStage = 'LOCAL_MCP_CONFIG'
        $local = Get-LifecycleLocalMcp
        $statusStage = 'LOCAL_MCP_READINESS'
        $localReady = [bool](Test-LifecycleLocalMcpReadiness -LocalMcp $local -Canonical $canonical)
        $statusStage = 'OFFICIAL_RUNTIME'
        $runtimeResult = Get-LifecycleOfficialRuntimeVerificationResult
        $runtimeReady = [bool]$runtimeResult.Verified
        $wakeReady = $false
        if ($localReady -and $runtimeReady) {
            try {
                $wakeReady = [bool](Invoke-LifecycleSeam -Name 'WakeRuntime' -Arguments @($Workspace) -Default {
                    param($root) Test-WakeBridgeRuntime -Root $root
                })
            } catch {}
        }
        # A promotion may acquire ownership and publish its journal while the probes run.
        $statusStage = 'RECOVERY_AUTHORITY'
        $startupGate = Get-CatDeskReleaseStartupGate -Root $Workspace
        if ($startupGate -cne 'READY') {
            Write-LifecycleReleaseFenceStatus $startupGate
            return
        }
        if ($localReady -and $runtimeReady) {
            if ($wakeReady) { Write-LifecycleStatus 'READY' 'local daemon and external runtime verified; Wake runtime available' }
            else { Write-LifecycleStatus 'CORE_CONNECTED_WAKE_PENDING' 'gate=WAKE_RUNTIME_NOT_READY' }
            return
        }
        if ($localReady) { Write-LifecycleStatus 'LOCAL_READY_EXTERNAL_RUNTIME_PENDING'; return }
        Write-LifecycleStatus 'LOCAL_DAEMON_PENDING'
    } catch {
        $detailStage = $statusStage
        if ($statusStage -eq 'CANONICAL_IDENTITY') {
            $assessment = Get-LifecycleRecoveryAssessment
            if ($null -ne $assessment) {
                switch ($assessment.State) {
                    'RECOVERY_READY' {
                        $detail = if ($assessment.RecoverySource) { "source=$($assessment.RecoverySource)" } else { 'redacted' }
                        Write-LifecycleStatus 'RECOVERY_AVAILABLE' $detail
                        return
                    }
                    'RELEASE_LIFECYCLE_BUSY' { Write-LifecycleReleaseFenceStatus $assessment.State; return }
                    'LKG_AUTHORITY_MISSING' { Write-LifecycleStatus 'LKG_AUTHORITY_MISSING'; return }
                    'LKG_AUTHORITY_AMBIGUOUS_OR_DAMAGED' { Write-LifecycleStatus 'LKG_AUTHORITY_AMBIGUOUS_OR_DAMAGED'; return }
                    'RECOVERY_RELEASE_AUTHORITY_REQUIRED' { Write-LifecycleStatus 'RECOVERY_AUTHORITY_REQUIRED'; return }
                }
            }
            $detailStage = switch ([string]$_.Exception.Message) {
                'CATDESK_CANONICAL_WORKSPACE_RESOLVE' { 'CANONICAL_WORKSPACE_RESOLVE' }
                'CATDESK_CANONICAL_BINARY_MISSING' { 'CANONICAL_BINARY_MISSING' }
                'CATDESK_CANONICAL_FINGERPRINT_MISSING' { 'CANONICAL_FINGERPRINT_MISSING' }
                'CATDESK_CANONICAL_FINGERPRINT_INVALID' { 'CANONICAL_FINGERPRINT_INVALID' }
                'CATDESK_CANONICAL_HASH_MISMATCH' { 'CANONICAL_HASH_MISMATCH' }
                'CATDESK_CANONICAL_IDENTITY_INTERNAL' { 'CANONICAL_IDENTITY_INTERNAL' }
                default { 'CANONICAL_IDENTITY' }
            }
        }
        Write-LifecycleStatus 'STATUS_UNAVAILABLE' "stage=$detailStage"
    }
}

function Write-LifecycleReleaseFenceDiagnosis([string]$Gate) {
    $layers = [Collections.Generic.List[object]]::new()
    [void]$layers.Add((New-LifecycleDiagnosticLayer -Layer 'LIFECYCLE_ENGINE' -State 'READY' -Gate 'READY'))
    if ($Gate -ceq 'RELEASE_LIFECYCLE_BUSY') {
        [void]$layers.Add((New-LifecycleDiagnosticLayer -Layer 'RECOVERY_AUTHORITY' -State 'DEGRADED' -Gate $Gate))
        Write-LifecycleDiagnosis -State 'DEGRADED' -PrimaryLayer 'RECOVERY_AUTHORITY' -NextAction 'NONE' -Layers $layers
    } else {
        [void]$layers.Add((New-LifecycleDiagnosticLayer -Layer 'RECOVERY_AUTHORITY' -State 'FAILED' -Gate 'RECOVERY_AUTHORITY_REQUIRED'))
        Write-LifecycleDiagnosis -State 'ACTION_REQUIRED' -PrimaryLayer 'RECOVERY_AUTHORITY' -NextAction 'OPERATOR_ATTENTION' -Layers $layers
    }
}

function Invoke-LayeredDiagnosis {
    $startupGate = Get-CatDeskReleaseStartupGate -Root $Workspace
    if ($startupGate -cne 'READY') {
        Write-LifecycleReleaseFenceDiagnosis $startupGate
        return
    }
    $layers = [Collections.Generic.List[object]]::new()
    [void]$layers.Add((New-LifecycleDiagnosticLayer -Layer 'LIFECYCLE_ENGINE' -State 'READY' -Gate 'READY'))

    $canonical = $null
    try {
        $canonical = Get-LifecycleCanonicalIdentity
        [void]$layers.Add((New-LifecycleDiagnosticLayer -Layer 'CANONICAL_RELEASE' -State 'READY' -Gate 'READY'))
        [void]$layers.Add((New-LifecycleDiagnosticLayer -Layer 'RECOVERY_AUTHORITY' -State 'NOT_REQUIRED' -Gate 'NOT_REQUIRED'))
    } catch {
        $canonicalGate = Get-LifecycleCanonicalFailureGate -Message ([string]$_.Exception.Message)
        [void]$layers.Add((New-LifecycleDiagnosticLayer -Layer 'CANONICAL_RELEASE' -State 'FAILED' -Gate $canonicalGate))
        $assessment = Get-LifecycleRecoveryAssessment
        if ($null -ne $assessment) {
            switch ($assessment.State) {
                'RELEASE_LIFECYCLE_BUSY' { Write-LifecycleReleaseFenceDiagnosis $assessment.State; return }
                'RECOVERY_READY' {
                    $authorityGate = if ($assessment.RecoverySource) { [string]$assessment.RecoverySource } else { 'RECOVERY_READY' }
                    [void]$layers.Add((New-LifecycleDiagnosticLayer -Layer 'RECOVERY_AUTHORITY' -State 'READY' -Gate $authorityGate))
                    Add-LifecycleCodexCliDiagnosticLayer -Layers $layers
                    Write-LifecycleDiagnosis -State 'RECOVERY_AVAILABLE' -PrimaryLayer 'CANONICAL_RELEASE' -NextAction 'RUN_RECOVER' -Layers $layers
                    return
                }
                'LKG_AUTHORITY_MISSING' {
                    [void]$layers.Add((New-LifecycleDiagnosticLayer -Layer 'RECOVERY_AUTHORITY' -State 'FAILED' -Gate 'LKG_AUTHORITY_MISSING'))
                    Add-LifecycleCodexCliDiagnosticLayer -Layers $layers
                    Write-LifecycleDiagnosis -State 'ACTION_REQUIRED' -PrimaryLayer 'RECOVERY_AUTHORITY' -NextAction 'OPERATOR_ATTENTION' -Layers $layers
                    return
                }
                'LKG_AUTHORITY_AMBIGUOUS_OR_DAMAGED' {
                    [void]$layers.Add((New-LifecycleDiagnosticLayer -Layer 'RECOVERY_AUTHORITY' -State 'FAILED' -Gate 'LKG_AUTHORITY_AMBIGUOUS_OR_DAMAGED'))
                    Add-LifecycleCodexCliDiagnosticLayer -Layers $layers
                    Write-LifecycleDiagnosis -State 'ACTION_REQUIRED' -PrimaryLayer 'RECOVERY_AUTHORITY' -NextAction 'OPERATOR_ATTENTION' -Layers $layers
                    return
                }
                'RECOVERY_RELEASE_AUTHORITY_REQUIRED' {
                    [void]$layers.Add((New-LifecycleDiagnosticLayer -Layer 'RECOVERY_AUTHORITY' -State 'FAILED' -Gate 'RECOVERY_AUTHORITY_REQUIRED'))
                    Add-LifecycleCodexCliDiagnosticLayer -Layers $layers
                    Write-LifecycleDiagnosis -State 'ACTION_REQUIRED' -PrimaryLayer 'RECOVERY_AUTHORITY' -NextAction 'OPERATOR_ATTENTION' -Layers $layers
                    return
                }
            }
        }
        [void]$layers.Add((New-LifecycleDiagnosticLayer -Layer 'RECOVERY_AUTHORITY' -State 'FAILED' -Gate 'RECOVERY_AUTHORITY_UNAVAILABLE'))
        Add-LifecycleCodexCliDiagnosticLayer -Layers $layers
        Write-LifecycleDiagnosis -State 'ACTION_REQUIRED' -PrimaryLayer 'CANONICAL_RELEASE' -NextAction 'OPERATOR_ATTENTION' -Layers $layers
        return
    }

    $local = $null
    try {
        $local = Get-LifecycleLocalMcp
        [void]$layers.Add((New-LifecycleDiagnosticLayer -Layer 'LOCAL_MCP_CONFIG' -State 'READY' -Gate 'READY'))
    } catch {
        [void]$layers.Add((New-LifecycleDiagnosticLayer -Layer 'LOCAL_MCP_CONFIG' -State 'FAILED' -Gate 'LOCAL_MCP_CONFIG_UNAVAILABLE'))
        Write-LifecycleDiagnosis -State 'ACTION_REQUIRED' -PrimaryLayer 'LOCAL_MCP_CONFIG' -NextAction 'OPERATOR_ATTENTION' -Layers $layers
        return
    }

    $localDaemonReady = $false
    try {
        $listener = Get-LifecycleListener -LocalMcp $local -Canonical $canonical
        if ($null -eq $listener) {
            [void]$layers.Add((New-LifecycleDiagnosticLayer -Layer 'LOCAL_DAEMON' -State 'FAILED' -Gate 'LOCAL_MCP_LISTENER_MISSING'))
        } elseif (-not $listener.MatchesCanonical) {
            [void]$layers.Add((New-LifecycleDiagnosticLayer -Layer 'LOCAL_DAEMON' -State 'FAILED' -Gate 'LOCAL_MCP_LISTENER_IDENTITY_MISMATCH'))
        } else {
            $localDaemonReady = $true
            $daemonLayer = New-LifecycleDiagnosticLayer -Layer 'LOCAL_DAEMON' -State 'READY' -Gate 'READY'
            $ownerMode = [string]$listener.OwnerMode
            if ($ownerMode -cnotin @('FULL_STACK', 'BACKEND_ONLY')) { $ownerMode = 'UNVERIFIED' }
            $daemonLayer | Add-Member -NotePropertyName 'ownerMode' -NotePropertyValue $ownerMode
            [void]$layers.Add($daemonLayer)
        }
    } catch {
        [void]$layers.Add((New-LifecycleDiagnosticLayer -Layer 'LOCAL_DAEMON' -State 'FAILED' -Gate 'LOCAL_MCP_LISTENER_UNAVAILABLE'))
    }

    $localProtocolReady = $false
    if ($localDaemonReady) {
        try {
            $mcp = Get-LifecycleLocalMcpReadinessResult -LocalMcp $local -Canonical $canonical
            $localProtocolReady = [bool]$mcp.Ready
            [void]$layers.Add((New-LifecycleDiagnosticLayer -Layer 'LOCAL_MCP_PROTOCOL' -State $(if ($mcp.Ready) { 'READY' } else { 'FAILED' }) -Gate ([string]$mcp.Gate)))
        } catch {
            [void]$layers.Add((New-LifecycleDiagnosticLayer -Layer 'LOCAL_MCP_PROTOCOL' -State 'FAILED' -Gate 'LOCAL_MCP_READINESS_INVALID'))
        }
    } else {
        [void]$layers.Add((New-LifecycleDiagnosticLayer -Layer 'LOCAL_MCP_PROTOCOL' -State 'NOT_REQUIRED' -Gate 'UPSTREAM_FAILED'))
    }

    $wakeReady = $false
    try {
        $wakeReady = [bool](Invoke-LifecycleSeam -Name 'WakeRuntime' -Arguments @($Workspace) -Default {
            param($root)
            Test-WakeBridgeRuntime -Root $root
        })
        [void]$layers.Add((New-LifecycleDiagnosticLayer -Layer 'WAKE_RUNTIME' -State $(if ($wakeReady) { 'READY' } else { 'FAILED' }) -Gate $(if ($wakeReady) { 'READY' } else { 'WAKE_RUNTIME_NOT_READY' })))
    } catch {
        [void]$layers.Add((New-LifecycleDiagnosticLayer -Layer 'WAKE_RUNTIME' -State 'FAILED' -Gate 'WAKE_RUNTIME_UNAVAILABLE'))
    }

    $runtimeReady = $false
    $runtimeGate = 'RUNTIME_STATUS_TRANSIENT'
    try {
        $runtime = Get-LifecycleOfficialRuntimeVerificationResult
        $runtimeReady = [bool]$runtime.Verified
        $runtimeGate = [string]$runtime.Gate
        [void]$layers.Add((New-LifecycleDiagnosticLayer -Layer 'OFFICIAL_RUNTIME' -State $(if ($runtimeReady) { 'READY' } else { 'FAILED' }) -Gate $runtimeGate))
    } catch {
        $runtimeGate = 'RUNTIME_VERIFICATION_UNAVAILABLE'
        [void]$layers.Add((New-LifecycleDiagnosticLayer -Layer 'OFFICIAL_RUNTIME' -State 'FAILED' -Gate $runtimeGate))
    }

    Add-LifecycleCodexCliDiagnosticLayer -Layers $layers
    $codexReady = $layers[$layers.Count - 1].state -eq 'READY'
    $startupGate = Get-CatDeskReleaseStartupGate -Root $Workspace
    if ($startupGate -cne 'READY') {
        Write-LifecycleReleaseFenceDiagnosis $startupGate
        return
    }

    if (-not $localDaemonReady) {
        Write-LifecycleDiagnosis -State 'DEGRADED' -PrimaryLayer 'LOCAL_DAEMON' -NextAction 'RUN_RECOVER' -Layers $layers
        return
    }
    if (-not $localProtocolReady) {
        Write-LifecycleDiagnosis -State 'DEGRADED' -PrimaryLayer 'LOCAL_MCP_PROTOCOL' -NextAction 'RUN_RECOVER' -Layers $layers
        return
    }
    if (-not $wakeReady) {
        Write-LifecycleDiagnosis -State 'DEGRADED' -PrimaryLayer 'WAKE_RUNTIME' -NextAction 'RUN_RECOVER' -Layers $layers
        return
    }
    if (-not $runtimeReady) {
        $next = if ($runtimeGate -eq 'RUNTIME_CLIENT_UNAVAILABLE') { 'RUN_INSTALL' } elseif ($runtimeGate -eq 'RUNTIME_VERIFICATION_UNAVAILABLE') { 'OPERATOR_ATTENTION' } else { 'RUN_RECOVER' }
        Write-LifecycleDiagnosis -State 'DEGRADED' -PrimaryLayer 'OFFICIAL_RUNTIME' -NextAction $next -Layers $layers
        return
    }
    if (-not $codexReady) {
        Write-LifecycleDiagnosis -State 'DEGRADED' -PrimaryLayer 'CODEX_CLI' -NextAction 'OPERATOR_ATTENTION' -Layers $layers
        return
    }

    Write-LifecycleDiagnosis -State 'HEALTHY' -PrimaryLayer 'NONE' -NextAction 'NONE' -Layers $layers
}

function Invoke-LifecycleBackendHandoff {
    $fixedConfig = Join-Path ([Environment]::GetFolderPath('UserProfile')) '.catdesk\config.toml'
    $fixedFingerprint = Join-Path $Workspace 'target\release\catdesk.exe.sha256'
    if ($RollbackFromSha256 -or $RollbackFailedPromotion -or
        [IO.Path]::GetFullPath($ConfigPath) -ine [IO.Path]::GetFullPath($fixedConfig) -or
        [IO.Path]::GetFullPath($BuildFingerprintPath) -ine [IO.Path]::GetFullPath($fixedFingerprint)) {
        Write-LifecycleStatus 'BACKEND_HANDOFF_RELEASE_UNAVAILABLE'
        return
    }
    $mode = if ($ExecuteHandoff) { 'recover' } else { 'plan' }
    $raw = @(& $enginePath -Mode $mode -Workspace $Workspace -ConfigPath $ConfigPath -ExpectedBuildSha256 $ExpectedBuildSha256 -BuildFingerprintPath $BuildFingerprintPath -ReadyTimeoutSeconds $ReadyTimeoutSeconds -HandoffBackendOnly -ExpectedOwnerPid $HandoffOwnerPid -ExpectedOwnerCreatedUtc $HandoffOwnerCreatedUtc -Execute:$ExecuteHandoff)
    $result = if ($raw.Count -eq 1 -and $raw[0] -is [string] -and $raw[0].Length -le 2048) {
        $raw[0] | ConvertFrom-Json -ErrorAction Stop
    }
    $state = [string]$result.State
    if ($state -cnotin @(
        'BACKEND_HANDOFF_EXPECTED_IDENTITY_REQUIRED', 'BACKEND_HANDOFF_INDEPENDENT_OWNER_REQUIRED',
        'BACKEND_HANDOFF_RELEASE_UNAVAILABLE', 'BACKEND_HANDOFF_OWNER_CHANGED',
        'BACKEND_HANDOFF_PREFLIGHT_REFUSED', 'BACKEND_HANDOFF_FULL_STACK_ROLLBACK_UNQUALIFIED',
        'BACKEND_HANDOFF_LOCAL_READY', 'BACKEND_HANDOFF_FULL_STACK_RESTORED',
        'BACKEND_HANDOFF_RECOVERY_REQUIRED', 'RELEASE_LIFECYCLE_BUSY', 'RECOVERY_RELEASE_AUTHORITY_REQUIRED'
    )) { $state = 'BACKEND_HANDOFF_RECOVERY_REQUIRED' }
    Write-LifecycleStatus $state
}

function Invoke-CatDeskOnlyStop {
    try {
        $canonical = Get-LifecycleCanonicalIdentity
        $local = Get-LifecycleLocalMcp
        $listener = Get-LifecycleListener -LocalMcp $local -Canonical $canonical
        if ($null -eq $listener) { Write-LifecycleStatus 'STOPPED' 'no local CatDesk listener'; return }
        if (-not $listener.MatchesCanonical -or -not $listener.PSObject.Properties['Pid'] -or [int]$listener.Pid -lt 1) {
            Write-LifecycleStatus 'STOP_REFUSED'; return
        }
        $stopped = Invoke-LifecycleSeam -Name 'StopProcess' -Arguments @($local, $canonical, $listener) -Default {
            param($endpoint, $identity, $candidate)
            Stop-CatDeskListenerProcessForRecovery -LocalMcp $endpoint -Canonical $identity -Candidate $candidate -FailureMessage 'CatDesk listener did not stop within the bounded lifecycle timeout'
        }
        if (-not $stopped) { Write-LifecycleStatus 'STOPPED' 'verified local CatDesk daemon already exited'; return }
        Write-LifecycleStatus 'STOPPED' 'verified local CatDesk daemon only'
    } catch {
        Write-LifecycleStatus 'STOP_REFUSED'
    }
}

# Fixed errorCode vocabulary from operator_promote_error_code in src/main.rs.
$script:PromotionNativeRefusals = @(
    'REVIEWED_PROMOTION_ARTIFACT_SHA256_REQUIRED',
    'REVIEWED_PROMOTION_NO_ACTIVE_ATTESTED_BUILD',
    'REVIEWED_PROMOTION_ACTIVE_ARTIFACT_MISMATCH',
    'REVIEWED_PROMOTION_USE_ATTESTED_CANDIDATE_CONTROLLER',
    'REVIEWED_PROMOTION_RECONCILIATION_REQUIRED',
    'REVIEWED_PROMOTION_ALREADY_RETIRED_INSPECT_RESULT',
    'REVIEWED_PROMOTION_STOPPED_SOURCE_UNQUALIFIED',
    'REVIEWED_PROMOTION_SOURCE_LISTENER_UNPROVEN',
    'REVIEWED_PROMOTION_SOURCE_PAIR_UNPROVEN',
    'REVIEWED_PROMOTION_CANDIDATE_ALREADY_AT_CANONICAL_PATH',
    'REVIEWED_PROMOTION_REVIEW_REQUIRED'
)

function Invoke-PinnedPromotionController([string]$Root,[string]$Image,[string]$ImageSha,[string]$Action,[string]$Digest,[int]$WaitMilliseconds = 720000) {
    $path = Assert-CatDeskRecoveryContainedPath -Root $Root -Path $Image -Label 'reviewed promotion controller'
    $pins = [CatDesk.DevLocalTarget.ReadOnlyScope]::new()
    try {
        $file = $pins.File($path,128MB,$false)
        if ($file.Length -lt 1 -or $file.Sha256 -cne $ImageSha) {
            throw 'REVIEWED_PROMOTION_CONTROLLER_CHANGED'
        }
        Invoke-LifecycleSeam -Name 'PromotionInvokeNative' -Arguments @($path,$Root,$Action,$Digest,$WaitMilliseconds) -Default {
            param($controller,$workspace,$verb,$artifact,$wait)
            $info = [Diagnostics.ProcessStartInfo]::new()
            $info.FileName = $controller
            $info.WorkingDirectory = $workspace
            $info.Arguments = "operator $verb $artifact"
            $info.UseShellExecute = $false
            $info.CreateNoWindow = $true
            $info.RedirectStandardOutput = $true
            $info.RedirectStandardError = $true
            $process = [Diagnostics.Process]::Start($info)
            try {
                $output = [CatDesk.DevLocalTarget.BoundedTextOutput]::Drain($process.StandardOutput, 4096)
                $errors = [CatDesk.DevLocalTarget.BoundedTextOutput]::Drain($process.StandardError, 0)
                if (!$process.WaitForExit($wait)) {
                    if ($verb -ceq 'promote-resolve') {
                        try { $process.Kill(); [void]$process.WaitForExit(2000) } catch {}
                    }
                    throw 'REVIEWED_PROMOTION_RECONCILIATION_REQUIRED'
                }
                # A descendant can still own a pipe after the controller exits.
                $streams = [Threading.Tasks.Task[]]@($output, $errors)
                if (-not [Threading.Tasks.Task]::WaitAll($streams, 2000)) {
                    throw 'REVIEWED_PROMOTION_RECONCILIATION_REQUIRED'
                }
                $capture = $output.GetAwaiter().GetResult()
                if ($capture.Overflow -or $errors.GetAwaiter().GetResult().Overflow -or $process.ExitCode -notin @(0, 2)) {
                    throw 'REVIEWED_PROMOTION_REFUSED_INSPECT_RESULT'
                }
                $wire = $capture.Text
                if (-not $wire.TrimStart().StartsWith('{', [StringComparison]::Ordinal)) {
                    # ConvertFrom-Json can unwrap a one-element array at the
                    # pipeline boundary. The native reply is a JSON object.
                    if ($process.ExitCode -eq 0 -and $verb -ceq 'promote-resolve') {
                        throw 'REVIEWED_PROMOTION_RESOLUTION_UNPROVEN'
                    }
                    throw 'REVIEWED_PROMOTION_REFUSED_INSPECT_RESULT'
                }
                try {
                    $reply = ConvertFrom-CatDeskLiteralJson $wire
                } catch {
                    throw 'REVIEWED_PROMOTION_REFUSED_INSPECT_RESULT'
                }
                if ($process.ExitCode -eq 0) { return $reply }
                $fields = @($reply.PSObject.Properties.Name)
                if ($verb -ceq 'promote-resolve' -and $reply -is [pscustomobject] -and
                    $fields.Count -eq 1 -and $fields[0] -ceq 'status' -and
                    $reply.status -is [string] -and $reply.status -ceq 'attention') {
                    # Legacy controllers use this undifferentiated refusal.
                    # It carries no candidate or transaction authority.
                    throw 'REVIEWED_PROMOTION_RESOLVER_PROTOCOL_UNAVAILABLE'
                }
                if ($reply -is [pscustomobject] -and $fields.Count -eq 2 -and
                    $fields -ccontains 'status' -and $fields -ccontains 'errorCode' -and
                    $reply.status -is [string] -and $reply.status -ceq 'attention' -and
                    $reply.errorCode -is [string] -and $reply.errorCode -cin $script:PromotionNativeRefusals) {
                    throw [string]$reply.errorCode
                }
                throw 'REVIEWED_PROMOTION_REFUSED_INSPECT_RESULT'
            } finally { $process.Dispose() }
        }
    } finally { $pins.Dispose() }
}

function Assert-LifecyclePromotedPair($Canonical, [string]$Digest, $Pins) {
    [void]$Pins.File($Canonical.Manifest, 128, $false)
    $installed = $Pins.File($Canonical.Binary, 128MB, $false)
    $recorded = [IO.File]::ReadAllText($Canonical.Manifest).Trim().ToLowerInvariant()
    if ($installed.Sha256 -cne $Digest -or $recorded -cne $Digest) {
        throw 'installed pair does not match the completed promotion'
    }
}

function Request-LifecyclePromotedBackendStart([string]$Root, $Canonical, [string]$Digest, $Local, $Identity) {
    $registration = Get-AutostartRegistration
    if ($null -eq $registration -or $registration.Conflict -or -not $registration.TaskOwned -or
        -not $registration.Definition.BackendOnly) { return $false }
    $task = $registration.Task
    $definition = $registration.Definition
    if ($task.TaskName -ine $definition.TaskName -or $task.TaskPath -ine $definition.TaskPath -or
        [string]$task.State -cne 'Ready' -or $task.Settings.AllowDemandStart -ne $true -or
        (Test-AutostartSupervisorRunning -Definition $definition)) { return $false }
    $pins = [CatDesk.DevLocalTarget.ReadOnlyScope]::new()
    try {
        Assert-LifecyclePromotedPair -Canonical $Canonical -Digest $Digest -Pins $pins
        if ((Get-CatDeskReleaseStartupGate -Root $Root) -cne 'READY' -or
            $null -ne (Get-LifecycleListener -LocalMcp $Local -Canonical $Identity)) { return $false }
        # Ask the existing limited scheduler owner to start. A child of this
        # caller could inherit its Windows Job and die when the caller exits.
        [void](Invoke-LifecycleSeam -Name 'ScheduledTaskStart' -Arguments @($task) -Default {
            param($ownedTask)
            Start-ScheduledTask -InputObject $ownedTask -ErrorAction Stop
        })
        return $true
    } finally { $pins.Dispose() }
}

function Get-LifecyclePromotionServingReadback {
    param([string]$Root, $Canonical, [string]$Digest, [string]$RecordedServingState, [switch]$StartRegisteredBackend)
    $unverified = 'LOCAL_BACKEND_READBACK_UNVERIFIED'
    try {
        $local = Get-LifecycleLocalMcp
        $identity = [pscustomobject]@{ Path = $Canonical.Binary; Sha256 = $Digest }
        $clock = [Diagnostics.Stopwatch]::StartNew()
        $waitSeconds = [Math]::Min(90, [Math]::Max(0, $ReadyTimeoutSeconds))
        $registration = $null
        $startRequested = $false
        $warmingListener = $null
        while ($true) {
            # The monitor can exit after starting a persistent backend. Its
            # signal permits waiting, but neither proves nor disproves serving.
            $waitForMonitor = $null -ne $registration -and -not $registration.Conflict -and
                ($registration.TaskOwned -or $registration.RunOwned) -and
                (Test-AutostartSupervisorRunning -Definition $registration.Definition)
            $gate = Get-CatDeskReleaseStartupGate -Root $Root
            if ($gate -ceq 'RECOVERY_RELEASE_AUTHORITY_REQUIRED' -or
                ($null -ne $warmingListener -and $gate -cne 'READY')) { return $unverified }
            if ($gate -ceq 'READY') {
                $listener = Get-LifecycleListener -LocalMcp $local -Canonical $identity
                if ($null -ne $warmingListener -and
                    ($null -eq $listener -or $listener.Pid -ne $warmingListener.Pid -or
                        $listener.CreationTimeUtc -cne $warmingListener.CreationTimeUtc)) { return $unverified }
                if ($null -ne $listener) {
                    if (-not $listener.MatchesCanonical -or $listener.Sha256 -cne $Digest -or
                        [int]$listener.Pid -lt 1 -or -not $listener.CreationTimeUtc) { return $unverified }
                    if ($null -ne $warmingListener -and $clock.Elapsed.TotalSeconds -ge $waitSeconds) {
                        return 'LOCAL_BACKEND_STARTUP_PENDING'
                    }
                    $pins = [CatDesk.DevLocalTarget.ReadOnlyScope]::new()
                    try {
                        Assert-LifecyclePromotedPair $Canonical $Digest $pins
                        $mcp = Get-LifecycleLocalMcpReadinessResult -LocalMcp $local -Canonical $identity -RequireBearer
                        $after = Get-LifecycleListener -LocalMcp $local -Canonical $identity
                        if ($null -eq $after -or -not $after.MatchesCanonical -or $after.Sha256 -cne $Digest -or
                            $after.Pid -ne $listener.Pid -or $after.CreationTimeUtc -cne $listener.CreationTimeUtc -or
                            (Get-CatDeskReleaseStartupGate -Root $Root) -cne 'READY') { return $unverified }
                        if ($mcp.Ready) { return 'LOCAL_BACKEND_READY' }
                        if ($mcp.Gate -cne 'LOCAL_MCP_RESPONSE_TIMEOUT' -or $waitSeconds -eq 0) { return $unverified }
                    } finally { $pins.Dispose() }
                    # A timeout during startup permits another read-only probe of
                    # this process instance. A replacement must never inherit it.
                    $warmingListener = $listener
                    if ($clock.Elapsed.TotalSeconds -ge $waitSeconds) { return 'LOCAL_BACKEND_STARTUP_PENDING' }
                    Start-Sleep -Milliseconds 1000
                    continue
                }
            }
            if ($null -eq $registration) {
                $registration = Get-AutostartRegistration
                if ($null -eq $registration) { return $unverified }
                # Sample again after checking the monitor so its exit cannot
                # hide a listener that appeared during registration readback.
                continue
            }
            if (-not $waitForMonitor -and -not $startRequested) {
                if ($gate -cne 'READY') { return $unverified }
                if ($StartRegisteredBackend -and $clock.Elapsed.TotalSeconds -lt $waitSeconds -and
                    $registration.TaskOwned -and -not $registration.Conflict -and $registration.Definition.BackendOnly) {
                    $startRequested = Request-LifecyclePromotedBackendStart -Root $Root -Canonical $Canonical -Digest $Digest -Local $local -Identity $identity
                    # Re-sample even if a concurrent exact owner made the start unnecessary.
                    $StartRegisteredBackend = $false
                    continue
                }
                if ($RecordedServingState -ceq 'STOPPED_AFTER_BOUNDED_OWNER') { return $RecordedServingState }
                return $unverified
            }
            if ($clock.Elapsed.TotalSeconds -ge $waitSeconds) { return 'LOCAL_BACKEND_STARTUP_PENDING' }
            Start-Sleep -Milliseconds 1000
        }
    } catch {
        return $unverified
    }
}

function Test-LifecycleBoundPromotionReceipt($Receipt) {
    return ($Receipt -is [pscustomobject] -and $Receipt.state -is [string] -and
        $Receipt.state -cin @('PROMOTION_COMPLETED','PROMOTION_FAILED_OR_AMBIGUOUS') -and
        $Receipt.existingResult -is [bool] -and $Receipt.existingResult -and
        ($Receipt.authorizationGeneration -is [int] -or $Receipt.authorizationGeneration -is [long]) -and
        $Receipt.authorizationGeneration -gt 0)
}

function Test-LifecyclePromotionReply($Receipt, [string]$Digest) {
    return ($Receipt -is [pscustomobject] -and $Receipt.candidateSha256 -is [string] -and
        $Receipt.candidateSha256 -ceq $Digest -and $Receipt.state -is [string] -and
        $Receipt.state -cin @('PROMOTION_COMPLETED','PROMOTION_FAILED_OR_AMBIGUOUS',
            'PROMOTION_IN_PROGRESS','PROMOTION_CLAIMED_PENDING_UNPROVEN') -and
        ($null -eq $Receipt.servingState -or ($Receipt.servingState -is [string] -and
            $Receipt.servingState -cin @('STOPPED_AFTER_BOUNDED_OWNER','UNVERIFIED'))))
}

function Invoke-LifecycleReviewedPromotion {
    if ($AutostartAction -cnotmatch '^[0-9a-fA-F]{64}$' -or $WakeTerminalTaskId) {
        Write-LifecycleStatus 'REVIEWED_PROMOTION_ARTIFACT_SHA256_REQUIRED'
        return
    }
    $digest = $AutostartAction.ToLowerInvariant()
    $phase = 'RESOLVE_CANDIDATE'
    try {
        $root = (Resolve-Path -LiteralPath $Workspace -ErrorAction Stop).Path
        $canonical = Get-CatDeskCanonicalPairEvidence $root
        $metadata = Resolve-TrustedBootstrapHelperPath -Path (Join-Path $PSScriptRoot 'scripts/catdesk-dev-local-target-native.ps1') -FailureMessage 'promotion file pin helper unavailable'
        . $metadata
        Initialize-DevLocalTargetMetadata
        $selection = Invoke-PinnedPromotionController $root $canonical.Binary $canonical.Hash 'promote-resolve' $digest
        if ($selection.state -cin @('PROMOTION_COMPLETED','PROMOTION_FAILED_OR_AMBIGUOUS')) {
            if (!(Test-LifecycleBoundPromotionReceipt $selection)) {
                throw 'REVIEWED_PROMOTION_RECONCILIATION_REQUIRED'
            }
            $receipt = $selection
        } else {
            if ($selection -isnot [pscustomobject] -or
                $selection.state -isnot [string] -or $selection.state -cne 'PROMOTION_CANDIDATE_RESOLVED' -or
                $selection.candidateSha256 -isnot [string] -or $selection.candidateSha256 -cne $digest -or
                $selection.buildAttemptId -isnot [string] -or $selection.buildAttemptId -cnotmatch '\A[0-9a-f]{32}\z') {
                throw 'REVIEWED_PROMOTION_RESOLUTION_UNPROVEN'
            }
            # The canonical resolver has exited and its file pin was released.
            # Keep only the exact noncanonical attested controller pinned.
            $candidate = Join-Path $root ("target\reviewed-builds\" + $selection.buildAttemptId + "\catdesk.exe")
            $phase = 'RUN_CANDIDATE'
            try {
                $receipt = Invoke-PinnedPromotionController $root $candidate $digest 'promote' $digest
                if (!(Test-LifecyclePromotionReply $receipt $digest)) {
                    throw 'REVIEWED_PROMOTION_REFUSED_INSPECT_RESULT'
                }
            } catch {
                if ($_.Exception.Message -cne 'REVIEWED_PROMOTION_REFUSED_INSPECT_RESULT') { throw }
                # The candidate exited and both streams closed. Observe the
                # same digest through the current canonical resolver once.
                # Never launch another candidate or adopt a fresh resolution.
                $phase = 'READ_ORIGINAL_RESULT'
                $receipt = try {
                    $installed = Get-CatDeskCanonicalPairEvidence $root
                    Invoke-PinnedPromotionController $root $installed.Binary $installed.Hash 'promote-resolve' $digest 15000
                } catch { $null }
                if (!(Test-LifecycleBoundPromotionReceipt $receipt) -or $receipt.candidateSha256 -cne $digest) {
                    throw 'REVIEWED_PROMOTION_RECONCILIATION_REQUIRED'
                }
            }
        }
        if (!(Test-LifecyclePromotionReply $receipt $digest)) {
            throw 'REVIEWED_PROMOTION_RECONCILIATION_REQUIRED'
        }
        if ($receipt.state -ceq 'PROMOTION_COMPLETED') {
            # A terminal receipt can describe an earlier selection. Pin both
            # current files together before reporting the artifact installed.
            $pins = [CatDesk.DevLocalTarget.ReadOnlyScope]::new()
            try {
                Assert-LifecyclePromotedPair $canonical $digest $pins
            } catch {
                Write-LifecycleStatus 'REVIEWED_PROMOTION_CANONICAL_READBACK_UNVERIFIED' 'INSPECT_EXISTING_PROMOTION_RESULT'
                return
            } finally { $pins.Dispose() }
        }
        $detail = if ($receipt.servingState) { $receipt.servingState } else { 'INSPECT_EXISTING_PROMOTION_RESULT' }
        if ($receipt.state -ceq 'PROMOTION_COMPLETED' -and $detail -cin @('STOPPED_AFTER_BOUNDED_OWNER','UNVERIFIED')) {
            $freshStopped = $phase -ceq 'RUN_CANDIDATE' -and $detail -ceq 'STOPPED_AFTER_BOUNDED_OWNER' -and
                $null -eq $receipt.PSObject.Properties['existingResult'] -and
                ($receipt.authorizationGeneration -is [int] -or $receipt.authorizationGeneration -is [long]) -and
                $receipt.authorizationGeneration -gt 0
            $detail = Get-LifecyclePromotionServingReadback -Root $root -Canonical $canonical -Digest $digest -RecordedServingState $detail -StartRegisteredBackend:$freshStopped
        }
        Write-LifecycleStatus $receipt.state $detail
    } catch {
        $reason = [string]$_.Exception.Message
        if ($reason -cin $script:PromotionNativeRefusals -or
            ($phase -ceq 'RESOLVE_CANDIDATE' -and $reason -cin @(
                'REVIEWED_PROMOTION_RESOLVER_PROTOCOL_UNAVAILABLE','REVIEWED_PROMOTION_RESOLUTION_UNPROVEN'))) {
            Write-LifecycleStatus $reason $phase
            return
        }
        if ($reason -cnotin @('REVIEWED_PROMOTION_CONTROLLER_CHANGED','REVIEWED_PROMOTION_RESOLUTION_UNPROVEN')) {
            $reason = 'REVIEWED_PROMOTION_REFUSED_INSPECT_RESULT'
        }
        Write-LifecycleStatus $reason
    }
}

try {
    if ($Command -ne 'handoff-backend-only' -and ($HandoffOwnerPid -or $HandoffOwnerCreatedUtc -or $ExecuteHandoff)) {
        throw 'handoff options require handoff-backend-only'
    }
    if ($RollbackFailedPromotion -and ($Command -cne 'recover' -or -not $BackendOnly -or
        $ExpectedBuildSha256 -or $RollbackFromSha256)) {
        Write-LifecycleStatus 'RECOVERY_AUTHORITY_REQUIRED' 'scope=SUPERVISED_BACKEND_ROLLBACK'
        return
    }
    if ($RollbackFromSha256 -and ($Command -cne 'recover' -or -not $BackendOnly -or
        $RollbackFromSha256 -notmatch '^[a-f0-9]{64}$' -or $ExpectedBuildSha256 -notmatch '^[a-f0-9]{64}$' -or
        $RollbackFromSha256 -eq $ExpectedBuildSha256)) {
        Write-LifecycleStatus 'RECOVERY_AUTHORITY_REQUIRED' 'scope=EXACT_BACKEND_ROLLBACK'
        return
    }
    if ($BackendOnly -and $Command -notin @('start', 'recover', 'autostart')) { throw 'BackendOnly is limited to start, recover and autostart' }
    if ($Command -ne 'doctor' -and ($ObservationFile -or $ProjectWorkspace -or $WakeRoot -or $Human)) { throw 'doctor options require doctor' }
    switch ($Command) {
        'install' { Invoke-InstallPreparation }
        'start' { Invoke-CanonicalRecovery -RequestedCommand 'start' }
        'recover' { Invoke-CanonicalRecovery -RequestedCommand 'recover' }
        'status' { Get-NonMutatingStatus }
        'diagnose' { Invoke-LayeredDiagnosis }
        'doctor' {
            $doctorPath = Resolve-TrustedBootstrapHelperPath -Path (Join-Path $PSScriptRoot 'scripts/catdesk-doctor.ps1') -FailureMessage 'doctor helper unavailable'
            . $doctorPath
            Invoke-CatDeskDoctor -ObservationFile $ObservationFile -ProjectWorkspace $ProjectWorkspace -WakeRoot $WakeRoot -Human:$Human
        }
        'stop' { Invoke-CatDeskOnlyStop }
        'handoff-backend-only' { Invoke-LifecycleBackendHandoff }
        'autostart' { Invoke-AutostartLifecycle }
        'wake' { Invoke-WakePolicyLifecycle }
        'promote' { Invoke-LifecycleReviewedPromotion }
    }
} catch {
    Write-LifecycleStatus 'ACTION_REQUIRED'
}

# The public lifecycle contract carries operational failure through bounded JSON
# states rather than the host process exit status. Normalize successful contract
# emission to zero so direct `powershell.exe -File catdesk.ps1 ...` callers do
# not mistake a caught lifecycle condition (or stale native LASTEXITCODE) for a
# transport/process failure.
exit 0
