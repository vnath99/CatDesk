param(
    [ValidateSet("managed_ephemeral_ngrok", "external_tunnel", "openai_secure_tunnel")]
    [string]$TransportMode = "openai_secure_tunnel",
    [ValidateSet("plan", "install", "configure", "connect", "start_all", "status", "repair", "migrate", "stop", "rollback", "reconnect")]
    [string]$Mode = "plan",
    [switch]$Plan,
    [switch]$InstallClient,
    [switch]$ConfigureCatDesk,
    [switch]$ConnectRuntime,
    [switch]$StartAll,
    [switch]$Status,
    [switch]$Repair,
    [switch]$MigrateOfficialRuntime,
    [switch]$PreserveExistingMigrationBackup,
    [switch]$StopRuntime,
    [switch]$RollbackClient,
    [switch]$ForwardLocalMcpBearer,
    [string]$TunnelClientPath = "",
    [string]$ProfileName = "catdesk-local",
    [string]$RuntimeAlias = "catdesk-local",
    [string]$TunnelId = "",
    [string]$LocalMcpUrlPlaceholder = "http://127.0.0.1:<port>/<persistent-route>/mcp",
    [string]$ConfigPath = "",
    [ValidateRange(1, 30)][int]$RuntimeCommandTimeoutSeconds = 15,
    [string]$ReconnectWorkspace,
    [string]$ExpectedBackendSha256,
    [string]$ExpectedTunnelClientSha256,
    [int]$ExpectedRuntimeOwnerPid,
    [string]$ExpectedRuntimeOwnerCreatedUtc,
    [switch]$ExecuteReconnect,
    [switch]$RecoverStoppedSameAlias,
    [string]$ExpectedReconnectResultSha256 = '',
    [string]$ScheduledOwnerPacketPath = '',
    [string]$ScheduledOwnerPacketSha256 = '',
    [switch]$LegacyDirectManaged
)

$ErrorActionPreference = "Stop"
$script:SecureMcpControllerScriptPath = $PSCommandPath

if ($Mode -eq 'reconnect' -and ($Plan -or $InstallClient -or $ConfigureCatDesk -or $ConnectRuntime -or
    $StartAll -or $Status -or $Repair -or $MigrateOfficialRuntime -or $StopRuntime -or $RollbackClient)) {
    '{"mode":"reconnect","state":"SECURE_MCP_RECONNECT_ARGUMENTS_CONFLICT","webDiscoveryVerified":false}'
    return
}
if ($Plan) { $Mode = "plan" }
if ($InstallClient) { $Mode = "install" }
if ($ConfigureCatDesk) { $Mode = "configure" }
if ($ConnectRuntime) { $Mode = "connect" }
if ($StartAll) { $Mode = "start_all" }
if ($Status) { $Mode = "status" }
if ($Repair) { $Mode = "repair" }
if ($MigrateOfficialRuntime) { $Mode = "migrate" }
if ($StopRuntime) { $Mode = "stop" }
if ($RollbackClient) { $Mode = "rollback" }

$lifecycleEngine = Join-Path $PSScriptRoot 'start-catdesk-stack.ps1'
$UserProfile = [Environment]::GetFolderPath("UserProfile")
if (-not $ConfigPath) {
    $ConfigPath = Join-Path $UserProfile ".catdesk\config.toml"
}

function Redact-UserPath {
    param([string]$Path)
    if (-not $Path) { return $null }
    return $Path.Replace($UserProfile, "%USERPROFILE%")
}

function Redacted-String {
    param([string]$Value)
    if ([string]::IsNullOrWhiteSpace($Value)) { return $null }
    return "<redacted>"
}

function Find-TunnelClient {
    param([string]$ExplicitPath)
    $candidates = New-Object System.Collections.Generic.List[string]
    if ($ExplicitPath) { $candidates.Add($ExplicitPath) }
    $cmd = Get-Command "tunnel-client" -ErrorAction SilentlyContinue
    if ($null -ne $cmd) { $candidates.Add($cmd.Source) }
    $candidates.Add((Join-Path $UserProfile ".catdesk\tools\tunnel-client\current\tunnel-client.exe"))
    $candidates.Add((Join-Path $UserProfile ".catdesk\tools\tunnel-client\tunnel-client.exe"))
    foreach ($candidate in ($candidates | Select-Object -Unique)) {
        if ($candidate -and (Test-Path -LiteralPath $candidate -PathType Leaf)) { return $candidate }
    }
    return $null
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
    # Lifecycle also loads a bounded runner, with a different overload set.
    # Scope this existing runner to Secure MCP so load order cannot discard
    # child-only authentication forwarding or change lifecycle behavior.
    if ("CatDesk.SecureMcp.BoundedNativeProcess" -as [type]) { return }
    Add-Type -TypeDefinition @'
using System;
using System.Diagnostics;
using System.IO;
using System.Text;
using System.Threading.Tasks;
namespace CatDesk.SecureMcp {
    public sealed class BoundedNativeResult { public string Stdout; public string Stderr; public bool Overflow; public bool TimedOut; public bool TerminationFailed; public bool OutputDrainTimedOut; public int ExitCode; }
    internal sealed class BoundedCapture { internal string Text; internal bool Overflow; }
    public static class BoundedNativeProcess {
        private static BoundedCapture Read(StreamReader reader, int maximum) {
            var text = new StringBuilder(); var buffer = new char[4096]; var total = 0; var overflow = false; int read;
            while ((read = reader.Read(buffer, 0, buffer.Length)) > 0) {
                total += Encoding.UTF8.GetByteCount(buffer, 0, read);
                if (total > maximum) { overflow = true; continue; }
                text.Append(buffer, 0, read);
            }
            return new BoundedCapture { Text = text.ToString(), Overflow = overflow };
        }
        public static BoundedNativeResult Run(string fileName, string arguments, int timeoutMilliseconds, int maximumOutputBytes) {
            return Run(fileName, arguments, timeoutMilliseconds, maximumOutputBytes, null);
        }
        public static BoundedNativeResult Run(string fileName, string arguments, int timeoutMilliseconds, int maximumOutputBytes, string mcpAuthorization) {
            var start = new ProcessStartInfo(fileName, arguments) { UseShellExecute = false, CreateNoWindow = true, RedirectStandardInput = true, RedirectStandardOutput = true, RedirectStandardError = true };
            if (mcpAuthorization != null) {
                start.EnvironmentVariables["CATDESK_TUNNEL_MCP_AUTHORIZATION"] = mcpAuthorization;
                start.EnvironmentVariables["MCP_EXTRA_HEADERS"] = "Authorization: env:CATDESK_TUNNEL_MCP_AUTHORIZATION";
                start.EnvironmentVariables["MCP_DISCOVERY_EXTRA_HEADERS"] = "Authorization: env:CATDESK_TUNNEL_MCP_AUTHORIZATION";
            }
            using (var process = Process.Start(start)) {
                if (process == null) throw new InvalidOperationException("tunnel-client command did not start");
                process.StandardInput.Close();
                var stdout = Task.Factory.StartNew(() => Read(process.StandardOutput, maximumOutputBytes));
                var stderr = Task.Factory.StartNew(() => Read(process.StandardError, maximumOutputBytes));
                var timedOut = !process.WaitForExit(timeoutMilliseconds);
                if (timedOut) {
                    try { process.Kill(); } catch (InvalidOperationException) {}
                    if (!process.WaitForExit(2000)) {
                        return new BoundedNativeResult { TimedOut = true, TerminationFailed = true, ExitCode = -1, Stdout = "", Stderr = "" };
                    }
                    // A wrapper can exit while a descendant still owns the
                    // redirected pipe handles. Never turn the bounded timeout
                    // into an unbounded stdout/stderr drain after termination.
                    return new BoundedNativeResult { TimedOut = true, TerminationFailed = false, ExitCode = process.ExitCode, Stdout = "", Stderr = "" };
                }
                // A descendant can retain inherited redirected handles after an
                // on-time wrapper exit. Keep that capture drain bounded too and
                // fail closed rather than accepting incomplete command output.
                if (!Task.WaitAll(new Task[] { stdout, stderr }, 2000)) {
                    return new BoundedNativeResult { TimedOut = false, TerminationFailed = false, OutputDrainTimedOut = true, ExitCode = process.ExitCode, Stdout = "", Stderr = "" };
                }
                return new BoundedNativeResult { Stdout = stdout.Result.Text, Stderr = stderr.Result.Text, Overflow = stdout.Result.Overflow || stderr.Result.Overflow, TimedOut = false, TerminationFailed = false, OutputDrainTimedOut = false, ExitCode = process.ExitCode };
            }
        }
    }
}
'@
}

function Invoke-BoundedTunnelClient {
    param([string]$Path, [string[]]$CommandArgs, [int]$TimeoutSeconds, [int]$MaxOutputBytes = 65536, [string]$McpAuthorization = '', [switch]$ReturnNativeReceipt)
    if (-not $Path -or -not (Test-Path -LiteralPath $Path -PathType Leaf)) { throw "tunnel-client is not installed" }
    if ($TimeoutSeconds -lt 1 -or $TimeoutSeconds -gt 30 -or $MaxOutputBytes -lt 1 -or $MaxOutputBytes -gt 1048576) {
        throw "bounded tunnel-client invocation is invalid"
    }
    Initialize-BoundedNativeProcessType
    $commandLine = [string]::Join(" ", @($CommandArgs | ForEach-Object { ConvertTo-NativeCommandLineArgument -Value $_ }))
    $result = if ([string]::IsNullOrEmpty($McpAuthorization)) {
        [CatDesk.SecureMcp.BoundedNativeProcess]::Run($Path, $commandLine, $TimeoutSeconds * 1000, $MaxOutputBytes)
    } else {
        [CatDesk.SecureMcp.BoundedNativeProcess]::Run($Path, $commandLine, $TimeoutSeconds * 1000, $MaxOutputBytes, $McpAuthorization)
    }
    if ($ReturnNativeReceipt) {
        # Internal reconnect caller retains bounded evidence before deciding
        # whether an outcome is known. Never throw away native exit facts.
        return [pscustomobject]@{
            ExitCode=[int]$result.ExitCode; TimedOut=[bool]$result.TimedOut
            TerminationFailed=[bool]$result.TerminationFailed; OutputDrainTimedOut=[bool]$result.OutputDrainTimedOut
            Overflow=[bool]$result.Overflow; Stdout=[string]$result.Stdout; Stderr=[string]$result.Stderr
        }
    }
    if ($result.TimedOut) {
        if ($result.TerminationFailed) { throw "tunnel-client command exceeded bounded timeout and did not terminate" }
        throw "tunnel-client command exceeded bounded timeout and was killed"
    }
    if ($result.OutputDrainTimedOut) { throw "tunnel-client command output drain exceeded bounded timeout" }
    if ($result.Overflow) { throw "tunnel-client command output exceeded bounded capture" }
    if ($result.ExitCode -ne 0) { throw "tunnel-client command failed" }
    return [pscustomobject]@{ Stdout = $result.Stdout; Stderr = $result.Stderr }
}

function Get-TunnelClientOutput {
    param([string]$Path, [string[]]$CommandArgs, [int]$MaxLines = 30)
    if (-not $Path) {
        return [pscustomobject]@{ State = "CLIENT_UNAVAILABLE"; Output = $null }
    }
    try {
        $output = ((Invoke-BoundedTunnelClient -Path $Path -CommandArgs $CommandArgs -TimeoutSeconds $RuntimeCommandTimeoutSeconds).Stdout -split "`r?`n" | Select-Object -First $MaxLines) -join "`n"
        if ([string]::IsNullOrWhiteSpace($output)) {
            return [pscustomobject]@{ State = "EMPTY_OUTPUT"; Output = $null }
        }
        return [pscustomobject]@{ State = "AVAILABLE"; Output = $output }
    } catch {
        # Keep native error output out of the operator record. The fixed state
        # makes a connector-session failure observable without disclosing the
        # command arguments, endpoint, credentials, or provider text.
        return [pscustomobject]@{ State = "COMMAND_FAILED"; Output = $null }
    }
}

function Client-Output {
    param([string]$Path, [string[]]$CommandArgs, [int]$MaxLines = 30)
    return (Get-TunnelClientOutput -Path $Path -CommandArgs $CommandArgs -MaxLines $MaxLines).Output
}

function Supports-RuntimeSurface {
    param([string]$Path)
    $runtimeHelp = Client-Output -Path $Path -CommandArgs @("runtimes", "--help")
    $connectHelp = Client-Output -Path $Path -CommandArgs @("runtimes", "connect", "--help")
    $statusHelp = Client-Output -Path $Path -CommandArgs @("runtimes", "status", "--help")
    [pscustomobject][ordered]@{
        RuntimeConnect = ($runtimeHelp -match "connect" -and $connectHelp -match "--mcp-server-url")
        RuntimeStatusJson = ($runtimeHelp -match "--json" -or $statusHelp -match "--json")
        RuntimeStop = ($runtimeHelp -match "stop")
        RuntimeRemove = ($runtimeHelp -match "rm")
    }
}

function Read-CatDeskMcpConfig {
    param([string]$Path)
    # Route is intentionally retained in memory for the connect command.  Redaction
    # happens only when producing the final operator-facing object below.
    $result = [ordered]@{ BindHost = "127.0.0.1"; Port = 3200; Route = $null; Found = $false }
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { return [pscustomobject]$result }
    $result.Found = $true
    $section = ""
    foreach ($line in (Get-Content -LiteralPath $Path -ErrorAction SilentlyContinue)) {
        $trimmed = $line.Trim()
        if ($trimmed -match '^\[(.+)\]$') { $section = $Matches[1]; continue }
        if ($section -eq "mcp" -and $trimmed -match '^bind_host\s*=\s*"([^"]+)"') { $result.BindHost = $Matches[1] }
        if ($section -eq "mcp" -and $trimmed -match '^port\s*=\s*(\d+)') { $result.Port = [int]$Matches[1] }
        if ($section -eq "mcp" -and $trimmed -match '^route_id\s*=\s*"([^"]+)"') { $result.Route = $Matches[1] }
    }
    [pscustomobject]$result
}

function Test-SafeRuntimeRoute {
    param([string]$Route)
    if ([string]::IsNullOrWhiteSpace($Route)) { return $false }

    # Decode a bounded number of times so presentation markers cannot be smuggled
    # back through URL encoding.  A real route is restricted to the conservative
    # CatDesk route alphabet and therefore never needs percent encoding.
    $decoded = $Route.Trim()
    for ($i = 0; $i -lt 4; $i++) {
        try { $next = [Uri]::UnescapeDataString($decoded) } catch { return $false }
        if ($next -eq $decoded) { break }
        $decoded = $next
    }
    $lower = $decoded.ToLowerInvariant()
    if ($lower -match '<redacted>|<persistent-route>|placeholder|redacted') { return $false }
    return $decoded -match '^[A-Za-z0-9_-]{24,96}$'
}

function Get-LocalMcpRuntimeUrl {
    param($McpConfig)
    if (-not $McpConfig.Found -or -not (Test-SafeRuntimeRoute -Route $McpConfig.Route)) {
        throw "configured MCP route is missing or invalid; refusing runtime connect"
    }
    if ($McpConfig.BindHost -notin @("127.0.0.1", "localhost", "::1")) {
        throw "configured MCP bind host is not loopback; refusing runtime connect"
    }
    if ($McpConfig.Port -lt 1 -or $McpConfig.Port -gt 65535) {
        throw "configured MCP port is invalid; refusing runtime connect"
    }
    $authorityHost = if ($McpConfig.BindHost -eq "::1") { "[$($McpConfig.BindHost)]" } else { $McpConfig.BindHost }
    return "http://$authorityHost`:$($McpConfig.Port)/$($McpConfig.Route)/mcp"
}

function Migrate-LegacyOfficialRuntimeConfig {
    param([string]$Path, [switch]$PreserveExistingBackup)
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "existing CatDesk config is required for explicit migration"
    }
    $text = [IO.File]::ReadAllText($Path)
    if ($text.Length -gt 1048576) { throw "CatDesk config is too large for safe migration" }
    $lines = [regex]::Split($text, "`r?`n")
    $sections = @()
    for ($index = 0; $index -lt $lines.Count; $index++) {
        $trimmed = $lines[$index].Trim()
        if ($trimmed.StartsWith("[") -and $trimmed -notmatch '^\[[A-Za-z0-9_.-]+\]\s*(#.*)?$') {
            throw "CatDesk config is malformed; refusing migration"
        }
        if ($trimmed -match '^\[([A-Za-z0-9_.-]+)\]\s*(?:#.*)?$') {
            $sections += [pscustomobject]@{ Name = $Matches[1]; Start = $index }
        }
    }
    $tunnelSections = @($sections | Where-Object Name -eq "tunnel")
    $openaiSections = @($sections | Where-Object Name -eq "openai_tunnel")
    if ($tunnelSections.Count -ne 1 -or $openaiSections.Count -ne 1) {
        throw "CatDesk config has missing or ambiguous tunnel sections; refusing migration"
    }
    $tunnel = $tunnelSections[0]
    $tunnelEnd = @($sections | Where-Object Start -gt $tunnel.Start | Select-Object -First 1).Start
    if ($null -eq $tunnelEnd) { $tunnelEnd = $lines.Count }
    $modeMatches = @()
    for ($index = $tunnel.Start + 1; $index -lt $tunnelEnd; $index++) {
        if ($lines[$index].Trim() -match '^mode\s*=\s*"([^"]+)"\s*(?:#.*)?$') { $modeMatches += $Matches[1] }
    }
    if ($modeMatches.Count -ne 1 -or $modeMatches[0] -ne "openai_secure_tunnel") {
        throw "CatDesk config is not an unambiguous openai_secure_tunnel configuration"
    }
    $openai = $openaiSections[0]
    $openaiEnd = @($sections | Where-Object Start -gt $openai.Start | Select-Object -First 1).Start
    if ($null -eq $openaiEnd) { $openaiEnd = $lines.Count }
    $processModeLines = @()
    for ($index = $openai.Start + 1; $index -lt $openaiEnd; $index++) {
        if ($lines[$index].Trim() -match '^process_mode\s*=\s*"([^"]+)"\s*(?:#.*)?$') {
            $processModeLines += [pscustomobject]@{ Index = $index; Value = $Matches[1] }
        }
    }
    if ($processModeLines.Count -ne 1) {
        throw "CatDesk config has missing or ambiguous process_mode; refusing migration"
    }
    $processMode = $processModeLines[0]
    if ($processMode.Value -eq "official_runtime") { return "already official_runtime; no config change" }
    if ($processMode.Value -ne "external_foreground") {
        throw "process_mode is not the supported legacy external_foreground value; refusing migration"
    }
    # Preserve every unrelated line, including comments. This only replaces the
    # exact legacy value in the one validated openai_tunnel section.
    $lines[$processMode.Index] = [regex]::Replace(
        $lines[$processMode.Index],
        '^(\s*process_mode\s*=\s*")external_foreground(")',
        '$1official_runtime$2'
    )
    $newline = if ($text.Contains("`r`n")) { "`r`n" } else { "`n" }
    $updated = [string]::Join($newline, $lines)
    $backup = "$Path.pre-t0051-official-runtime.bak"
    $existingBackup = Test-Path -LiteralPath $backup -PathType Leaf
    if ($existingBackup -and -not $PreserveExistingBackup) {
        throw "recoverable migration backup already exists; refusing to overwrite it"
    }
    $temporary = "$Path.t0051-migration.tmp"
    $replacementBackup = if ($existingBackup) { "$Path.t0051-stale-writer.tmp.bak" } else { $backup }
    if (Test-Path -LiteralPath $replacementBackup -PathType Leaf) {
        throw "migration recovery state is ambiguous; refusing migration"
    }
    try {
        [IO.File]::WriteAllText($temporary, $updated, [Text.UTF8Encoding]::new($false))
        [IO.File]::Replace($temporary, $Path, $replacementBackup)
    } finally {
        if (Test-Path -LiteralPath $temporary -PathType Leaf) {
            Remove-Item -LiteralPath $temporary -Force -ErrorAction SilentlyContinue
        }
        if ($existingBackup -and (Test-Path -LiteralPath $replacementBackup -PathType Leaf)) {
            Remove-Item -LiteralPath $replacementBackup -Force -ErrorAction SilentlyContinue
        }
    }
    if ($existingBackup) {
        return "migrated legacy process mode to official_runtime; existing recoverable backup preserved"
    }
    return "migrated legacy process mode to official_runtime; recoverable backup created"
}

function Configure-CatDesk {
    $dir = Split-Path -Parent $ConfigPath
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $processMode = if ($LegacyDirectManaged) { "legacy_direct_managed" } else { "official_runtime" }
    $snippet = @"

[tunnel]
mode = "openai_secure_tunnel"
manage_process = false

[openai_tunnel]
profile_name = "$ProfileName"
runtime_alias = "$RuntimeAlias"
process_mode = "$processMode"
auto_connect = true
auto_recover = true
health_poll_seconds = 5
failure_threshold = 3
recovery_cooldown_seconds = 60
keep_runtime_on_catdesk_exit = true
"@
    if (Test-Path -LiteralPath $ConfigPath -PathType Leaf) {
        $existing = Get-Content -LiteralPath $ConfigPath -Raw
        if ($existing -match '\[openai_tunnel\]') {
            return "config already contains [openai_tunnel]; no automatic rewrite performed"
        }
        Add-Content -LiteralPath $ConfigPath -Value $snippet
    } else {
        Set-Content -LiteralPath $ConfigPath -Value $snippet -Encoding UTF8
    }
    return "configured"
}

function Invoke-InstallScript {
    param([string]$InstallMode)
    $script = Join-Path (Get-Location).Path "scripts\install-openai-tunnel-client.ps1"
    & powershell -NoProfile -ExecutionPolicy Bypass -File $script "-$InstallMode" | ConvertFrom-Json
}

function Get-LocalMcpRuntimeAuthorization {
    param([bool]$ForwardBearer)
    if (-not $ForwardBearer) { return '' }
    $token = [Environment]::GetEnvironmentVariable('CATDESK_MCP_AUTH_TOKEN', 'Process')
    if ($null -eq $token -or $token -cnotmatch '\A[\x21-\x7E]{24,}\z') {
        throw 'LOCAL_MCP_AUTH_TOKEN_INVALID'
    }
    $reference = 'Authorization: env:CATDESK_TUNNEL_MCP_AUTHORIZATION'
    foreach ($name in @('MCP_EXTRA_HEADERS', 'MCP_DISCOVERY_EXTRA_HEADERS')) {
        $existing = [Environment]::GetEnvironmentVariable($name, 'Process')
        if (-not [string]::IsNullOrEmpty($existing) -and $existing -cne $reference) {
            throw 'LOCAL_MCP_AUTH_HEADER_CONFLICT'
        }
    }
    # Only the owned native command receives this value. CatDesk does not write
    # it to a profile, command argument, parent environment or presentation.
    # The external managed-runtime handoff still needs its own qualification.
    return 'Bearer ' + $token
}

function Open-LocalMcpBearerFile {
    param([string]$Path, [string]$RequiredPath)
    if ([IO.Path]::GetFullPath($Path) -ine [IO.Path]::GetFullPath($RequiredPath)) { throw 'LOCAL_MCP_AUTH_SCOPE_INVALID' }
    $item = Get-Item -LiteralPath $RequiredPath -Force -ErrorAction Stop
    if ($item -isnot [IO.FileInfo] -or
        -not $item.FullName.Equals([IO.Path]::GetFullPath($RequiredPath), [StringComparison]::OrdinalIgnoreCase)) {
        throw 'LOCAL_MCP_AUTH_SCOPE_INVALID'
    }
    if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'LOCAL_MCP_AUTH_SCOPE_INVALID' }
    for ($directory = $item.Directory; $null -ne $directory; $directory = $directory.Parent) {
        if ($directory.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'LOCAL_MCP_AUTH_SCOPE_INVALID' }
    }
    return [IO.File]::Open($item.FullName, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
}

function Open-LocalMcpBearerClient {
    param([string]$Path)
    $pin = $null
    try {
        $fixedClient = Join-Path $UserProfile '.catdesk\tools\tunnel-client\current\tunnel-client.exe'
        $pin = Open-LocalMcpBearerFile $Path $fixedClient
        # The reviewed Windows v0.0.14 client used for bearer qualification.
        $digest = (Get-FileHash -Algorithm SHA256 -InputStream $pin).Hash
        if ($digest -ine 'fcc85a69ec0ad82518e4f8964f60c45e31787957782a0fc9c1b0c44e82d61b9b') {
            throw 'LOCAL_MCP_AUTH_SCOPE_INVALID'
        }
        return $pin
    } catch {
        if ($null -ne $pin) { $pin.Dispose() }
        throw 'LOCAL_MCP_AUTH_SCOPE_INVALID'
    }
}

function Open-LocalMcpBearerConfig {
    param([string]$Path, [switch]$RequireCanonicalListener, [string]$CanonicalWorkspace = '')
    $pin = $null
    try {
        $fixedConfig = Join-Path $UserProfile '.catdesk\config.toml'
        $pin = Open-LocalMcpBearerFile $Path $fixedConfig
        $endpoint = & {
            . $lifecycleEngine -Workspace $CanonicalWorkspace -ConfigPath $fixedConfig
            $local = Get-ConfiguredLocalMcp -Path $fixedConfig -PinnedFile $pin
            if ($RequireCanonicalListener) {
                $canonical = Get-CanonicalCatDeskIdentity -Root $Workspace -FingerprintPath $BuildFingerprintPath
                $listener = Get-LoopbackCatDeskListener -Port $local.Port -Canonical $canonical
                if ($null -eq $listener -or -not $listener.MatchesCanonical -or
                    $listener.OwnerMode -cnotin @('BACKEND_ONLY','FULL_STACK') -or
                    $listener.ListenAddresses -cnotcontains '127.0.0.1') {
                    throw 'LOCAL_MCP_AUTH_SCOPE_INVALID'
                }
            }
            $local
        }
        return [pscustomobject]@{ File = $pin; Endpoint = $endpoint }
    } catch {
        if ($null -ne $pin) { $pin.Dispose() }
        throw 'LOCAL_MCP_AUTH_SCOPE_INVALID'
    }
}

function Connect-Runtime {
    param([string]$ClientPath, $McpConfig, [string]$ExistingProfileDirectory = '', [string]$ExistingAdminProfile = '', [switch]$ReturnNativeReceipt, [string]$CanonicalWorkspace = '')
    $pinned = $null
    $clientPin = $null
    try {
        if ($ForwardLocalMcpBearer) {
            $clientPin = Open-LocalMcpBearerClient -Path $ClientPath
            $pinned = Open-LocalMcpBearerConfig -Path $ConfigPath -RequireCanonicalListener -CanonicalWorkspace $CanonicalWorkspace
            $localMcpUrl = $pinned.Endpoint.Uri
        } else {
            $localMcpUrl = Get-LocalMcpRuntimeUrl -McpConfig $McpConfig
        }
        $mcpAuthorization = Get-LocalMcpRuntimeAuthorization -ForwardBearer ([bool]$ForwardLocalMcpBearer)
        if (-not $TunnelId) { throw "TunnelId is required for runtime connect" }
        if (-not [Environment]::GetEnvironmentVariable("CONTROL_PLANE_API_KEY")) {
            throw "CONTROL_PLANE_API_KEY must be present in the process environment for runtime connect"
        }
        $arguments = @("runtimes", "connect", "--alias", $RuntimeAlias, "--tunnel-id", $TunnelId, "--runtime-api-key", "env:CONTROL_PLANE_API_KEY", "--mcp-server-url", $localMcpUrl)
        if ($ExistingProfileDirectory) { $arguments += @('--profile', $ProfileName, '--profile-dir', $ExistingProfileDirectory) }
        if ($ExistingAdminProfile) { $arguments += @('--admin-profile', $ExistingAdminProfile) }
        if ($ReturnNativeReceipt) {
            $arguments += '--json'
            return Invoke-BoundedTunnelClient -Path $ClientPath -CommandArgs $arguments -TimeoutSeconds $RuntimeCommandTimeoutSeconds -McpAuthorization $mcpAuthorization -MaxOutputBytes 1048576 -ReturnNativeReceipt
        }
        Invoke-BoundedTunnelClient -Path $ClientPath -CommandArgs $arguments -TimeoutSeconds $RuntimeCommandTimeoutSeconds -McpAuthorization $mcpAuthorization | Out-Null
        return "connect invoked"
    } finally {
        if ($null -ne $pinned) { $pinned.File.Dispose() }
        if ($null -ne $clientPin) { $clientPin.Dispose() }
    }
}


function Get-ExistingSecureMcpStateDirectory {
    param([Collections.IDictionary]$NativeEnvironment=$null)
    # Exact Windows v0.0.14 resolver ordering. Never create a replacement root.
    if($null -eq $NativeEnvironment){
        $NativeEnvironment=@{}
        foreach($name in @('TUNNEL_CLIENT_STATE_DIR','CODEX_HOME','HOME','XDG_STATE_HOME','USERPROFILE')){
            $NativeEnvironment[$name]=[Environment]::GetEnvironmentVariable($name,'Process')
        }
    }
    $selected=$null
    if(![string]::IsNullOrWhiteSpace([string]$NativeEnvironment['TUNNEL_CLIENT_STATE_DIR'])){
        $selected=([string]$NativeEnvironment['TUNNEL_CLIENT_STATE_DIR']).Trim()
    }else{
        $legacy=@()
        if(![string]::IsNullOrWhiteSpace([string]$NativeEnvironment['CODEX_HOME'])){$legacy+=Join-Path (([string]$NativeEnvironment['CODEX_HOME']).Trim()) 'tunnel-mcp'}
        if(![string]::IsNullOrWhiteSpace([string]$NativeEnvironment['HOME'])){
            $nativeHome=([string]$NativeEnvironment['HOME']).Trim()
            $legacy+=Join-Path $nativeHome '.codex\tunnel-mcp'
            $legacy+=Join-Path $nativeHome '.tunnel-client'
        }
        foreach($candidate in $legacy){if([IO.Directory]::Exists($candidate)){$selected=$candidate;break}}
        if($null -eq $selected){
            if(![string]::IsNullOrWhiteSpace([string]$NativeEnvironment['XDG_STATE_HOME'])){$selected=Join-Path (([string]$NativeEnvironment['XDG_STATE_HOME']).Trim()) 'tunnel-client'}
            elseif(![string]::IsNullOrWhiteSpace([string]$NativeEnvironment['HOME'])){$selected=Join-Path (([string]$NativeEnvironment['HOME']).Trim()) '.local\state\tunnel-client'}
            elseif(![string]::IsNullOrWhiteSpace([string]$NativeEnvironment['USERPROFILE'])){$selected=Join-Path ([string]$NativeEnvironment['USERPROFILE']) '.local\state\tunnel-client'}
        }
    }
    if([string]::IsNullOrWhiteSpace($selected) -or $selected -notmatch '\A(?:[A-Za-z]:[\\/]|\\\\[^\\/.?]+[\\/][^\\/]+[\\/]?)' -or
        -not [IO.Directory]::Exists($selected)){throw 'SECURE_MCP_RECONNECT_NATIVE_STATE_UNAVAILABLE'}
    return [IO.Path]::GetFullPath($selected)
}

function Read-ReconnectRuntimeStatus {
    param([string]$ClientPath, [string]$Target)
    $nativeRoot=Get-ExistingSecureMcpStateDirectory
    $adminPath=Join-Path $nativeRoot 'admin_profiles.yaml'
    $adminPin=Open-LocalMcpBearerFile -Path $adminPath -RequiredPath $adminPath
    try {
    $result = Invoke-BoundedTunnelClient -Path $ClientPath -CommandArgs @('runtimes', 'status', $RuntimeAlias, '--json') -TimeoutSeconds $RuntimeCommandTimeoutSeconds -MaxOutputBytes 1048576
    $status = $result.Stdout | ConvertFrom-Json -ErrorAction Stop
    if ($status -isnot [pscustomobject] -or $status.alias -cne $RuntimeAlias -or
        $status.tunnel_id -cne $TunnelId -or $status.profile_name -cne $ProfileName -or
        $status.process_running -isnot [bool] -or -not [IO.Path]::IsPathRooted([string]$status.profile_path)) {
        throw 'SECURE_MCP_RECONNECT_IDENTITY_UNPROVEN'
    }
    if ($status.process_running -and ($status.process.alias -cne $RuntimeAlias -or
        $status.process.tunnel_id -cne $TunnelId -or $status.process.mode -cne 'process' -or
        $status.process.target_kind -cne 'server_url' -or $status.process.target_value -cne $Target -or
        $status.healthy -isnot [bool] -or $status.ready -isnot [bool])) {
        throw 'SECURE_MCP_RECONNECT_IDENTITY_UNPROVEN'
    }
    if ($status.admin_profile_path -cne $adminPath -or
        $status.health_url_file -cne (Join-Path $nativeRoot ('health\'+$RuntimeAlias+'.url'))) {
        throw 'SECURE_MCP_RECONNECT_NATIVE_STATE_CHANGED'
    }
    return $status
    } finally { $adminPin.Dispose() }
}

function Get-ReconnectRuntimeOwner {
    param($Status, [string]$ClientPath)
    $ownerPid = [int]$Status.process.pid
    if (-not $Status.process_running -or $ownerPid -le 0) { throw 'SECURE_MCP_RECONNECT_OWNER_CHANGED' }
    $owner = Get-Process -Id $ownerPid -ErrorAction Stop
    $null = $owner.Handle
    if ($owner.HasExited -or $owner.Path -ine $ClientPath) { throw 'SECURE_MCP_RECONNECT_OWNER_CHANGED' }
    return $owner
}

function Initialize-SecureMcpRetainedOwnerType {
    if ('CatDesk.SecureMcp.RetainedOwnerV1' -as [type]) { return }
    Add-Type -TypeDefinition @'
using System;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Win32.SafeHandles;
namespace CatDesk.SecureMcp {
    // Mechanism only. The existing controller must separately prove the fixed
    // client, alias, profile, backend, executor and one-shot journal authority.
    public sealed class RetainedOwnerV1 : IDisposable {
        [StructLayout(LayoutKind.Sequential)]
        private struct FileTime { public uint Low; public uint High; }
        [DllImport("kernel32.dll", SetLastError=true)]
        private static extern uint GetProcessId(IntPtr process);
        [DllImport("kernel32.dll", SetLastError=true)]
        private static extern bool GetProcessTimes(IntPtr process, out FileTime created, out FileTime exited, out FileTime kernel, out FileTime user);
        [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
        private static extern bool QueryFullProcessImageName(IntPtr process, uint flags, StringBuilder image, ref uint length);
        [DllImport("kernel32.dll", SetLastError=true)]
        private static extern bool TerminateProcess(IntPtr process, uint exitCode);
        [DllImport("kernel32.dll", SetLastError=true)]
        private static extern uint WaitForSingleObject(IntPtr process, uint milliseconds);
        private readonly object gate=new object();
        private bool stopAttempted;
        private SafeProcessHandle retained;
        private bool referenced;
        private IntPtr handle;
        private readonly int expectedId;
        private readonly long expectedCreatedTicks;
        private readonly string expectedImage;
        private RetainedOwnerV1(Process original, int id, long createdUtcTicks, string image) {
            if (original == null || id <= 0 || id == Process.GetCurrentProcess().Id || createdUtcTicks <= 0 ||
                String.IsNullOrWhiteSpace(image) || !Path.IsPathRooted(image))
                throw new InvalidOperationException("SECURE_MCP_OWNER_EXPECTATION_INVALID");
            expectedId=id; expectedCreatedTicks=createdUtcTicks; expectedImage=Path.GetFullPath(image);
            try {
                retained=original.SafeHandle;
                retained.DangerousAddRef(ref referenced);
                handle=retained.DangerousGetHandle();
                if (handle==IntPtr.Zero || handle==new IntPtr(-1) || State()!=258)
                    throw new InvalidOperationException("SECURE_MCP_OWNER_NOT_LIVE");
                VerifyIdentity();
            } catch { Dispose(); throw; }
        }
        public static RetainedOwnerV1 Pin(Process original, int id, long createdUtcTicks, string image) {
            return new RetainedOwnerV1(original,id,createdUtcTicks,image);
        }
        private uint State() {
            if (!referenced) throw new InvalidOperationException("SECURE_MCP_OWNER_PIN_CLOSED");
            uint state=WaitForSingleObject(handle,0);
            if (state!=0 && state!=258) throw new InvalidOperationException("SECURE_MCP_OWNER_STATE_UNPROVEN");
            return state;
        }
        private void VerifyIdentity() {
            FileTime created,exited,kernel,user;
            if (GetProcessId(handle)!=(uint)expectedId ||
                !GetProcessTimes(handle,out created,out exited,out kernel,out user))
                throw new InvalidOperationException("SECURE_MCP_OWNER_IDENTITY_CHANGED");
            long fileTime=checked((long)(((ulong)created.High<<32)|created.Low));
            if (DateTime.FromFileTimeUtc(fileTime).Ticks!=expectedCreatedTicks)
                throw new InvalidOperationException("SECURE_MCP_OWNER_IDENTITY_CHANGED");
            var image=new StringBuilder(32768); uint size=(uint)image.Capacity;
            if (!QueryFullProcessImageName(handle,0,image,ref size) || size==0 ||
                !String.Equals(Path.GetFullPath(image.ToString()),expectedImage,StringComparison.OrdinalIgnoreCase))
                throw new InvalidOperationException("SECURE_MCP_OWNER_IDENTITY_CHANGED");
        }
        public bool VerifyExit() { lock(gate) { return State()==0; } }
        public string StopOnce() {
            lock(gate) {
                if (stopAttempted) throw new InvalidOperationException("SECURE_MCP_OWNER_STOP_ALREADY_ATTEMPTED_NO_RETRY");
                uint state=State();
                if (state==0) { stopAttempted=true; return "ORIGINAL_OWNER_ALREADY_EXITED"; }
                VerifyIdentity();
                stopAttempted=true;
                // The lock retains this same kernel handle through the signal
                // and wait, even if another thread disposes the pin.
                if (!TerminateProcess(handle,1)) {
                    if (State()==0) return "ORIGINAL_OWNER_EXITED_DURING_STOP";
                    throw new InvalidOperationException("SECURE_MCP_OWNER_STOP_UNPROVEN_NO_RETRY");
                }
                if (WaitForSingleObject(handle,5000)!=0)
                    throw new InvalidOperationException("SECURE_MCP_OWNER_EXIT_UNPROVEN_NO_RETRY");
                return "ORIGINAL_OWNER_EXIT_VERIFIED";
            }
        }
        public void Dispose() {
            lock(gate) {
                handle=IntPtr.Zero;
                if (referenced) { referenced=false; retained.DangerousRelease(); }
            }
        }
    }
}
'@
}


function Invoke-SecureMcpRetainedOwnerStop {
    # Internal mechanism only. The caller still owns fixed-client/profile,
    # backend, executor and reconnect admission. No public mode calls this.
    param(
        [string]$Root, [System.IO.FileStream]$LifecycleLease,
        [Diagnostics.Process]$Original, [int]$ExpectedPid,
        [long]$ExpectedCreatedUtcTicks, [string]$ExpectedImage,
        [string]$IdentityDigest
    )
    if ($IdentityDigest -cnotmatch '\A[a-f0-9]{64}\z') { throw 'SECURE_MCP_RECONNECT_IDENTITY_REQUIRED' }
    $rootPath = Resolve-CatDeskRecoveryRoot $Root
    $leasePath = Join-Path $rootPath '.catdesk\release-pair-control\stopped-owner.lock'
    if ($null -eq $LifecycleLease -or -not $LifecycleLease.CanRead -or -not $LifecycleLease.CanWrite -or
        $LifecycleLease.SafeFileHandle.IsClosed -or
        -not [IO.Path]::GetFullPath($LifecycleLease.Name).Equals([IO.Path]::GetFullPath($leasePath),[StringComparison]::OrdinalIgnoreCase)) {
        throw 'SECURE_MCP_RECONNECT_LIFECYCLE_LEASE_REQUIRED'
    }
    # Retain the exclusive kernel handle through settlement even if the caller
    # disposes its FileStream concurrently. Do not reopen the lease by name.
    $leaseRetained = $LifecycleLease.SafeFileHandle
    $leaseReferenced = $false
    try {
        $leaseRetained.DangerousAddRef([ref]$leaseReferenced)
        $directory = Assert-CatDeskRecoveryContainedPath $rootPath (Join-Path $rootPath '.catdesk\recovery-evidence') 'reconnect evidence' -AllowMissingLeaf
        $attempt = Assert-CatDeskRecoveryContainedPath $rootPath (Join-Path $directory "secure-mcp-reconnect-$IdentityDigest.json") 'reconnect attempt' -AllowMissingLeaf
        $exitRecord = Assert-CatDeskRecoveryContainedPath $rootPath (Join-Path $directory "secure-mcp-reconnect-$IdentityDigest.owner-exit.json") 'reconnect owner exit' -AllowMissingLeaf
        $resultPath = Assert-CatDeskRecoveryContainedPath $rootPath (Join-Path $directory "secure-mcp-reconnect-$IdentityDigest.result.json") 'reconnect result' -AllowMissingLeaf
        # Any retained bytes, including malformed/partial intent, fence a replay.
        if ((Test-Path -LiteralPath $attempt) -or (Test-Path -LiteralPath $exitRecord) -or (Test-Path -LiteralPath $resultPath)) {
            throw 'SECURE_MCP_RECONNECT_ATTEMPT_EXISTS_NO_RETRY'
        }
        Initialize-SecureMcpRetainedOwnerType
        $pin = [CatDesk.SecureMcp.RetainedOwnerV1]::Pin($Original,$ExpectedPid,$ExpectedCreatedUtcTicks,$ExpectedImage)
        try {
            $intent = [ordered]@{
                schemaVersion=1; phase='ORIGINAL_OWNER_STOP_ARMED'; observedUtc=[DateTimeOffset]::UtcNow.ToString('o')
                identityDigest=$IdentityDigest
                originalOwner=@{pid=$ExpectedPid;createdUtcTicks=$ExpectedCreatedUtcTicks;image=$ExpectedImage}
                scope='EXACT_RETAINED_PROCESS_ONLY'; replayAllowed=$false; connectInvoked=$false
            }
            try {
                # Existing release writer: CreateNew, exclusive write, Flush(true).
                # If writing fails, its partial file stays and no signal is issued.
                Write-CatDeskDurableBytes $attempt ([Text.Encoding]::UTF8.GetBytes(($intent | ConvertTo-Json -Depth 5 -Compress)))
            } catch {
                throw [InvalidOperationException]::new('SECURE_MCP_RECONNECT_STOP_INTENT_UNPROVEN_NO_RETRY',$_.Exception)
            }
            $settlement = $null
            $errorCode = $null
            try {
                $settlement = $pin.StopOnce()
                if (-not $pin.VerifyExit()) { throw 'SECURE_MCP_OWNER_EXIT_UNPROVEN_NO_RETRY' }
            } catch {
                $errorCode = $_.Exception.GetBaseException().Message
                if ($errorCode -cnotmatch '\ASECURE_MCP_[A-Z0-9_]{1,100}\z') { $errorCode='SECURE_MCP_OWNER_SETTLEMENT_UNPROVEN_NO_RETRY' }
            }
            $record = [ordered]@{
                schemaVersion=1; phase=if($errorCode){'ORIGINAL_OWNER_STOP_UNPROVEN_NO_RETRY'}else{'ORIGINAL_OWNER_EXIT_VERIFIED'}
                observedUtc=[DateTimeOffset]::UtcNow.ToString('o'); identityDigest=$IdentityDigest
                originalOwnerExitVerified=($null -eq $errorCode); settlement=$settlement; errorCode=$errorCode
                replayAllowed=$false; connectInvoked=$false
            }
            try {
                Write-CatDeskDurableBytes $exitRecord ([Text.Encoding]::UTF8.GetBytes(($record | ConvertTo-Json -Compress)))
            } catch {
                # The original intent is never removed or rewritten after a signal.
                throw [InvalidOperationException]::new('SECURE_MCP_RECONNECT_STOP_RECORD_UNPROVEN_NO_RETRY',$_.Exception)
            }
            return [pscustomobject]$record
        } finally { $pin.Dispose() }
    } finally {
        if ($leaseReferenced) { $leaseRetained.DangerousRelease() }
    }
}


function Get-SecureMcpReconnectIdentityDigest {
    param([string]$Alias,[string]$Tunnel,[int]$OwnerId,[string]$CreatedUtc)
    if ($Alias -cnotmatch '\A[A-Za-z0-9_.-]{1,64}\z' -or $Tunnel -cnotmatch '\Atunnel_[a-z0-9]{32}\z' -or
        $OwnerId -le 0 -or $CreatedUtc -cnotmatch '\A[0-9TZ+:.\-]{20,33}\z') { throw 'SECURE_MCP_RECONNECT_IDENTITY_REQUIRED' }
    # Preserve the original journal domain and literal separator bytes.
    $identity = "$Alias\0$Tunnel\0$OwnerId\0$CreatedUtc"
    $sha=[Security.Cryptography.SHA256]::Create()
    try { return [BitConverter]::ToString($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($identity))).Replace('-','').ToLowerInvariant() }
    finally { $sha.Dispose() }
}

function Get-SecureMcpNativeProfilePreimage {
    # Pinned v0.0.14 WriteRuntimeProfile: sorted map keys, two-space JSON,
    # Go's HTML/line-separator escapes, empty-path omission and one final LF.
    # This returns bytes for comparison; it never writes the profile.
    param([string]$NativeRoot,[string]$BaseUrl,[string]$UrlPath,[string]$Target)
    if ($PSVersionTable.PSEdition -cne 'Core' -or $PSVersionTable.PSVersion -lt [version]'7.5') {
        throw 'SECURE_MCP_RECONNECT_POWERSHELL_75_REQUIRED'
    }
    if ($RuntimeAlias -cnotmatch '\A[a-z0-9]+(?:-[a-z0-9]+)*\z') {
        throw 'SECURE_MCP_RECONNECT_NATIVE_PROFILE_BINDING_UNPROVEN'
    }
    $control=[ordered]@{api_key='env:CONTROL_PLANE_API_KEY';base_url=$BaseUrl;tunnel_id=$TunnelId}
    if(![string]::IsNullOrWhiteSpace($UrlPath)){$control['url_path']=$UrlPath.Trim()}
    $payload=[ordered]@{
        admin_ui=[ordered]@{open_browser=$false}
        config_version=1
        control_plane=$control
        health=[ordered]@{listen_addr='127.0.0.1:0';url_file=(Join-Path $NativeRoot ('health\'+$RuntimeAlias+'.url'))}
        log=[ordered]@{file=(Join-Path $NativeRoot ('logs\'+$RuntimeAlias+'.log'));format='json';level='info'}
        mcp=[ordered]@{server_urls=@([ordered]@{channel='main';url=$Target})}
    }
    $lf=[string][char]10;$crlf=([string][char]13)+$lf
    $json=ConvertTo-Json -InputObject $payload -Depth 8 -EscapeHandling Default
    $json=$json.Replace($crlf,$lf).Replace('&','\u0026').Replace('<','\u003c').Replace('>','\u003e')
    $json=$json.Replace([string][char]0x2028,'\u2028').Replace([string][char]0x2029,'\u2029')
    return ,([Text.UTF8Encoding]::new($false,$true).GetBytes($json+$lf))
}

function Assert-SecureMcpExistingRuntimeProfile {
    param([IO.FileStream]$File,$Status,[string]$Target)
    function Keys($Object,[string[]]$Expected) {
        if ($Object -isnot [pscustomobject]) { throw 'SECURE_MCP_RECONNECT_PROFILE_UNSUPPORTED' }
        $names=@($Object.PSObject.Properties.Name)
        if ($names.Count -ne $Expected.Count) { throw 'SECURE_MCP_RECONNECT_PROFILE_UNSUPPORTED' }
        foreach($name in $names) { if ($Expected -cnotcontains $name) { throw 'SECURE_MCP_RECONNECT_PROFILE_UNSUPPORTED' } }
    }
    if ($File.Length -lt 2 -or $File.Length -gt 16384) { throw 'SECURE_MCP_RECONNECT_PROFILE_UNSUPPORTED' }
    $reader=[IO.StreamReader]::new($File,[Text.UTF8Encoding]::new($false,$true),$false,4096,$true)
    try { $p=$reader.ReadToEnd() | ConvertFrom-Json -ErrorAction Stop }
    catch { throw 'SECURE_MCP_RECONNECT_PROFILE_UNSUPPORTED' }
    finally { $reader.Dispose(); $File.Position=0 }
    Keys $p @('config_version','control_plane','health','admin_ui','log','mcp')
    if($p.control_plane -isnot [pscustomobject]){throw 'SECURE_MCP_RECONNECT_PROFILE_UNSUPPORTED'}
    $controlKeys=@('base_url','tunnel_id','api_key')
    if ($null -ne $p.control_plane.PSObject.Properties['url_path']) { $controlKeys+='url_path' }
    Keys $p.control_plane $controlKeys
    Keys $p.health @('listen_addr','url_file')
    Keys $p.admin_ui @('open_browser')
    Keys $p.log @('level','format','file')
    Keys $p.mcp @('server_urls')
    if ($p.mcp.server_urls -isnot [array] -or $p.mcp.server_urls.Count -ne 1) { throw 'SECURE_MCP_RECONNECT_PROFILE_UNSUPPORTED' }
    Keys $p.mcp.server_urls[0] @('channel','url')
    if (($p.config_version -isnot [int] -and $p.config_version -isnot [long]) -or $p.config_version -ne 1 -or
        $p.control_plane.tunnel_id -cne $TunnelId -or $p.control_plane.api_key -cne 'env:CONTROL_PLANE_API_KEY' -or
        $p.control_plane.base_url -isnot [string] -or [string]::IsNullOrWhiteSpace($p.control_plane.base_url) -or
        ($controlKeys -ccontains 'url_path' -and $p.control_plane.url_path -isnot [string]) -or
        $p.health.listen_addr -cne '127.0.0.1:0' -or $p.health.url_file -cne $Status.health_url_file -or
        $p.admin_ui.open_browser -isnot [bool] -or $p.admin_ui.open_browser -or
        $p.log.level -cne 'info' -or $p.log.format -cne 'json' -or $p.log.file -cne $Status.process.log_path -or
        $p.mcp.server_urls[0].channel -cne 'main' -or $p.mcp.server_urls[0].url -cne $Target) {
        throw 'SECURE_MCP_RECONNECT_PROFILE_UNSUPPORTED'
    }
    $urlPath=if($controlKeys -ccontains 'url_path'){[string]$p.control_plane.url_path}else{''}
    $baseUri=$null
    if(-not [Uri]::TryCreate($p.control_plane.base_url,[UriKind]::Absolute,[ref]$baseUri) -or
        $baseUri.Scheme -cne 'https' -or $baseUri.UserInfo -or $baseUri.Query -or $baseUri.Fragment -or
        $urlPath -cne $urlPath.Trim()) { throw 'SECURE_MCP_RECONNECT_PROFILE_UNSUPPORTED' }
    $nativeRoot=Get-ExistingSecureMcpStateDirectory
    $nativeHealth=Join-Path $nativeRoot ('health\'+$RuntimeAlias+'.url')
    $nativeLog=Join-Path $nativeRoot ('logs\'+$RuntimeAlias+'.log')
    if ($Status.health_url_file -cne $nativeHealth -or $Status.process.log_path -cne $nativeLog) {
        throw 'SECURE_MCP_RECONNECT_NATIVE_PROFILE_BINDING_UNPROVEN'
    }
    [byte[]]$preimage=Get-SecureMcpNativeProfilePreimage -NativeRoot $nativeRoot -BaseUrl $p.control_plane.base_url -UrlPath $urlPath -Target $Target
    if ($File.Length -ne $preimage.Length) { throw 'SECURE_MCP_RECONNECT_PROFILE_REGENERATION_UNPROVEN' }
    $sha=[Security.Cryptography.SHA256]::Create()
    try {
        $expected=[BitConverter]::ToString($sha.ComputeHash($preimage)).Replace('-','').ToLowerInvariant()
        $observed=[BitConverter]::ToString($sha.ComputeHash($File)).Replace('-','').ToLowerInvariant()
        if ($observed -cne $expected) { throw 'SECURE_MCP_RECONNECT_PROFILE_REGENERATION_UNPROVEN' }
    } finally { $sha.Dispose();$File.Position=0 }
    return [pscustomobject]@{BaseUrl=$p.control_plane.base_url;UrlPath=$urlPath;NativeProfileSha256=$expected}
}


function Assert-SecureMcpAdminProfileBinding {
    param([IO.FileStream]$File,$Status,$ProfileBinding)
    if ($File.Length -lt 2 -or $File.Length -gt 65536) { throw 'SECURE_MCP_RECONNECT_ADMIN_PROFILE_UNSUPPORTED' }
    $reader=[IO.StreamReader]::new($File,[Text.UTF8Encoding]::new($false,$true),$false,4096,$true)
    try { $doc=ConvertFrom-CatDeskLiteralJson $reader.ReadToEnd() }
    catch { throw 'SECURE_MCP_RECONNECT_ADMIN_PROFILE_UNSUPPORTED' }
    finally { $reader.Dispose();$File.Position=0 }
    if ($doc -isnot [pscustomobject] -or $Status.admin_profile -isnot [string] -or
        $Status.admin_profile -cnotmatch '\A[A-Za-z0-9_.-]{1,64}\z') { throw 'SECURE_MCP_RECONNECT_ADMIN_PROFILE_UNSUPPORTED' }
    # Both retained v0.0.14 layouts are supported; this is read-only.
    $map=$doc
    if($null -ne $doc.PSObject.Properties['profiles']){$map=$doc.profiles}
    if($map -isnot [pscustomobject]){throw 'SECURE_MCP_RECONNECT_ADMIN_PROFILE_UNSUPPORTED'}
    $chosen=$map.PSObject.Properties[$Status.admin_profile]
    if($null -eq $chosen -or $chosen.Name -cne $Status.admin_profile){throw 'SECURE_MCP_RECONNECT_ADMIN_PROFILE_UNSUPPORTED'}
    $p=$chosen.Value
    if($p -isnot [pscustomobject] -or $null -eq $p.PSObject.Properties['name'] -or $null -eq $p.PSObject.Properties['control_plane_base_url'] -or $null -eq $p.PSObject.Properties['admin_key']){throw 'SECURE_MCP_RECONNECT_ADMIN_PROFILE_UNSUPPORTED'}
    if($null -ne $p.PSObject.Properties['control_plane_url_path'] -and $p.control_plane_url_path -isnot [string]){throw 'SECURE_MCP_RECONNECT_ADMIN_PROFILE_UNSUPPORTED'}
    $urlPath=if($null -eq $p.PSObject.Properties['control_plane_url_path']){''}else{[string]$p.control_plane_url_path}
    if($p.name -cne $Status.admin_profile -or $p.control_plane_base_url -cne $ProfileBinding.BaseUrl -or
        $urlPath -cne $ProfileBinding.UrlPath -or $p.admin_key -isnot [string] -or
        $p.admin_key -cnotmatch '\A(?:env:[A-Za-z_][A-Za-z0-9_]{0,127}|file:[^\x00-\x1f]{1,4096})\z' -or
        ([string]::IsNullOrWhiteSpace($urlPath) -and ![string]::IsNullOrWhiteSpace([Environment]::GetEnvironmentVariable('CONTROL_PLANE_URL_PATH','Process')))) {
        throw 'SECURE_MCP_RECONNECT_ADMIN_PROFILE_UNSUPPORTED'
    }
}

function Invoke-SecureMcpSameAliasHandoff {
    # Internal transaction. Public reconnect remains inspection-only until its
    # fixed admission and legitimate persistent executor have been qualified.
    param([string]$Root,[IO.FileStream]$LifecycleLease,[Diagnostics.Process]$Original,
        $Canonical,$Local,$Backend,[string]$ClientPath)
    $rootPath=Resolve-CatDeskRecoveryRoot $Root
    $digest=Get-SecureMcpReconnectIdentityDigest $RuntimeAlias $TunnelId $ExpectedRuntimeOwnerPid $ExpectedRuntimeOwnerCreatedUtc
    $base=Join-Path $rootPath ('.catdesk\recovery-evidence\secure-mcp-reconnect-'+$digest)
    foreach($suffix in @('.json','.owner-exit.json','.connect.json','.result.json','.native.stdout','.native.stderr','.profile.original')) {
        $leaf=Assert-CatDeskRecoveryContainedPath $rootPath ($base+$suffix) 'reconnect evidence' -AllowMissingLeaf
        if (Test-Path -LiteralPath $leaf) { throw 'SECURE_MCP_RECONNECT_ATTEMPT_EXISTS_NO_RETRY' }
    }
    $leasePath=Join-Path $rootPath '.catdesk\release-pair-control\stopped-owner.lock'
    if ($null -eq $LifecycleLease -or -not $LifecycleLease.CanRead -or -not $LifecycleLease.CanWrite -or
        $LifecycleLease.SafeFileHandle.IsClosed -or
        -not [IO.Path]::GetFullPath($LifecycleLease.Name).Equals([IO.Path]::GetFullPath($leasePath),[StringComparison]::OrdinalIgnoreCase)) {
        throw 'SECURE_MCP_RECONNECT_LIFECYCLE_LEASE_REQUIRED'
    }
    $leaseHandle=$LifecycleLease.SafeFileHandle
    $leaseReferenced=$false
    $profilePin=$null;$adminPin=$null;$clientPin=$null;$replacement=$null;$replacementPin=$null
    $connectInvoked=$false;$native=$null;$replacementIdentity=$null;$mcpProbeState=$null
    try {
        $leaseHandle.DangerousAddRef([ref]$leaseReferenced)
        if (-not $ForwardLocalMcpBearer -or $Original.Id -ne $ExpectedRuntimeOwnerPid -or $Original.HasExited -or
            $Original.StartTime.ToUniversalTime().ToString('o') -cne $ExpectedRuntimeOwnerCreatedUtc -or
            $Canonical.Sha256 -cne $ExpectedBackendSha256) { throw 'SECURE_MCP_RECONNECT_OWNER_CHANGED' }
        if ([string]::IsNullOrWhiteSpace([Environment]::GetEnvironmentVariable('CONTROL_PLANE_API_KEY','Process'))) {
            throw 'SECURE_MCP_RECONNECT_RUNTIME_KEY_UNAVAILABLE'
        }
        $authorization=Get-LocalMcpRuntimeAuthorization -ForwardBearer $true
        $headers=Get-LocalMcpProbeHeaders -LocalMcp $Local
        if ($headers.Authorization -cne $authorization) { throw 'SECURE_MCP_RECONNECT_BEARER_MISMATCH' }
        $clientPin=Open-LocalMcpBearerClient -Path $ClientPath
        # Admission already hashed this retained stream. Recheck its complete
        # bytes, not the unread suffix left by the admission helper.
        $clientPin.Position=0
        if ((Get-FileHash -Algorithm SHA256 -InputStream $clientPin).Hash.ToLowerInvariant() -cne $ExpectedTunnelClientSha256) {
            throw 'SECURE_MCP_RECONNECT_CLIENT_CHANGED'
        }
        if (-not (Test-ReconnectBackendOwner $Local $Canonical $Backend -OwnerMode $Backend.OwnerMode)) {
            throw 'SECURE_MCP_RECONNECT_BACKEND_OWNER_UNPROVEN'
        }
        $status=Read-ReconnectRuntimeStatus -ClientPath $ClientPath -Target $Local.Uri
        if (-not $status.process_running -or $status.process.pid -ne $Original.Id) { throw 'SECURE_MCP_RECONNECT_OWNER_CHANGED' }
        if ($status.healthy -and $status.ready -and (Get-ReconnectMcpProbeState $status) -ceq 'SECURE_MCP_RECONNECT_RUNTIME_READY') {
            return [pscustomobject]@{state='SECURE_MCP_RECONNECT_EXISTING_RUNTIME_READY';stopInvoked=$false;connectInvoked=$false;webDiscoveryVerified=$false}
        }
        $runtimeProfilePath=Resolve-TrustedBootstrapHelperPath -Path $status.profile_path -FailureMessage 'SECURE_MCP_RECONNECT_PROFILE_UNSUPPORTED'
        $expectedProfile=Join-Path $status.profile_dir ($ProfileName+'.yaml')
        if (-not [IO.Path]::GetFullPath($runtimeProfilePath).Equals([IO.Path]::GetFullPath($expectedProfile),[StringComparison]::OrdinalIgnoreCase)) {
            throw 'SECURE_MCP_RECONNECT_PROFILE_UNSUPPORTED'
        }
        $profilePin=Open-LocalMcpBearerFile -Path $runtimeProfilePath -RequiredPath $expectedProfile
        $profileBinding=Assert-SecureMcpExistingRuntimeProfile -File $profilePin -Status $status -Target $Local.Uri
        $profileHash=(Get-FileHash -Algorithm SHA256 -InputStream $profilePin).Hash
        $profilePin.Position=0
        $adminPath=Resolve-TrustedBootstrapHelperPath -Path $status.admin_profile_path -FailureMessage 'SECURE_MCP_RECONNECT_ADMIN_PROFILE_UNSUPPORTED'
        $adminPin=Open-LocalMcpBearerFile -Path $adminPath -RequiredPath $adminPath
        Assert-SecureMcpAdminProfileBinding -File $adminPin -Status $status -ProfileBinding $profileBinding
        $adminHash=(Get-FileHash -Algorithm SHA256 -InputStream $adminPin).Hash
        $adminPin.Position=0
        # Frozen controller files can reside outside the verified installation.
        # Establish the actual connect admission before stopping its old owner.
        $connectAdmission=Open-LocalMcpBearerConfig -Path $ConfigPath -RequireCanonicalListener -CanonicalWorkspace $rootPath
        try {
            if($connectAdmission.Endpoint.Uri -cne $Local.Uri){throw 'SECURE_MCP_RECONNECT_BEARER_MISMATCH'}
        }finally{$connectAdmission.File.Dispose()}
        Write-CatDeskDurableBytes ($base+'.profile.original') ([IO.File]::ReadAllBytes($runtimeProfilePath))
        $stop=Invoke-SecureMcpRetainedOwnerStop -Root $rootPath -LifecycleLease $LifecycleLease -Original $Original -ExpectedPid $ExpectedRuntimeOwnerPid -ExpectedCreatedUtcTicks $Original.StartTime.ToUniversalTime().Ticks -ExpectedImage $ClientPath -IdentityDigest $digest
        if (-not $stop.originalOwnerExitVerified -or $stop.phase -cne 'ORIGINAL_OWNER_EXIT_VERIFIED') {
            throw 'SECURE_MCP_RECONNECT_STOP_UNPROVEN_NO_RETRY'
        }
        # Independently reread the durable settlement; do not infer it from an
        # in-memory return or proceed after a missing/partial completion record.
        $exitText=[IO.File]::ReadAllText($base+'.owner-exit.json')
        $exitProof=$exitText | ConvertFrom-Json -ErrorAction Stop
        if ($exitProof.identityDigest -cne $digest -or $exitProof.phase -cne 'ORIGINAL_OWNER_EXIT_VERIFIED' -or
            $exitProof.originalOwnerExitVerified -isnot [bool] -or -not $exitProof.originalOwnerExitVerified) {
            throw 'SECURE_MCP_RECONNECT_STOP_RECORD_UNPROVEN_NO_RETRY'
        }
        try {
            if (-not (Test-ReconnectBackendOwner $Local $Canonical $Backend -OwnerMode $Backend.OwnerMode)) {
                throw 'SECURE_MCP_RECONNECT_BACKEND_OWNER_CHANGED_NO_RETRY'
            }
            $stopped=Read-ReconnectRuntimeStatus -ClientPath $ClientPath -Target $Local.Uri
            if ($stopped.process_running -or $stopped.profile_path -cne $status.profile_path -or $stopped.profile_dir -cne $status.profile_dir -or
                $stopped.admin_profile -cne $status.admin_profile -or $stopped.admin_profile_path -cne $status.admin_profile_path) {
                throw 'SECURE_MCP_RECONNECT_REPLACEMENT_APPEARED_NO_RETRY'
            }
            $connectStarted=[DateTime]::UtcNow
            $intent=[ordered]@{schemaVersion=1;phase='SAME_ALIAS_CONNECT_ARMED';identityDigest=$digest;observedUtc=$connectStarted.ToString('o');profileSha256=$profileHash.ToLowerInvariant();replayAllowed=$false}
            Write-CatDeskDurableBytes ($base+'.connect.json') ([Text.Encoding]::UTF8.GetBytes(($intent|ConvertTo-Json -Compress)))
            $profilePin.Dispose();$profilePin=$null
            $connectInvoked=$true
            $native=Connect-Runtime -ClientPath $ClientPath -McpConfig $null -ExistingProfileDirectory $status.profile_dir -ExistingAdminProfile $status.admin_profile -ReturnNativeReceipt -CanonicalWorkspace $rootPath
            # These are private bounded forensic files, never public tool output.
            Write-CatDeskDurableBytes ($base+'.native.stdout') ([Text.Encoding]::UTF8.GetBytes($native.Stdout))
            Write-CatDeskDurableBytes ($base+'.native.stderr') ([Text.Encoding]::UTF8.GetBytes($native.Stderr))
            if ($native.TimedOut -or $native.TerminationFailed -or $native.OutputDrainTimedOut -or $native.Overflow -or $native.ExitCode -ne 0) {
                throw 'SECURE_MCP_RECONNECT_CONNECT_UNPROVEN_NO_RETRY'
            }
            $receipt=$native.Stdout | ConvertFrom-Json -ErrorAction Stop
            if ($receipt.alias -cne $RuntimeAlias -or $receipt.tunnel.id -cne $TunnelId -or $receipt.profile_name -cne $ProfileName -or
                $receipt.admin_profile -cne $status.admin_profile -or $receipt.admin_profile_path -cne $status.admin_profile_path -or
                $receipt.profile_path -cne $status.profile_path -or $receipt.profile_dir -cne $status.profile_dir -or
                $receipt.mode -cne 'process' -or $receipt.launched -isnot [bool] -or -not $receipt.launched -or
                $receipt.already_running -isnot [bool] -or $receipt.already_running -or
                $receipt.started -isnot [bool] -or -not $receipt.started -or
                $receipt.pid -le 0 -or $receipt.process.pid -ne $receipt.pid) {
                throw 'SECURE_MCP_RECONNECT_NATIVE_RECEIPT_UNPROVEN_NO_RETRY'
            }
            $after=Read-ReconnectRuntimeStatus -ClientPath $ClientPath -Target $Local.Uri
            if (-not $after.process_running -or $after.process.pid -ne $receipt.pid -or
                $after.profile_path -cne $status.profile_path -or $after.profile_dir -cne $status.profile_dir -or
                $after.admin_profile -cne $status.admin_profile -or $after.admin_profile_path -cne $status.admin_profile_path) {
                throw 'SECURE_MCP_RECONNECT_NEW_OWNER_CHANGED_NO_RETRY'
            }
            $replacement=Get-ReconnectRuntimeOwner -Status $after -ClientPath $ClientPath
            $created=$replacement.StartTime.ToUniversalTime()
            if ($created -lt $connectStarted -or $created -gt [DateTime]::UtcNow -or
                ($replacement.Id -eq $Original.Id -and $created.Ticks -eq $Original.StartTime.ToUniversalTime().Ticks)) {
                throw 'SECURE_MCP_RECONNECT_NEW_OWNER_UNPROVEN_NO_RETRY'
            }
            Initialize-SecureMcpRetainedOwnerType
            $replacementPin=[CatDesk.SecureMcp.RetainedOwnerV1]::Pin($replacement,$replacement.Id,$created.Ticks,$ClientPath)
            $replacementIdentity=@{pid=$replacement.Id;createdUtc=$created.ToString('o')}
            if ($replacementPin.VerifyExit() -or
                (Get-FileHash -LiteralPath $runtimeProfilePath -Algorithm SHA256).Hash -cne $profileHash -or
                (Get-FileHash -LiteralPath $adminPath -Algorithm SHA256).Hash -cne $adminHash -or
                -not (Test-ReconnectBackendOwner $Local $Canonical $Backend -OwnerMode $Backend.OwnerMode)) {
                throw 'SECURE_MCP_RECONNECT_POST_CONNECT_STATE_CHANGED_NO_RETRY'
            }
            $probe=Get-ReconnectMcpProbeState $after
            $mcpProbeState=$probe
            if ($after.healthy -isnot [bool] -or -not $after.healthy -or $after.ready -isnot [bool] -or -not $after.ready -or
                $probe -cne 'SECURE_MCP_RECONNECT_RUNTIME_READY') {
                throw 'SECURE_MCP_RECONNECT_NEW_OWNER_MCP_UNVERIFIED_NO_RETRY'
            }
            $state='SECURE_MCP_RECONNECT_REPLACEMENT_READY'
        } catch {
            $state=$_.Exception.GetBaseException().Message
            if ($state -cnotmatch '\ASECURE_MCP_RECONNECT_[A-Z0-9_]{1,100}\z') { $state='SECURE_MCP_RECONNECT_HANDOFF_UNPROVEN_NO_RETRY' }
        }
        $facts=if($null -eq $native){$null}else{@{exitCode=$native.ExitCode;timedOut=$native.TimedOut;terminationFailed=$native.TerminationFailed;outputDrainTimedOut=$native.OutputDrainTimedOut;overflow=$native.Overflow}}
        $result=[ordered]@{schemaVersion=1;observedUtc=[DateTimeOffset]::UtcNow.ToString('o');identityDigest=$digest;state=$state;originalOwnerExitVerified=$true;connectInvoked=$connectInvoked;native=$facts;mcpProbeState=$mcpProbeState;replacementOwner=$replacementIdentity;replayAllowed=$false;webDiscoveryVerified=$false;persistentOwnerQualification='CALLER_PREREQUISITE'}
        Write-CatDeskDurableBytes ($base+'.result.json') ([Text.Encoding]::UTF8.GetBytes(($result|ConvertTo-Json -Depth 5 -Compress)))
        return [pscustomobject]$result
    } finally {
        if($null -ne $replacementPin){$replacementPin.Dispose()}
        if($null -ne $replacement){$replacement.Dispose()}
        if($null -ne $profilePin){$profilePin.Dispose()}
        if($null -ne $adminPin){$adminPin.Dispose()}
        if($null -ne $clientPin){$clientPin.Dispose()}
        if($leaseReferenced){$leaseHandle.DangerousRelease()}
    }
}

function Assert-SecureMcpClientQuiescent {
    param([string]$ClientPath)
    # The one canonical native client may not have an unaccounted live owner.
    $name=[IO.Path]::GetFileName($ClientPath).Replace("'","''")
    foreach($process in @(Get-CimInstance Win32_Process -Filter ("Name='"+$name+"'") -ErrorAction Stop)){
        if([string]::IsNullOrWhiteSpace([string]$process.ExecutablePath) -or
            [string]$process.ExecutablePath -ieq $ClientPath){
            throw 'SECURE_MCP_RECONNECT_RECOVERY_OWNER_PRESENT'
        }
    }
}

function Invoke-SecureMcpStoppedRuntimeRecovery {
    # A new stopped-transport lifecycle, not replay of the old stop/connect.
    # The exact old terminal record stays immutable; one linked recovery fence
    # is published before the sole new native start. No project task is resent.
    param([string]$Root,[IO.FileStream]$LifecycleLease,$Canonical,$Local,$Backend,
        [string]$ClientPath,[string]$PriorResultSha256)
    $rootPath=Resolve-CatDeskRecoveryRoot $Root
    $digest=Get-SecureMcpReconnectIdentityDigest $RuntimeAlias $TunnelId $ExpectedRuntimeOwnerPid $ExpectedRuntimeOwnerCreatedUtc
    $base=Join-Path $rootPath ('.catdesk\recovery-evidence\secure-mcp-reconnect-'+$digest)
    $pins=[Collections.Generic.List[IO.FileStream]]::new()
    $leaseReferenced=$false;$leaseHandle=$null;$replacement=$null;$replacementPin=$null
    $profilePin=$null;$native=$null;$replacementIdentity=$null;$probe=$null
    $connectInvoked=$false;$failureCategory=$null;$phase='PREFLIGHT'
    try {
        $leasePath=Join-Path $rootPath '.catdesk\release-pair-control\stopped-owner.lock'
        if($null -eq $LifecycleLease -or !$LifecycleLease.CanRead -or !$LifecycleLease.CanWrite -or
            $LifecycleLease.SafeFileHandle.IsClosed -or
            ![IO.Path]::GetFullPath($LifecycleLease.Name).Equals([IO.Path]::GetFullPath($leasePath),[StringComparison]::OrdinalIgnoreCase)){
            throw 'SECURE_MCP_RECONNECT_LIFECYCLE_LEASE_REQUIRED'
        }
        $leaseHandle=$LifecycleLease.SafeFileHandle;$leaseHandle.DangerousAddRef([ref]$leaseReferenced)
        foreach($suffix in @('.recovery.intent.json','.recovery.result.json','.recovery.native.stdout','.recovery.native.stderr')){
            $leaf=Assert-CatDeskRecoveryContainedPath $rootPath ($base+$suffix) 'stopped transport recovery' -AllowMissingLeaf
            if(Test-Path -LiteralPath $leaf){throw 'SECURE_MCP_RECONNECT_RECOVERY_EXISTS_NO_RETRY'}
        }
        $read={
            param([string]$Suffix)
            $path=Assert-CatDeskRecoveryContainedPath $rootPath ($base+$Suffix) 'original reconnect evidence'
            $pin=Open-LocalMcpBearerFile -Path $path -RequiredPath $path;$pins.Add($pin)
            if($pin.Length -lt 2 -or $pin.Length -gt 65536){throw 'SECURE_MCP_RECONNECT_RECOVERY_REFERENCE_UNPROVEN'}
            $hash=(Get-FileHash -InputStream $pin -Algorithm SHA256).Hash.ToLowerInvariant();$pin.Position=0
            $reader=[IO.StreamReader]::new($pin,[Text.UTF8Encoding]::new($false,$true),$false,4096,$true)
            try{$value=ConvertFrom-CatDeskLiteralJson ($reader.ReadToEnd())}finally{$reader.Dispose();$pin.Position=0}
            [pscustomobject]@{value=$value;sha256=$hash;file=$pin}
        }
        $intent=& $read '.json';$exit=& $read '.owner-exit.json';$previous=& $read '.result.json';$armed=& $read '.connect.json'
        if($PriorResultSha256 -cnotmatch '\A[a-f0-9]{64}\z' -or $previous.sha256 -cne $PriorResultSha256 -or
            $intent.value.schemaVersion -ne 1 -or $intent.value.identityDigest -cne $digest -or
            $intent.value.phase -cne 'ORIGINAL_OWNER_STOP_ARMED' -or $intent.value.scope -cne 'EXACT_RETAINED_PROCESS_ONLY' -or
            [long]$intent.value.originalOwner.pid -ne $ExpectedRuntimeOwnerPid -or
            [long]$intent.value.originalOwner.createdUtcTicks -ne [DateTimeOffset]::Parse($ExpectedRuntimeOwnerCreatedUtc).UtcTicks -or
            $intent.value.originalOwner.image -ine $ClientPath -or
            $exit.value.identityDigest -cne $digest -or $exit.value.phase -cne 'ORIGINAL_OWNER_EXIT_VERIFIED' -or
            $exit.value.originalOwnerExitVerified -isnot [bool] -or !$exit.value.originalOwnerExitVerified -or
            $previous.value.schemaVersion -ne 1 -or $previous.value.identityDigest -cne $digest -or
            $previous.value.state -cne 'SECURE_MCP_RECONNECT_HANDOFF_UNPROVEN_NO_RETRY' -or
            $previous.value.originalOwnerExitVerified -isnot [bool] -or !$previous.value.originalOwnerExitVerified -or
            $previous.value.connectInvoked -isnot [bool] -or !$previous.value.connectInvoked -or
            $null -ne $previous.value.native -or $null -ne $previous.value.replacementOwner -or
            $armed.value.identityDigest -cne $digest -or $armed.value.phase -cne 'SAME_ALIAS_CONNECT_ARMED'){
            throw 'SECURE_MCP_RECONNECT_RECOVERY_REFERENCE_UNPROVEN'
        }
        foreach($record in @($intent.value,$exit.value,$previous.value,$armed.value)){
            if(($record.schemaVersion -isnot [int] -and $record.schemaVersion -isnot [long]) -or $record.schemaVersion -ne 1){throw 'SECURE_MCP_RECONNECT_RECOVERY_REFERENCE_UNPROVEN'}
            if($record.replayAllowed -isnot [bool] -or $record.replayAllowed){throw 'SECURE_MCP_RECONNECT_RECOVERY_REFERENCE_UNPROVEN'}
        }
        if($previous.value.webDiscoveryVerified -isnot [bool] -or $previous.value.webDiscoveryVerified){
            throw 'SECURE_MCP_RECONNECT_RECOVERY_REFERENCE_UNPROVEN'
        }
        $clientPin=Open-LocalMcpBearerClient -Path $ClientPath;$pins.Add($clientPin);$clientPin.Position=0
        if((Get-FileHash -InputStream $clientPin -Algorithm SHA256).Hash.ToLowerInvariant() -cne $ExpectedTunnelClientSha256){
            throw 'SECURE_MCP_RECONNECT_CLIENT_CHANGED'
        }
        $admission=Open-LocalMcpBearerConfig -Path $ConfigPath -RequireCanonicalListener -CanonicalWorkspace $rootPath
        $pins.Add($admission.File)
        if($admission.Endpoint.Uri -cne $Local.Uri -or !$ForwardLocalMcpBearer -or
            $Canonical.Sha256 -cne $ExpectedBackendSha256 -or
            !(Test-ReconnectBackendOwner $Local $Canonical $Backend -OwnerMode 'BACKEND_ONLY')){
            throw 'SECURE_MCP_RECONNECT_BACKEND_OWNER_UNPROVEN'
        }
        if([string]::IsNullOrWhiteSpace([Environment]::GetEnvironmentVariable('CONTROL_PLANE_API_KEY','Process'))){
            throw 'SECURE_MCP_RECONNECT_RUNTIME_KEY_UNAVAILABLE'
        }
        $authorization=Get-LocalMcpRuntimeAuthorization -ForwardBearer $true
        $headers=Get-LocalMcpProbeHeaders -LocalMcp $Local
        if($headers.Authorization -cne $authorization){throw 'SECURE_MCP_RECONNECT_BEARER_MISMATCH'}
        Assert-SecureMcpClientQuiescent $ClientPath
        $status=Read-ReconnectRuntimeStatus -ClientPath $ClientPath -Target $Local.Uri
        if($status.process_running){throw 'SECURE_MCP_RECONNECT_RECOVERY_OWNER_PRESENT'}
        $expectedProfile=Join-Path $status.profile_dir ($ProfileName+'.yaml')
        if([IO.Path]::GetFullPath($status.profile_path) -ine [IO.Path]::GetFullPath($expectedProfile)){
            throw 'SECURE_MCP_RECONNECT_PROFILE_UNSUPPORTED'
        }
        $profilePin=Open-LocalMcpBearerFile -Path $status.profile_path -RequiredPath $expectedProfile
        $binding=Assert-SecureMcpExistingRuntimeProfile -File $profilePin -Status $status -Target $Local.Uri
        $profileHash=(Get-FileHash -InputStream $profilePin -Algorithm SHA256).Hash.ToLowerInvariant();$profilePin.Position=0
        $archivePath=Assert-CatDeskRecoveryContainedPath $rootPath ($base+'.profile.original') 'original profile archive'
        $archive=Open-LocalMcpBearerFile $archivePath $archivePath;$pins.Add($archive)
        if($archive.Length -ne $profilePin.Length -or (Get-FileHash -InputStream $archive -Algorithm SHA256).Hash.ToLowerInvariant() -cne $profileHash -or
            $armed.value.profileSha256 -cne $profileHash){throw 'SECURE_MCP_RECONNECT_RECOVERY_PROFILE_CHANGED'}
        $admin=Open-LocalMcpBearerFile $status.admin_profile_path $status.admin_profile_path;$pins.Add($admin)
        Assert-SecureMcpAdminProfileBinding -File $admin -Status $status -ProfileBinding $binding
        $adminHash=(Get-FileHash -InputStream $admin -Algorithm SHA256).Hash
        # Recheck under the same lifecycle lease immediately before one new start.
        Assert-SecureMcpClientQuiescent $ClientPath
        $check=Read-ReconnectRuntimeStatus -ClientPath $ClientPath -Target $Local.Uri
        if($check.process_running -or $check.profile_path -cne $status.profile_path -or
            $check.profile_dir -cne $status.profile_dir -or $check.admin_profile -cne $status.admin_profile -or
            $check.admin_profile_path -cne $status.admin_profile_path){
            throw 'SECURE_MCP_RECONNECT_RECOVERY_OWNER_PRESENT'
        }
        $started=[DateTime]::UtcNow
        $recoveryIntent=[ordered]@{schemaVersion=1;phase='STOPPED_TRANSPORT_RECOVERY_ARMED';identityDigest=$digest;
            priorResultSha256=$PriorResultSha256;observedUtc=$started.ToString('o');
            scope='NEW_STOPPED_TRANSPORT_START_ORIGINAL_OUTCOME_PRESERVED';stopInvoked=$false;replayAllowed=$false}
        Write-CatDeskDurableBytes ($base+'.recovery.intent.json') ([Text.Encoding]::UTF8.GetBytes(($recoveryIntent|ConvertTo-Json -Compress)))
        try {
            $phase='CONNECT_FUNCTION_ENTERED';$connectInvoked=$true;$profilePin.Dispose();$profilePin=$null
            $native=Connect-Runtime -ClientPath $ClientPath -McpConfig $null -ExistingProfileDirectory $status.profile_dir -ExistingAdminProfile $status.admin_profile -ReturnNativeReceipt -CanonicalWorkspace $rootPath
            $phase='NATIVE_RETURNED'
            Write-CatDeskDurableBytes ($base+'.recovery.native.stdout') ([Text.Encoding]::UTF8.GetBytes($native.Stdout))
            Write-CatDeskDurableBytes ($base+'.recovery.native.stderr') ([Text.Encoding]::UTF8.GetBytes($native.Stderr))
            if($native.TimedOut -or $native.TerminationFailed -or $native.OutputDrainTimedOut -or $native.Overflow -or $native.ExitCode -ne 0){
                throw 'SECURE_MCP_RECONNECT_CONNECT_UNPROVEN_NO_RETRY'
            }
            $receipt=ConvertFrom-CatDeskLiteralJson $native.Stdout
            if($receipt.alias -cne $RuntimeAlias -or $receipt.tunnel.id -cne $TunnelId -or
                $receipt.profile_name -cne $ProfileName -or $receipt.profile_path -cne $status.profile_path -or
                $receipt.profile_dir -cne $status.profile_dir -or $receipt.admin_profile -cne $status.admin_profile -or
                $receipt.admin_profile_path -cne $status.admin_profile_path -or $receipt.mode -cne 'process' -or
                $receipt.launched -isnot [bool] -or !$receipt.launched -or
                $receipt.already_running -isnot [bool] -or $receipt.already_running -or
                $receipt.started -isnot [bool] -or !$receipt.started -or $receipt.pid -le 0 -or $receipt.process.pid -ne $receipt.pid){
                throw 'SECURE_MCP_RECONNECT_NATIVE_RECEIPT_UNPROVEN_NO_RETRY'
            }
            $after=Read-ReconnectRuntimeStatus -ClientPath $ClientPath -Target $Local.Uri
            if(!$after.process_running -or $after.process.pid -ne $receipt.pid -or
                $after.profile_path -cne $status.profile_path -or $after.profile_dir -cne $status.profile_dir -or
                $after.admin_profile -cne $status.admin_profile -or $after.admin_profile_path -cne $status.admin_profile_path){
                throw 'SECURE_MCP_RECONNECT_NEW_OWNER_CHANGED_NO_RETRY'
            }
            $replacement=Get-ReconnectRuntimeOwner -Status $after -ClientPath $ClientPath
            $created=$replacement.StartTime.ToUniversalTime()
            if($created -lt $started -or $created -gt [DateTime]::UtcNow){throw 'SECURE_MCP_RECONNECT_NEW_OWNER_UNPROVEN_NO_RETRY'}
            Initialize-SecureMcpRetainedOwnerType
            $replacementPin=[CatDesk.SecureMcp.RetainedOwnerV1]::Pin($replacement,$replacement.Id,$created.Ticks,$ClientPath)
            $replacementIdentity=@{pid=$replacement.Id;createdUtc=$created.ToString('o')}
            if($replacementPin.VerifyExit() -or
                (Get-FileHash -LiteralPath $status.profile_path -Algorithm SHA256).Hash.ToLowerInvariant() -cne $profileHash -or
                (Get-FileHash -LiteralPath $status.admin_profile_path -Algorithm SHA256).Hash -cne $adminHash -or
                !(Test-ReconnectBackendOwner $Local $Canonical $Backend -OwnerMode 'BACKEND_ONLY')){
                throw 'SECURE_MCP_RECONNECT_POST_CONNECT_STATE_CHANGED_NO_RETRY'
            }
            $probe=Get-ReconnectMcpProbeState $after
            if($after.healthy -isnot [bool] -or !$after.healthy -or $after.ready -isnot [bool] -or !$after.ready -or
                $probe -cne 'SECURE_MCP_RECONNECT_RUNTIME_READY'){
                throw 'SECURE_MCP_RECONNECT_NEW_OWNER_MCP_UNVERIFIED_NO_RETRY'
            }
            $phase='REPLACEMENT_VERIFIED';$state='SECURE_MCP_RECONNECT_RECOVERED_RUNTIME_READY'
        }catch{
            $failureCategory=$_.Exception.GetBaseException().Message
            if($failureCategory -cnotmatch '\A(?:SECURE_MCP_RECONNECT_|LOCAL_MCP_)[A-Z0-9_]{1,100}\z'){$failureCategory='UNCLASSIFIED_PRIVATE_EXCEPTION'}
            $state=if($failureCategory -cmatch '\ASECURE_MCP_RECONNECT_'){$failureCategory}else{'SECURE_MCP_RECONNECT_RECOVERY_UNPROVEN_NO_RETRY'}
        }
        $facts=if($null -eq $native){$null}else{@{exitCode=$native.ExitCode;timedOut=$native.TimedOut;terminationFailed=$native.TerminationFailed;outputDrainTimedOut=$native.OutputDrainTimedOut;overflow=$native.Overflow}}
        $result=[ordered]@{schemaVersion=1;observedUtc=[DateTimeOffset]::UtcNow.ToString('o');identityDigest=$digest;
            priorResultSha256=$PriorResultSha256;originalOutcomePreserved=$true;state=$state;phase=$phase;failureCategory=$failureCategory;
            originalOwnerExitVerified=$true;stopInvoked=$false;connectInvoked=$connectInvoked;native=$facts;mcpProbeState=$probe;
            replacementOwner=$replacementIdentity;replayAllowed=$false;webDiscoveryVerified=$false}
        Write-CatDeskDurableBytes ($base+'.recovery.result.json') ([Text.Encoding]::UTF8.GetBytes(($result|ConvertTo-Json -Depth 5 -Compress)))
        return [pscustomobject]$result
    }finally{
        if($null -ne $replacementPin){$replacementPin.Dispose()}
        if($null -ne $replacement){$replacement.Dispose()}
        if($null -ne $profilePin){$profilePin.Dispose()}
        foreach($pin in $pins){$pin.Dispose()}
        if($leaseReferenced){$leaseHandle.DangerousRelease()}
    }
}

function Test-ReconnectBackendOwner {
    param($Local, $Canonical, $Expected, [ValidateSet('BACKEND_ONLY','FULL_STACK')][string]$OwnerMode = 'BACKEND_ONLY')
    $Current = Get-LoopbackCatDeskListener -Port $Local.Port -Canonical $Canonical
    if ($null -eq $Current -or $null -eq $Expected -or -not $Current.MatchesCanonical -or $Current.OwnerMode -cne $OwnerMode -or
        $Current.Pid -ne $Expected.Pid -or $Current.CreationTimeUtc -cne $Expected.CreationTimeUtc) { return $false }
    $daemons = @(Get-CatDeskDaemonProcessCandidates -Canonical $Canonical)
    return ($daemons.Count -eq 1 -and $daemons[0].MatchesCanonical -and
        $daemons[0].Pid -eq $Current.Pid -and $daemons[0].CreationTimeUtc -ceq $Current.CreationTimeUtc -and
        (Get-LocalMcpReadiness -LocalMcp $Local -Canonical $Canonical -RequireBearer).Ready)
}

function Get-ReconnectMcpProbeState {
    param($Status)
    # The registered alias's direct probe avoids the client's fallback to
    # another runtime. Top-level readiness also accepts auth challenges.
    $probe = $Status
    foreach ($name in @('local', 'health', 'readyz')) {
        if ($null -eq $probe) { break }
        $property = $probe.PSObject.Properties[$name]
        if ($null -eq $property) { $probe = $null; break }
        $probe = $property.Value
    }
    if ($null -eq $probe -or @($probe.PSObject.Properties.Name) -notcontains 'body' -or
        @($probe.PSObject.Properties.Name) -notcontains 'ok' -or @($probe.PSObject.Properties.Name) -notcontains 'status' -or
        $probe.ok -isnot [bool] -or -not $probe.ok -or $probe.status -ne 200 -or
        $probe.body -isnot [string] -or $probe.body.Length -gt 1024) {
        return 'SECURE_MCP_RECONNECT_MCP_PROBE_UNVERIFIED_NO_RETRY'
    }
    switch -CaseSensitive (Get-CatDeskRuntimeMcpReadyBodyGate -Body $probe.body) {
        'READY' { return 'SECURE_MCP_RECONNECT_RUNTIME_READY' }
        'MCP_AUTH_REQUIRED' { return 'SECURE_MCP_RECONNECT_MCP_AUTH_REQUIRED_NO_RETRY' }
        'MCP_PROBE_TIMED_OUT' { return 'SECURE_MCP_RECONNECT_MCP_PROBE_TIMED_OUT_NO_RETRY' }
        default { return 'SECURE_MCP_RECONNECT_MCP_PROBE_UNVERIFIED_NO_RETRY' }
    }
}

function Get-ReconnectDisposition {
    param($Status, $Original, [string]$Attempt, [string]$Result, [bool]$Execute)
    if ((Test-Path -LiteralPath $Attempt) -or (Test-Path -LiteralPath $Result)) {
        return 'SECURE_MCP_RECONNECT_ATTEMPT_EXISTS_NO_RETRY'
    }
    if ($Original.HasExited -or -not $Status.process_running -or $Status.process.pid -ne $Original.Id) {
        return 'SECURE_MCP_RECONNECT_OWNER_CHANGED'
    }
    $probe = Get-ReconnectMcpProbeState $Status
    if ($Status.healthy -and $Status.ready -and $probe -ceq 'SECURE_MCP_RECONNECT_RUNTIME_READY') {
        return 'SECURE_MCP_RECONNECT_EXISTING_RUNTIME_READY'
    }
    # The native stop operation re-resolves the alias. Even a pinned original
    # process and a CatDesk lease cannot constrain which instance it stops.
    if ($Execute) { return 'SECURE_MCP_RECONNECT_CONDITIONAL_STOP_UNAVAILABLE' }
    if ($probe -ceq 'SECURE_MCP_RECONNECT_RUNTIME_READY') { return 'SECURE_MCP_RECONNECT_MCP_PROBE_UNVERIFIED_NO_RETRY' }
    return $probe
}

function New-ReconnectPreflightResult {
    param([ValidatePattern('\ASECURE_MCP_RECONNECT_[A-Z_0-9]{1,80}\z')][string]$State)
    # This is the non-mutating result for inspection or pre-admission refusal.
    # Available source capabilities do not qualify the actual caller or grant
    # a stop. Execution has a separate host, scope and lease admission path.
    $layer = 'CONFIGURATION_OR_OWNERSHIP_UNPROVEN'
    $next = 'RECONCILE_RECORDED_STATE'
    switch -CaseSensitive ($State) {
        'SECURE_MCP_RECONNECT_EXISTING_RUNTIME_READY' { $layer='NONE'; $next='VERIFY_FRESH_WEB_CALL' }
        'SECURE_MCP_RECONNECT_MCP_AUTH_REQUIRED_NO_RETRY' { $layer='RUNTIME_TO_LOCAL_MCP_AUTH'; $next='QUALIFY_PERSISTENT_EXECUTOR_AND_PUBLIC_HANDOFF_ADMISSION' }
        'SECURE_MCP_RECONNECT_CONDITIONAL_STOP_UNAVAILABLE' { $layer='RUNTIME_OWNER_HANDOFF'; $next='QUALIFY_PERSISTENT_EXECUTOR_AND_PUBLIC_HANDOFF_ADMISSION' }
        'SECURE_MCP_RECONNECT_MCP_PROBE_TIMED_OUT_NO_RETRY' { $layer='RUNTIME_MCP_PROBE'; $next='INSPECT_RETAINED_PROBE_FAILURE' }
        'SECURE_MCP_RECONNECT_MCP_PROBE_UNVERIFIED_NO_RETRY' { $layer='RUNTIME_MCP_PROBE'; $next='INSPECT_RETAINED_PROBE_FAILURE' }
        'SECURE_MCP_RECONNECT_BACKEND_OWNER_UNPROVEN' { $layer='LOCAL_BACKEND_OWNERSHIP'; $next='QUALIFY_LOCAL_BACKEND_OWNER' }
        'SECURE_MCP_RECONNECT_ATTEMPT_EXISTS_NO_RETRY' { $layer='RETAINED_RECONNECT_TRANSACTION'; $next='RECONCILE_ORIGINAL_ATTEMPT_NO_REPLAY' }
        'SECURE_MCP_RECONNECT_RECOVERY_REQUIRES_EXECUTION_ADMISSION' { $layer='STOPPED_NATIVE_RUNTIME_WITH_PRESERVED_FAILURE'; $next='QUALIFY_EXACT_LINKED_RECOVERY_THROUGH_EXISTING_OWNER' }
        'SECURE_MCP_RECONNECT_RECOVERY_REFERENCE_UNPROVEN' { $layer='RETAINED_RECONNECT_TRANSACTION'; $next='VERIFY_EXACT_TERMINAL_RESULT_WITHOUT_WRITES' }
        'SECURE_MCP_RECONNECT_RECOVERY_OWNER_PRESENT' { $layer='RUNTIME_OWNERSHIP'; $next='PRESERVE_ACTIVE_OWNER_AND_INSPECT_READ_ONLY' }
        'SECURE_MCP_RECONNECT_RECOVERY_EXISTS_NO_RETRY' { $layer='RETAINED_RECOVERY_TRANSACTION'; $next='RECONCILE_LINKED_RECOVERY_WITHOUT_RETRY' }
        'SECURE_MCP_RECONNECT_NATIVE_STATE_UNAVAILABLE' { $layer='RUNTIME_LOCAL_STATE'; $next='VERIFY_EXISTING_NATIVE_STATE_ROOT' }
        'SECURE_MCP_RECONNECT_NATIVE_STATE_CHANGED' { $layer='RUNTIME_BINDING'; $next='RECONCILE_EXISTING_NATIVE_BINDING' }
        'SECURE_MCP_RECONNECT_ADMIN_PROFILE_UNSUPPORTED' { $layer='RUNTIME_BINDING'; $next='RECONCILE_EXISTING_NATIVE_BINDING' }
        'SECURE_MCP_RECONNECT_PROFILE_REGENERATION_UNPROVEN' { $layer='RUNTIME_PROFILE_COMPATIBILITY'; $next='RECONCILE_EXISTING_PROFILE_WITHOUT_STOP_OR_REWRITE' }
        'SECURE_MCP_RECONNECT_POWERSHELL_75_REQUIRED' { $layer='EXECUTION_HOST'; $next='USE_QUALIFIED_POWERSHELL_75_OR_NEWER' }
        'SECURE_MCP_RECONNECT_NATIVE_PROFILE_BINDING_UNPROVEN' { $layer='RUNTIME_PROFILE_BINDING'; $next='RECONCILE_EXISTING_NATIVE_BINDING' }
    }
    [ordered]@{
        mode='reconnect'; state=$State; scope='READ_ONLY_PREFLIGHT'
        failedLayer=$layer; nextOperation=$next
        ownerConditionalStopSupported=$true; lifecycleMutationImplemented=$true
        internalHandoffCodePresent=$true; publicHandoffAdmissionImplemented=$true; persistentExecutorQualified=$false
        sameAliasConnectReloadsRunningOwner=$false
        clientUpgradeAloneReconcilesLegacyOwner=$false
        stopInvoked=$false; connectInvoked=$false
        operatorActionReady=$false; webDiscoveryVerified=$false
    }
}

function Assert-SecureMcpFrozenReconnectInvocation {
    param($Frozen,[Collections.IDictionary]$Actual,[string]$PacketPath,[string]$PacketSha256)
    $required=@('Mode','RuntimeAlias','ProfileName','TunnelId','TunnelClientPath','ExpectedTunnelClientSha256','ExpectedBackendSha256','ExpectedRuntimeOwnerPid','ExpectedRuntimeOwnerCreatedUtc','ReconnectWorkspace','ConfigPath','ForwardLocalMcpBearer')
    $optional=@('RuntimeCommandTimeoutSeconds','LegacyDirectManaged','RecoverStoppedSameAlias','ExpectedReconnectResultSha256')
    $names=@($Frozen.PSObject.Properties.Name)
    if(@($required|Where-Object{$_ -cnotin $names}).Count -ne 0 -or @($names|Where-Object{$_ -cnotin ($required+$optional)}).Count -ne 0){throw 'SECURE_MCP_RECONNECT_TASK_FROZEN_SCHEMA_INVALID'}
    if($null -eq $Actual -or @($Actual.Keys|Where-Object{$_ -cnotin ($names+$optional+@('ExecuteReconnect','ScheduledOwnerPacketPath','ScheduledOwnerPacketSha256'))}).Count -ne 0){throw 'SECURE_MCP_RECONNECT_TASK_INVOCATION_MISMATCH'}
    foreach($name in $names){
        if(!$Actual.Contains($name)){throw 'SECURE_MCP_RECONNECT_TASK_INVOCATION_MISMATCH'}
        $expected=$Frozen.$name;$observed=$Actual[$name];$same=$false
        if($expected -is [string]){$same=$observed -is [string] -and $expected -ceq $observed}
        elseif($expected -is [bool]){$same=$observed -is [bool] -and $expected -eq $observed}
        elseif($expected -is [int] -or $expected -is [long]){$same=($observed -is [int] -or $observed -is [long]) -and [long]$expected -eq [long]$observed}
        if(!$same){throw 'SECURE_MCP_RECONNECT_TASK_INVOCATION_MISMATCH'}
    }
    if($Frozen.Mode -cne 'reconnect' -or $Actual['ExecuteReconnect'] -isnot [bool] -or !$Actual['ExecuteReconnect'] -or
        $Actual['ScheduledOwnerPacketPath'] -cne $PacketPath -or $Actual['ScheduledOwnerPacketSha256'] -cne $PacketSha256 -or
        $Actual['LegacyDirectManaged'] -isnot [bool] -or $Actual['LegacyDirectManaged'] -or
        $Actual['RuntimeCommandTimeoutSeconds'] -isnot [int] -and $Actual['RuntimeCommandTimeoutSeconds'] -isnot [long]){
        throw 'SECURE_MCP_RECONNECT_TASK_INVOCATION_MISMATCH'
    }
    if('RuntimeCommandTimeoutSeconds' -cnotin $names -and [long]$Actual['RuntimeCommandTimeoutSeconds'] -ne 15){throw 'SECURE_MCP_RECONNECT_TASK_INVOCATION_MISMATCH'}
    $recovery=$Frozen.PSObject.Properties['RecoverStoppedSameAlias']
    if($null -ne $recovery -and $recovery.Value -isnot [bool]){throw 'SECURE_MCP_RECONNECT_TASK_FROZEN_SCHEMA_INVALID'}
    if($null -ne $recovery -and $recovery.Value){
        if('ExpectedReconnectResultSha256' -cnotin $names -or $Frozen.ExpectedReconnectResultSha256 -cnotmatch '\A[a-f0-9]{64}\z'){
            throw 'SECURE_MCP_RECONNECT_TASK_FROZEN_SCHEMA_INVALID'
        }
    }else{
        if(($Actual.Contains('RecoverStoppedSameAlias') -and ($Actual['RecoverStoppedSameAlias'] -isnot [bool] -or $Actual['RecoverStoppedSameAlias'])) -or
            ($Actual.Contains('ExpectedReconnectResultSha256') -and $Actual['ExpectedReconnectResultSha256'] -cne '')){
            throw 'SECURE_MCP_RECONNECT_TASK_INVOCATION_MISMATCH'
        }
    }
}

function Assert-SecureMcpOwnerInvocationEntry {
    param($Entry,[Collections.IDictionary]$Expected)
    if($Entry.scope -cne 'EXACT_FROZEN_OWNER_TASK' -or
        $Entry.packetSha256 -cne $Expected.packetSha256 -or $Entry.intentSha256 -cne $Expected.intentSha256 -or
        $Entry.startRequestSha256 -cne $Expected.startRequestSha256 -or $Entry.taskDefinitionSha256 -cne $Expected.taskDefinitionSha256 -or
        ($Entry.pid -isnot [int] -and $Entry.pid -isnot [long]) -or [long]$Entry.pid -ne $Expected.pid -or
        $Entry.createdUtc -isnot [string] -or [DateTimeOffset]::Parse($Entry.createdUtc).UtcTicks -ne $Expected.createdTicks -or
        [Guid]::Parse($Entry.taskInstanceGuid) -ne $Expected.instanceGuid -or
        $Entry.taskEngineIdentityVerified -isnot [bool] -or !$Entry.taskEngineIdentityVerified -or
        ($Entry.enginePid -isnot [int] -and $Entry.enginePid -isnot [long]) -or [int]$Entry.enginePid -ne $Expected.enginePid -or
        $Entry.engineRelationship -cne $Expected.engineRelationship){
        throw 'SECURE_MCP_RECONNECT_TASK_OWNER_ENTRY_UNPROVEN'
    }
}

function Test-SecureMcpQualifiedScheduledHost {
    # Explicit alternative to the general no-Job host predicate. It is limited
    # to this exact reviewed task adapter and the actual qualified child lifetime.
    # It grants no release, installation or project/task execution authority.
    param([string]$PacketPath,[string]$PacketSha256,[string]$ControllerPath,[ValidateSet('Qualification','Reconnect')][string]$RequiredPurpose='Reconnect',[Collections.IDictionary]$ActualInvocation=$null)
    $pins=[Collections.Generic.List[IO.FileStream]]::new();$com=@()
    $require={param([bool]$Value,[string]$Code)if(!$Value){throw $Code}}
    $open={param([string]$Path,[string]$Hash)
        $item=Get-Item -LiteralPath $Path -Force -ErrorAction Stop
        & $require ($item -is [IO.FileInfo] -and !($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) 'SECURE_MCP_RECONNECT_TASK_PROOF_FILE_UNPROVEN'
        $file=[IO.File]::Open($item.FullName,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::Read);$pins.Add($file)
        & $require ((Get-FileHash -InputStream $file).Hash.ToLowerInvariant() -ceq $Hash) 'SECURE_MCP_RECONNECT_TASK_PROOF_HASH_CHANGED'
        $file.Position=0
    }
    try{
        & $require ([IO.Path]::IsPathRooted($PacketPath) -and $PacketSha256 -cmatch '\A[a-f0-9]{64}\z') 'SECURE_MCP_RECONNECT_TASK_PROOF_REQUIRED'
        & $open $PacketPath $PacketSha256
        $packet=ConvertFrom-CatDeskLiteralJson ([IO.File]::ReadAllText($PacketPath))
        $package=[IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($PacketPath))
        & $require ([IO.Path]::GetFileName($PacketPath) -ceq 'owner-packet.private.json' -and
            $packet.purpose -ceq $(if($RequiredPurpose -ceq 'Reconnect'){'EXISTING_SAME_ALIAS_RECONNECT_ONCE'}else{'QUALIFY_INDEPENDENT_OWNER_ONCE'}) -and
            [long]$packet.expiresUtc -gt [DateTimeOffset]::UtcNow.ToUnixTimeSeconds() -and
            $packet.taskName -cmatch '\ACatDesk\.SecureMcp\.Once\.[a-f0-9]{16}\z') 'SECURE_MCP_RECONNECT_TASK_PROOF_SCOPE_INVALID'
        $wrapper=Join-Path $package 'invoke-reviewed-secure-mcp-owner-once.ps1'
        & $require ($packet.wrapperSha256 -ceq 'a5ee7fc0a84e49372cfe723eac7ea7f1d965b55e60cd1df2c649b2a2d15190e6') 'SECURE_MCP_RECONNECT_TASK_ADAPTER_UNREVIEWED'
        & $open $wrapper 'a5ee7fc0a84e49372cfe723eac7ea7f1d965b55e60cd1df2c649b2a2d15190e6'
        & $require ($packet.ownedTaskLifetimeReceiptSha256 -ceq '91d0fff48cfd2736a97dfcbbd4af8ef86b5f0cf2f26184682e234fcf53279c9b') 'SECURE_MCP_RECONNECT_TASK_LIFETIME_UNQUALIFIED'
        $lifetimePath=Join-Path $package 'ordinary-child-qualification.private.json'
        & $open $lifetimePath '91d0fff48cfd2736a97dfcbbd4af8ef86b5f0cf2f26184682e234fcf53279c9b'
        $lifetime=ConvertFrom-CatDeskLiteralJson ([IO.File]::ReadAllText($lifetimePath))
        $sid=[Security.Principal.WindowsIdentity]::GetCurrent().User.Value
        & $require ($packet.expectedUserSid -ceq $sid -and $packet.hostSha256 -ceq $lifetime.hostSha256 -and
            [Diagnostics.Process]::GetCurrentProcess().MainModule.FileName -ceq $packet.hostPath) 'SECURE_MCP_RECONNECT_TASK_HOST_CHANGED'
        & $open $packet.hostPath $packet.hostSha256
        & $open (Join-Path $package 'manifest.private.json') $packet.controllerManifestSha256
        $manifest=ConvertFrom-CatDeskLiteralJson ([IO.File]::ReadAllText((Join-Path $package 'manifest.private.json')))
        & $require (($manifest.scope -ceq 'INERT_EXACT_REVIEWED_CONTROLLER_PACKAGE_NOT_PRODUCTION_INSTALL' -or
             ($RequiredPurpose -ceq 'Qualification' -and $manifest.scope -ceq 'INERT_QUALIFICATION_CONTROLLER_PACKAGE_NOT_PRODUCTION_INSTALL')) -and
            $manifest.sourceCommit -ceq $packet.controllerSourceCommit -and $manifest.files.Count -eq 4 -and
            [IO.Path]::GetFullPath($ControllerPath) -ceq (Join-Path $package 'controller/scripts/setup-secure-mcp.ps1')) 'SECURE_MCP_RECONNECT_TASK_CONTROLLER_UNPROVEN'
        foreach($relative in @('scripts/setup-secure-mcp.ps1','scripts/start-catdesk-stack.ps1','scripts/catdesk-release-recovery.ps1','scripts/query-catdesk-windows-inventory.ps1')){
            $entry=@($manifest.files|Where-Object{$_.path -ceq $relative});& $require ($entry.Count -eq 1) 'SECURE_MCP_RECONNECT_TASK_CONTROLLER_UNPROVEN'
            & $open (Join-Path (Join-Path $package 'controller') $relative) $entry[0].sha256
        }
        & $open (Join-Path $package 'reconnect-parameters.private.json') $manifest.parametersSha256
        $frozen=ConvertFrom-CatDeskLiteralJson ([IO.File]::ReadAllText((Join-Path $package 'reconnect-parameters.private.json')))
        if($RequiredPurpose -ceq 'Reconnect'){
            Assert-SecureMcpFrozenReconnectInvocation $frozen $ActualInvocation $PacketPath $PacketSha256
        }
        # Import only fixed read-only predicates from the exact approved adapter;
        # never execute its top-level entry point or caller-selected source.
        $tokens=$null;$errors=$null;$ast=[Management.Automation.Language.Parser]::ParseFile($wrapper,[ref]$tokens,[ref]$errors)
        & $require ($errors.Count -eq 0) 'SECURE_MCP_RECONNECT_TASK_ADAPTER_UNREVIEWED'
        foreach($name in @('Need','Task-Matches','Get-ExactOwnerTask','Find-ExactOwnerRunningTask','Get-OwnerEngineRelationship','Get-OwnerCurrentJobObservation','Read-OwnerEvidence','Assert-OwnerDemandRecords','Get-OwnerDefinitionDigest')){
            $node=$ast.Find({param($n)$n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -ceq $name}.GetNewClosure(),$true)
            & $require ($null -ne $node) 'SECURE_MCP_RECONNECT_TASK_ADAPTER_UNREVIEWED';. ([scriptblock]::Create($node.Extent.Text))
        }
        $arguments=(@('-NoLogo','-NoProfile','-NonInteractive','-WindowStyle','Hidden','-File',$wrapper,'-Mode','owner','-PacketPath',$PacketPath,'-PacketSha256',$PacketSha256)|ForEach-Object{ConvertTo-NativeCommandLineArgument $_}) -join ' '
        $task=Get-ExactOwnerTask $packet.taskName
        & $require ((Task-Matches $task $sid $packet.hostPath $arguments $package) -and [string]$task.State -ceq 'Running') 'SECURE_MCP_RECONNECT_TASK_ACTION_UNPROVEN'
        $service=New-Object -ComObject 'Schedule.Service';$com+=,$service;$service.Connect()
        $folder=$service.GetFolder('\');$com+=,$folder;$registered=$folder.GetTask($packet.taskName);$com+=,$registered
        $running=$service.GetRunningTasks(1);$com+=,$running
        & $require ($running.Count -le 256 -and $registered.Name -ceq $packet.taskName) 'SECURE_MCP_RECONNECT_TASK_INSTANCE_UNPROVEN'
        $items=@();for($index=1;$index -le $running.Count;$index++){$item=$running.Item($index);$com+=,$item;$items+=,$item}
        $active=Find-ExactOwnerRunningTask $items $registered.Name $registered.Path;$active.Refresh()
        & $require ([int]$active.State -eq 4) 'SECURE_MCP_RECONNECT_TASK_INSTANCE_UNPROVEN'
        $own=Get-CimInstance Win32_Process -Filter ('ProcessId='+$PID) -ErrorAction Stop
        $relationship=Get-OwnerEngineRelationship ([int]$active.EnginePID) $PID ([int]$own.ParentProcessId)
        $definition=Get-OwnerDefinitionDigest $packet.taskName $sid $packet.hostPath $arguments $package
        $evidence=Join-Path $package 'owner-attempt'
        $demand=Assert-OwnerDemandRecords $evidence $PacketSha256 $packet.taskName $definition
        $entry=Read-OwnerEvidence (Join-Path $evidence 'owner-entry.private.json')
        $self=[Diagnostics.Process]::GetCurrentProcess()
        try{$created=$self.StartTime.ToUniversalTime().Ticks}finally{$self.Dispose()}
        $expectedEntry=@{packetSha256=$PacketSha256;intentSha256=$demand.intent.sha256;startRequestSha256=$demand.start.sha256;taskDefinitionSha256=$definition;pid=$PID;createdTicks=$created;instanceGuid=[Guid]::Parse([string]$active.InstanceGuid);enginePid=[int]$active.EnginePID;engineRelationship=$relationship}
        Assert-SecureMcpOwnerInvocationEntry $entry.value $expectedEntry
        $coordinator=Get-Process -Id ([int]$demand.intent.value.coordinatorPid) -ErrorAction Stop
        try{
            & $require ($coordinator.Id -ne $PID -and !$coordinator.HasExited -and
                $coordinator.StartTime.ToUniversalTime().Ticks -eq [DateTimeOffset]::Parse($demand.intent.value.coordinatorCreatedUtc).UtcTicks -and
                $coordinator.MainModule.FileName -ceq $packet.hostPath) 'SECURE_MCP_RECONNECT_TASK_COORDINATOR_UNPROVEN'
        }finally{$coordinator.Dispose()}
        $job=Get-OwnerCurrentJobObservation
        & $require ($job.membershipQuerySucceeded -and $job.inJob -and $job.limitsQuerySucceeded -and
            $job.limitFlags -eq 0 -and $job.uiQuerySucceeded -and $job.uiRestrictions -eq 0) 'SECURE_MCP_RECONNECT_TASK_JOB_UNQUALIFIED'
        [pscustomobject]@{Verified=$true;ReconnectEligible=($RequiredPurpose -ceq 'Reconnect');proofPurpose=$RequiredPurpose;state='SECURE_MCP_RECONNECT_QUALIFIED_SCHEDULED_HOST';basis='EXACT_OS_TASK_ZERO_LIMIT_JOB_AND_QUALIFIED_CHILD_LIFETIME';processInJob=$true;outerJobChainProven=$false;engineRelationship=$relationship;credentialReads=0;processActions=0}
    }catch{
        $code=$_.Exception.GetBaseException().Message
        if($code -cnotmatch '\ASECURE_MCP_RECONNECT_[A-Z0-9_]{1,100}\z'){$code='SECURE_MCP_RECONNECT_TASK_PROOF_UNPROVEN'}
        [pscustomobject]@{Verified=$false;ReconnectEligible=$false;proofPurpose=$RequiredPurpose;state=$code;credentialReads=0;processActions=0}
    }finally{
        for($i=$com.Count-1;$i -ge 0;$i--){if([Runtime.InteropServices.Marshal]::IsComObject($com[$i])){[void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($com[$i])}}
        foreach($file in $pins){$file.Dispose()}
    }
}

function Invoke-SecureMcpGuardedExecution {
    # Reuse the existing host proof and release lease. This does not create a
    # persistent owner or treat membership in an arbitrary caller's Job as safe.
    param([string]$Root,[Diagnostics.Process]$Original,$Canonical,$Local,$Backend,[string]$ClientPath)
    $lease=$null;$hostVerified=$false;$transactionEntered=$false
    $emit={param($State,$StopInvoked,$ConnectInvoked,$Entered,$HostVerified)
        [pscustomobject][ordered]@{
            mode='reconnect';state=$State;scope='GUARDED_SAME_ALIAS_EXECUTION'
            executionAttempted=$Entered;independentHostVerified=$HostVerified
            stopInvoked=$StopInvoked;connectInvoked=$ConnectInvoked
            replayAllowed=$false;webDiscoveryVerified=$false
        }
    }
    try {
        if (-not (Test-IndependentBackendHandoffHost)) {
            if([string]::IsNullOrWhiteSpace($ScheduledOwnerPacketPath) -or [string]::IsNullOrWhiteSpace($ScheduledOwnerPacketSha256)){
                return & $emit 'SECURE_MCP_RECONNECT_INDEPENDENT_HOST_REQUIRED' $false $false $false $false
            }
            $actual=@{Mode=$Mode;RuntimeAlias=$RuntimeAlias;ProfileName=$ProfileName;TunnelId=$TunnelId;TunnelClientPath=$TunnelClientPath;ExpectedTunnelClientSha256=$ExpectedTunnelClientSha256;ExpectedBackendSha256=$ExpectedBackendSha256;ExpectedRuntimeOwnerPid=$ExpectedRuntimeOwnerPid;ExpectedRuntimeOwnerCreatedUtc=$ExpectedRuntimeOwnerCreatedUtc;ReconnectWorkspace=$ReconnectWorkspace;ConfigPath=$ConfigPath;ForwardLocalMcpBearer=[bool]$ForwardLocalMcpBearer;ExecuteReconnect=[bool]$ExecuteReconnect;ScheduledOwnerPacketPath=$ScheduledOwnerPacketPath;ScheduledOwnerPacketSha256=$ScheduledOwnerPacketSha256;RuntimeCommandTimeoutSeconds=$RuntimeCommandTimeoutSeconds;LegacyDirectManaged=[bool]$LegacyDirectManaged;RecoverStoppedSameAlias=[bool]$RecoverStoppedSameAlias;ExpectedReconnectResultSha256=$ExpectedReconnectResultSha256}
            $scheduled=Test-SecureMcpQualifiedScheduledHost -PacketPath $ScheduledOwnerPacketPath -PacketSha256 $ScheduledOwnerPacketSha256 -ControllerPath $script:SecureMcpControllerScriptPath -RequiredPurpose Reconnect -ActualInvocation $actual
            if($scheduled.Verified -isnot [bool] -or !$scheduled.Verified){
                return & $emit $scheduled.state $false $false $false $false
            }
            if($scheduled.ReconnectEligible -isnot [bool] -or !$scheduled.ReconnectEligible){
                return & $emit 'SECURE_MCP_RECONNECT_TASK_PURPOSE_NOT_AUTHORIZED' $false $false $false $false
            }
        }
        $hostVerified=$true
        if ($null -eq $Backend -or $Backend.OwnerMode -cne 'BACKEND_ONLY') {
            return & $emit 'SECURE_MCP_RECONNECT_BACKEND_ONLY_REQUIRED' $false $false $false $hostVerified
        }
        try { $lease=Enter-CatDeskStoppedLifecycleLease -Root $Root }
        catch { return & $emit 'SECURE_MCP_RECONNECT_LIFECYCLE_BUSY' $false $false $false $hostVerified }
        if ((Get-CatDeskReleaseStartupGate -Root $Root -HeldLifecycleLease $lease) -cne 'READY') {
            return & $emit 'SECURE_MCP_RECONNECT_RELEASE_UNAVAILABLE' $false $false $false $hostVerified
        }
        $transactionEntered=$true
        if($RecoverStoppedSameAlias){
            $result=Invoke-SecureMcpStoppedRuntimeRecovery -Root $Root -LifecycleLease $lease -Canonical $Canonical -Local $Local -Backend $Backend -ClientPath $ClientPath -PriorResultSha256 $ExpectedReconnectResultSha256
        }else{
            $result=Invoke-SecureMcpSameAliasHandoff -Root $Root -LifecycleLease $lease -Original $Original -Canonical $Canonical -Local $Local -Backend $Backend -ClientPath $ClientPath
        }
        if ($result.state -ceq 'SECURE_MCP_RECONNECT_EXISTING_RUNTIME_READY' -and
            $result.stopInvoked -is [bool] -and -not $result.stopInvoked -and
            $result.connectInvoked -is [bool] -and -not $result.connectInvoked) {
            return & $emit $result.state $false $false $true $hostVerified
        }
        if ($result.state -cnotmatch '\ASECURE_MCP_RECONNECT_[A-Z0-9_]{1,100}\z' -or
            $result.originalOwnerExitVerified -isnot [bool] -or -not $result.originalOwnerExitVerified -or
            $result.connectInvoked -isnot [bool] -or $result.replayAllowed -isnot [bool] -or $result.replayAllowed -or
            $result.webDiscoveryVerified -isnot [bool] -or $result.webDiscoveryVerified) {
            throw 'SECURE_MCP_RECONNECT_HANDOFF_UNPROVEN_NO_RETRY'
        }
        if($RecoverStoppedSameAlias -and ($result.stopInvoked -isnot [bool] -or $result.stopInvoked)){
            throw 'SECURE_MCP_RECONNECT_HANDOFF_UNPROVEN_NO_RETRY'
        }
        return & $emit $result.state (![bool]$RecoverStoppedSameAlias) $result.connectInvoked $true $hostVerified
    } catch {
        $state=$_.Exception.GetBaseException().Message
        if ($state -cnotmatch '\ASECURE_MCP_RECONNECT_[A-Z0-9_]{1,100}\z') {
            $state='SECURE_MCP_RECONNECT_HANDOFF_UNPROVEN_NO_RETRY'
        }
        # An exception after entering the transaction cannot prove zero effects.
        # Its immutable original journals remain authoritative; never retry it.
        $knownFalse=if($transactionEntered){$null}else{$false}
        return & $emit $state $knownFalse $knownFalse $transactionEntered $hostVerified
    } finally { if($null -ne $lease){$lease.Dispose()} }
}

function Invoke-ExistingRuntimeReconnect {
    $original = $null
    $clientPin = $null
    $configPin = $null
    try {
        if ($LegacyDirectManaged -or $TransportMode -cne 'openai_secure_tunnel' -or -not $ForwardLocalMcpBearer -or
            $RuntimeAlias -cnotmatch '\A[A-Za-z0-9_.-]{1,64}\z' -or $ProfileName -cne $RuntimeAlias -or
            $TunnelId -cnotmatch '\Atunnel_[a-z0-9]{32}\z' -or
            $ExpectedBackendSha256 -cnotmatch '\A[a-f0-9]{64}\z' -or $ExpectedTunnelClientSha256 -cnotmatch '\A[a-f0-9]{64}\z' -or
            $ExpectedRuntimeOwnerPid -le 0 -or $ExpectedRuntimeOwnerCreatedUtc -cnotmatch '\A[0-9TZ+:.\-]{20,33}\z' -or
            [string]::IsNullOrWhiteSpace($ReconnectWorkspace) -or
            -not [IO.Path]::IsPathRooted($ReconnectWorkspace)) { return 'SECURE_MCP_RECONNECT_EXPECTED_IDENTITY_REQUIRED' }
        if(($RecoverStoppedSameAlias -and $ExpectedReconnectResultSha256 -cnotmatch '\A[a-f0-9]{64}\z') -or
            (!$RecoverStoppedSameAlias -and ![string]::IsNullOrEmpty($ExpectedReconnectResultSha256))){
            return 'SECURE_MCP_RECONNECT_EXPECTED_IDENTITY_REQUIRED'
        }
        $fixedConfig = Join-Path $UserProfile '.catdesk\config.toml'
        if ([IO.Path]::GetFullPath($ConfigPath) -ine [IO.Path]::GetFullPath($fixedConfig)) { return 'SECURE_MCP_RECONNECT_CONFIG_UNAVAILABLE' }
        $fixedClient = Join-Path $UserProfile '.catdesk\tools\tunnel-client\current\tunnel-client.exe'
        if ([string]::IsNullOrWhiteSpace($TunnelClientPath) -or
            [IO.Path]::GetFullPath($TunnelClientPath) -ine [IO.Path]::GetFullPath($fixedClient)) {
            return 'SECURE_MCP_RECONNECT_CLIENT_CHANGED'
        }
        $root = (Resolve-Path -LiteralPath $ReconnectWorkspace).Path
        # Import only the lifecycle proof functions. The bootstrap and this
        # helper intentionally have different bounded tunnel-client runners.
        $engine = $lifecycleEngine
        $lifecycle = New-Module -Name 'CatDeskReconnectLifecycle' -ArgumentList $engine,$root,$fixedConfig -ScriptBlock {
            param($EnginePath,$ReleaseRoot,$ConfigFile)
            . $EnginePath -Workspace $ReleaseRoot -ConfigPath $ConfigFile
            Export-ModuleMember -Function @(
                'Resolve-TrustedBootstrapHelperPath', 'Get-CatDeskReleaseStartupGate', 'Assert-CatDeskRecoveryContainedPath',
                'Get-ConfiguredRuntimeAlias', 'Read-OfficialRuntimeProcessMode',
                'Get-CanonicalCatDeskIdentity', 'Get-ConfiguredLocalMcp',
                'Get-LoopbackCatDeskListener', 'Get-CatDeskDaemonProcessCandidates',
                'Get-LocalMcpReadiness', 'Get-LocalMcpProbeHeaders', 'Get-CatDeskRuntimeMcpReadyBodyGate',
                'Test-IndependentBackendHandoffHost', 'Enter-CatDeskStoppedLifecycleLease',
                'Resolve-CatDeskRecoveryRoot', 'Write-CatDeskDurableBytes', 'ConvertFrom-CatDeskLiteralJson'
            )
        }
        Import-Module $lifecycle -Scope Local
        $evidenceDirectory = Assert-CatDeskRecoveryContainedPath -Root $root -Path (Join-Path $root '.catdesk\recovery-evidence') -Label 'reconnect evidence'
        $identity = "$RuntimeAlias\0$TunnelId\0$ExpectedRuntimeOwnerPid\0$ExpectedRuntimeOwnerCreatedUtc"
        $sha = [Security.Cryptography.SHA256]::Create()
        try { $digest = [BitConverter]::ToString($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($identity))).Replace('-','').ToLowerInvariant() }
        finally { $sha.Dispose() }
        $attempt = Assert-CatDeskRecoveryContainedPath -Root $root -Path (Join-Path $evidenceDirectory "secure-mcp-reconnect-$digest.json") -Label 'reconnect attempt' -AllowMissingLeaf
        $resultPath = Assert-CatDeskRecoveryContainedPath -Root $root -Path (Join-Path $evidenceDirectory "secure-mcp-reconnect-$digest.result.json") -Label 'reconnect result' -AllowMissingLeaf
        # An ambiguous stop can end the very process named by its immutable journal.
        # Consult that record even if its owner or executable is no longer available.
        if($RecoverStoppedSameAlias){
            if(!(Test-Path -LiteralPath $attempt) -or !(Test-Path -LiteralPath $resultPath) -or
                (Get-FileHash -LiteralPath $resultPath -Algorithm SHA256).Hash.ToLowerInvariant() -cne $ExpectedReconnectResultSha256){
                return 'SECURE_MCP_RECONNECT_RECOVERY_REFERENCE_UNPROVEN'
            }
        }else{
            if ((Test-Path -LiteralPath $attempt) -or (Test-Path -LiteralPath $resultPath)) {
                return 'SECURE_MCP_RECONNECT_ATTEMPT_EXISTS_NO_RETRY'
            }
            foreach($suffix in @('.owner-exit.json','.connect.json','.native.stdout','.native.stderr','.profile.original')) {
                $retained=Assert-CatDeskRecoveryContainedPath -Root $root -Path (Join-Path $evidenceDirectory ("secure-mcp-reconnect-$digest"+$suffix)) -Label 'retained reconnect evidence' -AllowMissingLeaf
                if(Test-Path -LiteralPath $retained){return 'SECURE_MCP_RECONNECT_ATTEMPT_EXISTS_NO_RETRY'}
            }
        }
        $pinnedClient = Resolve-TrustedBootstrapHelperPath -Path $fixedClient -FailureMessage 'client identity unproven'
        $clientPin = [IO.File]::Open($pinnedClient, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
        if ((Get-FileHash -LiteralPath $pinnedClient).Hash.ToLowerInvariant() -cne $ExpectedTunnelClientSha256) { return 'SECURE_MCP_RECONNECT_CLIENT_CHANGED' }
        if ((Get-CatDeskReleaseStartupGate -Root $root) -cne 'READY') { return 'SECURE_MCP_RECONNECT_RELEASE_UNAVAILABLE' }
        $configPin = Open-LocalMcpBearerConfig -Path $fixedConfig
        if ((Get-ConfiguredRuntimeAlias -Path $fixedConfig) -cne $RuntimeAlias -or
            (Read-OfficialRuntimeProcessMode -Path $fixedConfig) -cne 'official_runtime') { return 'SECURE_MCP_RECONNECT_CONFIG_UNAVAILABLE' }
        $canonical = Get-CanonicalCatDeskIdentity -Root $root -ExpectedHash $ExpectedBackendSha256
        $local = $configPin.Endpoint
        $backend = Get-LoopbackCatDeskListener -Port $local.Port -Canonical $canonical
        if ($null -eq $backend -or $backend.OwnerMode -cnotin @('FULL_STACK','BACKEND_ONLY') -or
            -not (Test-ReconnectBackendOwner $local $canonical $backend -OwnerMode $backend.OwnerMode)) {
            return 'SECURE_MCP_RECONNECT_BACKEND_OWNER_UNPROVEN'
        }
        $target = $local.Uri
        $status = Read-ReconnectRuntimeStatus -ClientPath $pinnedClient -Target $target
        if($RecoverStoppedSameAlias){
            if($status.process_running){return 'SECURE_MCP_RECONNECT_RECOVERY_OWNER_PRESENT'}
            if($ExecuteReconnect){
                return Invoke-SecureMcpGuardedExecution -Root $root -Original $null -Canonical $canonical -Local $local -Backend $backend -ClientPath $pinnedClient
            }
            return 'SECURE_MCP_RECONNECT_RECOVERY_REQUIRES_EXECUTION_ADMISSION'
        }
        $original = Get-ReconnectRuntimeOwner -Status $status -ClientPath $pinnedClient
        if ($original.Id -ne $ExpectedRuntimeOwnerPid -or
            $original.StartTime.ToUniversalTime().ToString('o') -cne $ExpectedRuntimeOwnerCreatedUtc) { return 'SECURE_MCP_RECONNECT_OWNER_CHANGED' }
        $profile = Resolve-TrustedBootstrapHelperPath -Path $status.profile_path -FailureMessage 'runtime profile identity unproven'
        $profileDirectory = (Split-Path -Parent $profile)
        if ($profileDirectory -ine $status.profile_dir) { return 'SECURE_MCP_RECONNECT_IDENTITY_UNPROVEN' }
        # Preview the exact preservation predicates before presenting the route
        # for execution. The transaction independently repins and repeats them.
        if ((Get-ReconnectDisposition $status $original $attempt $resultPath $false) -ceq 'SECURE_MCP_RECONNECT_EXISTING_RUNTIME_READY') {
            return 'SECURE_MCP_RECONNECT_EXISTING_RUNTIME_READY'
        }
        $previewProfile=$null;$previewAdmin=$null
        try {
            $previewProfile=Open-LocalMcpBearerFile -Path $profile -RequiredPath $profile
            $previewAdmin=Open-LocalMcpBearerFile -Path $status.admin_profile_path -RequiredPath $status.admin_profile_path
            $previewBinding=Assert-SecureMcpExistingRuntimeProfile -File $previewProfile -Status $status -Target $target
            Assert-SecureMcpAdminProfileBinding -File $previewAdmin -Status $status -ProfileBinding $previewBinding
        } finally {
            if($null -ne $previewAdmin){$previewAdmin.Dispose()}
            if($null -ne $previewProfile){$previewProfile.Dispose()}
        }
        if ($ExecuteReconnect) {
            return Invoke-SecureMcpGuardedExecution -Root $root -Original $original -Canonical $canonical -Local $local -Backend $backend -ClientPath $pinnedClient
        }
        return Get-ReconnectDisposition $status $original $attempt $resultPath $false
    } catch {
        $code=$_.Exception.GetBaseException().Message
        if($code -cmatch '\ASECURE_MCP_RECONNECT_[A-Z0-9_]{1,100}\z'){return $code}
        return 'SECURE_MCP_RECONNECT_PREFLIGHT_REFUSED'
    } finally {
        if ($null -ne $configPin) { $configPin.File.Dispose() }
        if ($null -ne $clientPin) { $clientPin.Dispose() }
        if ($null -ne $original) { $original.Dispose() }
    }
}

if ($Mode -eq 'reconnect') {
    $reconnectResult=Invoke-ExistingRuntimeReconnect
    if($reconnectResult -is [string]){ $reconnectResult=New-ReconnectPreflightResult -State $reconnectResult }
    $reconnectResult | ConvertTo-Json -Compress
    return
}
if ($ExecuteReconnect -or $ReconnectWorkspace -or $ExpectedBackendSha256 -or $ExpectedTunnelClientSha256 -or
    $ExpectedRuntimeOwnerPid -or $ExpectedRuntimeOwnerCreatedUtc) {
    '{"state":"SECURE_MCP_RECONNECT_ARGUMENTS_CONFLICT","webDiscoveryVerified":false}'
    return
}

$forwardedConnect = $ForwardLocalMcpBearer -and $Mode -in @('connect','start_all')
$operationClientPin = $null
$bearerScopeRefused = $false
try {
if ($forwardedConnect) {
    try {
        $fixedConfig = Join-Path $UserProfile '.catdesk\config.toml'
        if ([IO.Path]::GetFullPath($ConfigPath) -ine [IO.Path]::GetFullPath($fixedConfig)) {
            throw 'LOCAL_MCP_AUTH_SCOPE_INVALID'
        }
        $fixedClient = Join-Path $UserProfile '.catdesk\tools\tunnel-client\current\tunnel-client.exe'
        $requestedClient = if ($TunnelClientPath) { $TunnelClientPath } else { $fixedClient }
        $operationClientPin = Open-LocalMcpBearerClient -Path $requestedClient
        if ($Mode -eq 'start_all') {
            # Validate the installed config and listener before the configure step.
            $verifiedConfig = Open-LocalMcpBearerConfig -Path $ConfigPath -RequireCanonicalListener
            $verifiedConfig.File.Dispose()
        }
    } catch {
        $bearerScopeRefused = $true
    }
}
$clientPath = if ($forwardedConnect) {
    if (-not $bearerScopeRefused) { $operationClientPin.Name }
} elseif ($Mode -ne "migrate") { Find-TunnelClient -ExplicitPath $TunnelClientPath }
$mcpConfig = if ($Mode -eq "migrate" -or ($Mode -in @('connect','start_all') -and $ForwardLocalMcpBearer)) { $null } else { Read-CatDeskMcpConfig -Path $ConfigPath }
$capabilities = if ($Mode -eq "migrate") { $null } else { Supports-RuntimeSurface -Path $clientPath }
$mutations = New-Object System.Collections.Generic.List[string]
$errors = New-Object System.Collections.Generic.List[string]

try {
    if ($bearerScopeRefused) { throw 'LOCAL_MCP_AUTH_SCOPE_INVALID' }
    switch ($Mode) {
        "install" {
            $installResult = Invoke-InstallScript -InstallMode "Install"
            $mutations.Add("installed tunnel-client")
            $clientPath = Find-TunnelClient -ExplicitPath $TunnelClientPath
        }
        "configure" {
            $mutations.Add((Configure-CatDesk))
        }
        "connect" {
            $mutations.Add((Connect-Runtime -ClientPath $clientPath -McpConfig $mcpConfig))
        }
        "start_all" {
            if (-not $clientPath) {
                $installResult = Invoke-InstallScript -InstallMode "Install"
                $mutations.Add("installed tunnel-client")
                $clientPath = Find-TunnelClient -ExplicitPath $TunnelClientPath
            }
            $mutations.Add((Configure-CatDesk))
            $mutations.Add((Connect-Runtime -ClientPath $clientPath -McpConfig $mcpConfig))
        }
        "repair" {
            if (-not $clientPath) {
                $installResult = Invoke-InstallScript -InstallMode "Install"
                $mutations.Add("installed tunnel-client")
            } else {
                $mutations.Add("client present; inspect status before reconnect")
            }
        }
        "migrate" {
            $mutations.Add((Migrate-LegacyOfficialRuntimeConfig -Path $ConfigPath -PreserveExistingBackup:$PreserveExistingMigrationBackup))
        }
        "stop" {
            if (-not $clientPath) { throw "tunnel-client is not installed" }
            Invoke-BoundedTunnelClient -Path $clientPath -CommandArgs @("runtimes", "stop", $RuntimeAlias) -TimeoutSeconds $RuntimeCommandTimeoutSeconds | Out-Null
            $mutations.Add("stopped runtime alias")
        }
        "rollback" {
            $rollbackResult = Invoke-InstallScript -InstallMode "Rollback"
            $mutations.Add("rolled back tunnel-client")
        }
    }
} catch {
    $errors.Add($_.Exception.Message)
}

$clientPath = if ($forwardedConnect) {
    if (-not $bearerScopeRefused) { $operationClientPin.Name }
} elseif ($Mode -ne "migrate") { Find-TunnelClient -ExplicitPath $TunnelClientPath }
$capabilities = if ($Mode -eq "migrate") { $null } else { Supports-RuntimeSurface -Path $clientPath }
$statusOutcome = [pscustomobject]@{ State = "CLIENT_UNAVAILABLE"; Output = $null }
if ($clientPath -and $Mode -in @("status", "repair", "start_all", "connect")) {
    $statusOutcome = Get-TunnelClientOutput -Path $clientPath -CommandArgs @("runtimes", "status", $RuntimeAlias, "--json") -MaxLines 40
}

[pscustomobject][ordered]@{
    Wizard = "catdesk-secure-mcp-setup"
    Mode = $Mode
    TransportMode = $TransportMode
    ProcessMode = if ($LegacyDirectManaged) { "legacy_direct_managed" } else { "official_runtime" }
    Client = [pscustomobject][ordered]@{
        Found = [bool]$clientPath
        Path = if ($clientPath) { Redact-UserPath $clientPath } else { $null }
        Version = Client-Output -Path $clientPath -CommandArgs @("--version") -MaxLines 1
        Capabilities = $capabilities
    }
    Profile = @{ Supplied = -not [string]::IsNullOrWhiteSpace($ProfileName); Value = Redacted-String $ProfileName }
    RuntimeAlias = @{ Supplied = -not [string]::IsNullOrWhiteSpace($RuntimeAlias); Value = Redacted-String $RuntimeAlias }
    TunnelId = @{ Supplied = -not [string]::IsNullOrWhiteSpace($TunnelId); Value = Redacted-String $TunnelId }
    RuntimeCredential = @{ Name = "CONTROL_PLANE_API_KEY"; Present = [bool][Environment]::GetEnvironmentVariable("CONTROL_PLANE_API_KEY"); Value = "<redacted>" }
    LocalMcpBearerForwarding = @{ Requested = [bool]$ForwardLocalMcpBearer; Value = '<redacted>'; Scope = 'OWNED_CONNECT_CHILD_ONLY' }
    LocalMcp = @{ ConfigFound = if ($forwardedConnect -and -not $bearerScopeRefused) { Test-Path -LiteralPath $ConfigPath -PathType Leaf } elseif ($null -ne $mcpConfig) { $mcpConfig.Found } else { $null }; Endpoint = "<redacted-local-mcp-url>" }
    RuntimeStatus = switch ($statusOutcome.State) {
        "AVAILABLE" { "<redacted-status-output-present>" }
        "COMMAND_FAILED" { "<redacted-status-command-failed>" }
        default { $null }
    }
    OperatorSteps = @(
        "Create or select an OpenAI Secure MCP tunnel in Platform.",
        "Provide CATDESK_OPENAI_TUNNEL_ID/TunnelId and CONTROL_PLANE_API_KEY only at runtime.",
        "Use this wizard in explicit mutating modes only when ready.",
        "Create/select the ChatGPT connector through the OpenAI tunnel after runtime readiness."
    )
    CommandTemplates = @(
        ".\scripts\install-openai-tunnel-client.ps1 -Plan",
        ".\scripts\install-openai-tunnel-client.ps1 -Install",
        '$env:CONTROL_PLANE_API_KEY = "<runtime-api-key>"',
        ".\scripts\setup-secure-mcp.ps1 -ConnectRuntime -TunnelId <tunnel-id>",
        ".\scripts\setup-secure-mcp.ps1 -MigrateOfficialRuntime",
        ".\scripts\setup-secure-mcp.ps1 -Status",
        ".\scripts\setup-secure-mcp.ps1 -StopRuntime",
        ".\scripts\install-openai-tunnel-client.ps1 -Rollback"
    )
    MutationsPerformed = @($mutations)
    Errors = @($errors)
    Notes = @(
        "Default mode is plan and performs no mutation.",
        "The runtime API key is never stored or printed.",
        "No Platform tunnel, ChatGPT connector, service, firewall, or PATH mutation is created."
    )
} | ConvertTo-Json -Depth 10
} finally {
    if ($null -ne $operationClientPin) { $operationClientPin.Dispose() }
}
