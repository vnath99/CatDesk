[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$Workspace,
    [int]$InitialDelaySeconds = 20,
    [int]$MaximumAttempts = 8,
    [int]$InitialBackoffSeconds = 5,
    [int]$MaximumBackoffSeconds = 60,
    [int]$HealthPollSeconds = 60,
    [int]$FailureCooldownSeconds = 300,
    [int]$MaximumMonitorCycles = 0,
    [switch]$BackendOnly,
    [switch]$LoadOnly
)

$ErrorActionPreference = 'Stop'
$script:SupervisorSeams = @{}

function Invoke-SupervisorSeam {
    param([string]$Name, [object[]]$Arguments, [scriptblock]$Default)
    if ($script:SupervisorSeams.ContainsKey($Name)) { return & $script:SupervisorSeams[$Name] @Arguments }
    return & $Default @Arguments
}

function Get-SupervisorWorkspaceId {
    param([string]$Root, [switch]$Legacy)
    $identity = $Root
    if (-not $Legacy) {
        # Resolve-Path and Windows PowerShell's Get-Item retain caller casing.
        # Resolve one exact existing component at a time; do not case-fold
        # directory names or merge distinct case-sensitive siblings.
        $full = [IO.Path]::GetFullPath($Root)
        if (-not [IO.Directory]::Exists($full)) { throw 'supervisor workspace is not a directory' }
        $base = [IO.Path]::GetPathRoot($full)
        $identity = $base.ToUpperInvariant()
        foreach ($part in $full.Substring($base.Length).Split([char[]]'\/', [StringSplitOptions]::RemoveEmptyEntries)) {
            $matches = @([IO.Directory]::GetDirectories($identity, $part, [IO.SearchOption]::TopDirectoryOnly))
            if ($matches.Count -ne 1) { throw 'supervisor workspace spelling is unavailable' }
            $identity = $matches[0]
        }
    }
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        $digest = (($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($identity)) | ForEach-Object { $_.ToString('x2') }) -join '')
        return $digest.Substring(0, 16)
    } finally {
        $sha.Dispose()
    }
}

function Acquire-SupervisorGuard {
    param([string]$Root)
    Invoke-SupervisorSeam -Name 'AcquireGuard' -Arguments @($Root) -Default {
        param($workspaceRoot)
        $held = [Collections.Generic.List[Threading.Mutex]]::new()
        try {
            # Keep the original input-spelling reservation for compatibility
            # with an existing monitor and its unchanged persistence record.
            $ids = @(Get-SupervisorWorkspaceId $workspaceRoot; Get-SupervisorWorkspaceId $workspaceRoot -Legacy) | Select-Object -Unique
            foreach ($id in $ids) {
                $created = $false
                $mutex = [Threading.Mutex]::new($true, "Local\CatDesk.Autostart.$id", [ref]$created)
                if (-not $created) {
                    $mutex.Dispose()
                    foreach ($owned in $held) { $owned.ReleaseMutex(); $owned.Dispose() }
                    return [pscustomobject]@{ Acquired = $false; Handle = $null; CompatibilityHandle = $null }
                }
                $held.Add($mutex)
            }
            return [pscustomobject]@{ Acquired = $true; Handle = $held[0]; CompatibilityHandle = if ($held.Count -gt 1) { $held[1] } else { $null } }
        } catch {
            foreach ($owned in $held) { try { $owned.ReleaseMutex() } catch {}; $owned.Dispose() }
            throw
        }
    }
}

function Release-SupervisorGuard {
    param($Guard)
    if ($null -eq $Guard -or $null -eq $Guard.Handle) { return }
    $handles = @($Guard.Handle)
    if ($Guard.PSObject.Properties['CompatibilityHandle'] -and $null -ne $Guard.CompatibilityHandle) { $handles += $Guard.CompatibilityHandle }
    foreach ($handle in $handles) {
        try { $handle.ReleaseMutex() } catch {}
        $handle.Dispose()
    }
}

function Resolve-TrustedLifecycleFacadePath {
    param([string]$Root)
    $expected = [System.IO.Path]::GetFullPath((Join-Path $Root 'catdesk.ps1'))
    $item = Get-Item -LiteralPath $expected -Force -ErrorAction Stop
    if ($item -isnot [System.IO.FileInfo]) { throw 'public lifecycle facade is not a regular file' }
    if (($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) { throw 'public lifecycle facade cannot be a reparse point' }
    $observed = [System.IO.Path]::GetFullPath($item.FullName)
    if (-not [string]::Equals($observed, $expected, [System.StringComparison]::OrdinalIgnoreCase)) {
        throw 'public lifecycle facade identity mismatch'
    }
    return $observed
}

function Get-SupervisorRecoveryGateClass {
    param([string]$Detail)
    # The public facade emits only fixed, redacted gate codes. Match the whole
    # field so an absent, malformed, or future gate cannot be mistaken for an
    # externally owned runtime failure.
    $runtimeGates = @(
        'gate=RUNTIME_CLIENT_UNAVAILABLE', 'gate=RUNTIME_STATUS_TIMEOUT',
        'gate=RUNTIME_STATUS_OVERSIZED', 'gate=RUNTIME_STATUS_COMMAND_FAILED',
        'gate=RUNTIME_STATUS_INVALID', 'gate=RUNTIME_STATUS_UNAVAILABLE',
        'gate=RUNTIME_STATUS_NOT_READY', 'gate=RUNTIME_STATUS_TRANSIENT',
        'gate=RUNTIME_HEALTH_REFERENCE_INVALID', 'gate=RUNTIME_HEALTHZ_UNAVAILABLE',
        'gate=RUNTIME_HEALTHZ_FAILED', 'gate=RUNTIME_READYZ_UNAVAILABLE',
        'gate=RUNTIME_READYZ_FAILED', 'gate=RUNTIME_MCP_AUTH_REQUIRED',
        'gate=RUNTIME_MCP_PROBE_TIMED_OUT', 'gate=RUNTIME_MCP_PROBE_UNVERIFIED'
    )
    $localGates = @(
        'gate=LOCAL_MCP_PENDING', 'gate=LOCAL_MCP_LISTENER_MISSING',
        'gate=LOCAL_MCP_LISTENER_IDENTITY_MISMATCH',
        'gate=LOCAL_MCP_LAUNCHED_PROCESS_MISMATCH', 'gate=LOCAL_MCP_LAUNCHED_PROCESS_EXITED',
        'gate=LOCAL_MCP_RESPONSE_TIMEOUT', 'gate=LOCAL_MCP_RESPONSE_UNAVAILABLE',
        'gate=LOCAL_MCP_RESPONSE_INVALID', 'gate=LOCAL_MCP_PROTOCOL_UNREADY'
    )
    if ($runtimeGates -ccontains $Detail) { return 'EXTERNAL_RUNTIME_VERIFICATION_FAILED' }
    if ($localGates -ccontains $Detail) { return 'LOCAL_MCP_VERIFICATION_FAILED' }
    return 'ACTION_REQUIRED'
}

function Invoke-PublicLifecycle {
    param([string]$Root, [ValidateSet('status', 'recover')][string]$Action, [switch]$BackendOnly)
    Invoke-SupervisorSeam -Name 'Lifecycle' -Arguments @($Root, $Action, [bool]$BackendOnly) -Default {
        param($workspaceRoot, $command, $localOnly)
        $facade = Resolve-TrustedLifecycleFacadePath -Root $workspaceRoot
        $publicCommand = if($localOnly -and $command -ceq 'status'){'diagnose'}else{$command}
        $options=@{Workspace=$workspaceRoot}
        if ($localOnly -and $command -ceq 'recover') {
            $options.BackendOnly = $true
            $options.RollbackFailedPromotion = $true
        }
        $raw = @(& $facade $publicCommand @options)
        $text = [string]::Join("`n", [string[]]$raw)
        if ($text.Length -gt 4096) { return 'ACTION_REQUIRED' }
        try {
            $parsed = $text | ConvertFrom-Json -ErrorAction Stop
            if ($null -eq $parsed -or $parsed -is [array]) { return 'ACTION_REQUIRED' }
            if ($parsed.command -isnot [string] -or $parsed.command -cne $publicCommand) { return 'ACTION_REQUIRED' }
            if ($parsed.state -isnot [string]) { return 'ACTION_REQUIRED' }
            if($localOnly -and $command -ceq 'status'){
                # Public diagnose is bounded and read-only. Do not restart a
                # healthy backend for Wake or external-owner degradation.
                if($parsed.layers -isnot [array]){return 'ACTION_REQUIRED'}
                if ($parsed.primaryLayer -ceq 'RECOVERY_AUTHORITY') {
                    $authority = @($parsed.layers | Where-Object layer -CEQ 'RECOVERY_AUTHORITY')
                    if ($parsed.state -ceq 'DEGRADED' -and $parsed.nextAction -ceq 'NONE' -and
                        $authority.Count -eq 1 -and $authority[0].state -ceq 'DEGRADED' -and
                        $authority[0].gate -ceq 'RELEASE_LIFECYCLE_BUSY') { return 'RELEASE_LIFECYCLE_BUSY' }
                    return 'ACTION_REQUIRED'
                }
                if ($parsed.state -ceq 'RECOVERY_AVAILABLE') {
                    # The facade stops diagnosis at the canonical pair when it
                    # independently verifies a reviewed recovery slot. Send
                    # this exact result to the same lease-protected engine.
                    $release = @($parsed.layers | Where-Object layer -CEQ 'CANONICAL_RELEASE')
                    $authority = @($parsed.layers | Where-Object layer -CEQ 'RECOVERY_AUTHORITY')
                    $unexpected = @($parsed.layers | Where-Object { $_.layer -cnotin @(
                        'LIFECYCLE_ENGINE', 'CANONICAL_RELEASE', 'RECOVERY_AUTHORITY', 'CODEX_CLI'
                    ) })
                    if ($parsed.primaryLayer -ceq 'CANONICAL_RELEASE' -and $parsed.nextAction -ceq 'RUN_RECOVER' -and
                        $release.Count -eq 1 -and $release[0].state -ceq 'FAILED' -and $release[0].gate -cin @(
                            'CANONICAL_BINARY_MISSING', 'CANONICAL_FINGERPRINT_MISSING',
                            'CANONICAL_FINGERPRINT_INVALID', 'CANONICAL_HASH_MISMATCH'
                        ) -and $authority.Count -eq 1 -and $authority[0].state -ceq 'READY' -and
                        $authority[0].gate -ceq 'LAST_KNOWN_GOOD' -and $unexpected.Count -eq 0) {
                        return 'LOCAL_RELEASE_RECOVERY_PENDING'
                    }
                    return 'ACTION_REQUIRED'
                }
                foreach($id in @('CANONICAL_RELEASE','LOCAL_MCP_CONFIG','LOCAL_DAEMON','LOCAL_MCP_PROTOCOL')){
                    $matches=@($parsed.layers|Where-Object {$_.layer -ceq $id})
                    if($matches.Count -ne 1 -or $matches[0].state -isnot [string] -or $matches[0].gate -isnot [string]){return 'ACTION_REQUIRED'}
                }
                $release=@($parsed.layers|Where-Object layer -CEQ 'CANONICAL_RELEASE')[0]
                $config=@($parsed.layers|Where-Object layer -CEQ 'LOCAL_MCP_CONFIG')[0]
                $daemon=@($parsed.layers|Where-Object layer -CEQ 'LOCAL_DAEMON')[0]
                $protocol=@($parsed.layers|Where-Object layer -CEQ 'LOCAL_MCP_PROTOCOL')[0]
                if($release.state -cne 'READY' -or $config.state -cne 'READY'){return 'ACTION_REQUIRED'}
                if($daemon.state -ceq 'FAILED' -and $daemon.gate -ceq 'LOCAL_MCP_LISTENER_MISSING'){return 'LOCAL_DAEMON_PENDING'}
                if($daemon.state -ceq 'READY' -and $protocol.state -ceq 'READY'){return 'READY'}
                return 'ACTION_REQUIRED'
            }
            $state = $parsed.state
            if($localOnly -and $command -ceq 'recover' -and $state -ceq 'LOCAL_BACKEND_READY'){return 'CONNECTED_VERIFIED'}
            if ($state -ceq 'RELEASE_LIFECYCLE_BUSY') {
                if ($parsed.detail -isnot [string] -or $parsed.detail -cne 'gate=RELEASE_LIFECYCLE_BUSY') { return 'ACTION_REQUIRED' }
                return $state
            }
            if ($command -eq 'recover' -and $state -ceq 'TRANSPORT_VERIFICATION_FAILED') {
                if ($parsed.detail -isnot [string]) { return 'ACTION_REQUIRED' }
                return Get-SupervisorRecoveryGateClass -Detail $parsed.detail
            }
            if ($state -ceq 'CORE_CONNECTED_WAKE_PENDING') {
                if ($parsed.detail -isnot [string] -or $parsed.detail -cne 'gate=WAKE_RUNTIME_NOT_READY') { return 'ACTION_REQUIRED' }
                return $state
            }
            if (@('READY', 'LOCAL_READY_EXTERNAL_RUNTIME_PENDING', 'LOCAL_DAEMON_PENDING',
                'CONNECTED_VERIFIED', 'ACTION_REQUIRED', 'STATUS_UNAVAILABLE') -ccontains $state) {
                return $state
            }
        } catch {}
        return 'ACTION_REQUIRED'
    }
}

function Wait-SupervisorDelay {
    param([int]$Seconds)
    Invoke-SupervisorSeam -Name 'Sleep' -Arguments @($Seconds) -Default { param($delay) Start-Sleep -Seconds $delay }
}

function Write-SupervisorState {
    param([string]$State)
    # Fixed local state only: it intentionally omits workspace path and raw
    # lifecycle output.
    [pscustomobject]@{ supervisor = 'catdesk'; state = $State } | ConvertTo-Json -Compress
}

function Invoke-RecoveryBurst {
    param([string]$Root, [int]$Attempts, [int]$InitialBackoff, [int]$MaximumBackoff, [switch]$BackendOnly)
    $backoff = $InitialBackoff
    for ($attempt = 1; $attempt -le $Attempts; $attempt++) {
        $recovery = Invoke-PublicLifecycle -Root $Root -Action recover -BackendOnly:$BackendOnly
        if ($recovery -in @('CONNECTED_VERIFIED', 'CORE_CONNECTED_WAKE_PENDING', 'EXTERNAL_RUNTIME_VERIFICATION_FAILED',
            'LOCAL_MCP_VERIFICATION_FAILED', 'RELEASE_LIFECYCLE_BUSY', 'ACTION_REQUIRED')) { return $recovery }
        if ($attempt -lt $Attempts) {
            Wait-SupervisorDelay -Seconds $backoff
            $backoff = [Math]::Min($MaximumBackoff, $backoff * 2)
        }
    }
    return 'ACTION_REQUIRED'
}

function Invoke-CatDeskAutostartSupervisor {
    param(
        [int]$InitialDelaySeconds = 20,
        [int]$MaximumAttempts = 8,
        [int]$InitialBackoffSeconds = 5,
        [int]$MaximumBackoffSeconds = 60,
        [int]$HealthPollSeconds = 60,
        [int]$FailureCooldownSeconds = 300,
        [int]$MaximumMonitorCycles = 0,
        [switch]$BackendOnly
    )
    if ($InitialDelaySeconds -lt 0 -or $InitialDelaySeconds -gt 300 -or $MaximumAttempts -lt 1 -or $MaximumAttempts -gt 16 -or $InitialBackoffSeconds -lt 1 -or $MaximumBackoffSeconds -lt $InitialBackoffSeconds -or $MaximumBackoffSeconds -gt 300 -or $HealthPollSeconds -lt 15 -or $HealthPollSeconds -gt 3600 -or $FailureCooldownSeconds -lt 30 -or $FailureCooldownSeconds -gt 900 -or $MaximumMonitorCycles -lt 0 -or $MaximumMonitorCycles -gt 100000) {
        throw 'supervisor retry configuration is invalid'
    }
    $root = (Resolve-Path -LiteralPath $Workspace -ErrorAction Stop).Path
    $guard = Acquire-SupervisorGuard -Root $root
    if (-not $guard.Acquired) { Write-SupervisorState 'SUPERVISOR_ALREADY_RUNNING'; return }
    try {
        if ($InitialDelaySeconds -gt 0) { Wait-SupervisorDelay -Seconds $InitialDelaySeconds }
        $cycles = 0
        while ($MaximumMonitorCycles -eq 0 -or $cycles -lt $MaximumMonitorCycles) {
            $status = Invoke-PublicLifecycle -Root $root -Action status -BackendOnly:$BackendOnly
            if ($status -eq 'READY') {
                Write-SupervisorState 'READY'
                $cycles++
                if ($MaximumMonitorCycles -eq 0 -or $cycles -lt $MaximumMonitorCycles) { Wait-SupervisorDelay -Seconds $HealthPollSeconds }
                continue
            }
            if ($status -eq 'CORE_CONNECTED_WAKE_PENDING') {
                # Core health is already proven by the public facade. Wake is a
                # separate degraded layer; wait for an owner-driven change.
                Write-SupervisorState 'WAKE_PENDING'
                $cycles++
                if ($MaximumMonitorCycles -eq 0 -or $cycles -lt $MaximumMonitorCycles) { Wait-SupervisorDelay -Seconds $HealthPollSeconds }
                continue
            }
            if ($BackendOnly -and $status -cnotin @('LOCAL_DAEMON_PENDING', 'LOCAL_RELEASE_RECOVERY_PENDING', 'RELEASE_LIFECYCLE_BUSY')) {
                # A missing listener or reviewed pair recovery can use the
                # narrow engine. Unproven release, auth and owner failures
                # remain degraded until independent evidence changes.
                Write-SupervisorState 'DEGRADED'
                $cycles++
                if($MaximumMonitorCycles -eq 0 -or $cycles -lt $MaximumMonitorCycles){Wait-SupervisorDelay -Seconds $FailureCooldownSeconds}
                continue
            }
            # The public recovery facade owns canonical release validation. This
            # supervisor never compiles, provisions, or assumes ownership of
            # an externally started runtime.
            $recovery = if ($status -ceq 'RELEASE_LIFECYCLE_BUSY') { $status } else {
                Invoke-RecoveryBurst -Root $root -Attempts $MaximumAttempts -InitialBackoff $InitialBackoffSeconds -MaximumBackoff $MaximumBackoffSeconds -BackendOnly:$BackendOnly
            }
            if ($recovery -eq 'RELEASE_LIFECYCLE_BUSY') {
                # Yield to the owner and recheck the listener before another
                # recovery. No recovery burst runs while the lease is held.
                Write-SupervisorState 'RELEASE_LIFECYCLE_BUSY'
                $cycles++
                if ($MaximumMonitorCycles -eq 0 -or $cycles -lt $MaximumMonitorCycles) {
                    Wait-SupervisorDelay -Seconds ([Math]::Min($InitialBackoffSeconds, $HealthPollSeconds))
                }
                continue
            }
            if ($recovery -eq 'CONNECTED_VERIFIED') {
                Write-SupervisorState 'RECOVERED'
                $cycles++
                if ($MaximumMonitorCycles -eq 0 -or $cycles -lt $MaximumMonitorCycles) { Wait-SupervisorDelay -Seconds $HealthPollSeconds }
                continue
            }
            if ($recovery -eq 'CORE_CONNECTED_WAKE_PENDING') {
                Write-SupervisorState 'WAKE_PENDING'
                $cycles++
                if ($MaximumMonitorCycles -eq 0 -or $cycles -lt $MaximumMonitorCycles) { Wait-SupervisorDelay -Seconds $HealthPollSeconds }
                continue
            }
            if ($recovery -eq 'EXTERNAL_RUNTIME_VERIFICATION_FAILED') {
                # The local daemon remains healthy and owns no external runtime.
                # Wait for the official runtime's own recovery loop before the next
                # public status probe; do not create a local restart/recovery storm.
                Write-SupervisorState 'EXTERNAL_RUNTIME_PENDING'
                $cycles++
                if ($MaximumMonitorCycles -eq 0 -or $cycles -lt $MaximumMonitorCycles) { Wait-SupervisorDelay -Seconds $HealthPollSeconds }
                continue
            }
            Write-SupervisorState 'DEGRADED'
            $cycles++
            if ($MaximumMonitorCycles -eq 0 -or $cycles -lt $MaximumMonitorCycles) { Wait-SupervisorDelay -Seconds $FailureCooldownSeconds }
        }
        Write-SupervisorState 'MONITORING_COMPLETE'
    } finally {
        Release-SupervisorGuard -Guard $guard
    }
}

if (-not $LoadOnly) {
    Invoke-CatDeskAutostartSupervisor -InitialDelaySeconds $InitialDelaySeconds -MaximumAttempts $MaximumAttempts -InitialBackoffSeconds $InitialBackoffSeconds -MaximumBackoffSeconds $MaximumBackoffSeconds -HealthPollSeconds $HealthPollSeconds -FailureCooldownSeconds $FailureCooldownSeconds -MaximumMonitorCycles $MaximumMonitorCycles -BackendOnly:$BackendOnly
}
