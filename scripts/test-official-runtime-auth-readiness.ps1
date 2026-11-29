$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$tokens=$null;$errors=$null
$ast=[Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot 'start-catdesk-stack.ps1'),[ref]$tokens,[ref]$errors)
if($errors.Count){throw 'LIFECYCLE_PARSE_FAILED'}
foreach($name in @('New-OfficialRuntimeVerificationResult','Get-AuthoritativeRuntimeBase','Get-CatDeskRuntimeMcpReadyBodyGate','Get-OfficialRuntimeVerification')){
    $nodes=@($ast.FindAll({param($n)$n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -ceq $name}.GetNewClosure(),$true))
    if($nodes.Count -ne 1){throw 'RUNTIME_HELPER_UNPROVEN'}
    . ([scriptblock]::Create($nodes[0].Extent.Text))
}
$script:BootstrapSeams=@{}
function Invoke-BootstrapSeam{param($Name,$Arguments,$Default)if($script:BootstrapSeams.ContainsKey($Name)){return & $script:BootstrapSeams[$Name] @Arguments};throw 'LIVE_DEPENDENCY_FORBIDDEN'}
$script:BootstrapSeams['RuntimeStatus']={param($root,$timeout,$alias,$client,$deadline)[pscustomobject]@{running=$true;healthy=$true;ready=$true;health_url='http://127.0.0.1:4411'}}
$script:BootstrapSeams['RuntimeHttp']={param($uri)[pscustomobject]@{StatusCode=200;Content=$script:body}}
$checks=0
foreach($case in @(
    @('ready (mcp initialize requires auth: synthetic)', $false, 'RUNTIME_MCP_AUTH_REQUIRED'),
    @('ready', $true, 'READY'),
    @('ready (mcp startup probe timed out: synthetic)', $false, 'RUNTIME_MCP_PROBE_TIMED_OUT'),
    @($null, $false, 'RUNTIME_MCP_PROBE_UNVERIFIED'),
    @('<html>login</html>', $false, 'RUNTIME_MCP_PROBE_UNVERIFIED'),
    @(('x'*1025), $false, 'RUNTIME_MCP_PROBE_UNVERIFIED'),
    @([Text.Encoding]::UTF8.GetBytes('ready'), $true, 'READY'),
    @([byte[]]@(255,255), $false, 'RUNTIME_MCP_PROBE_UNVERIFIED'),
    @([pscustomobject]@{secret='synthetic'}, $false, 'RUNTIME_MCP_PROBE_UNVERIFIED')
)){
    $script:body=$case[0]
    $r=Get-OfficialRuntimeVerification -Root 'unused' -TimeoutSeconds 1 -Alias 'fixture' -ClientPath 'unused'
    if($r.Verified -ne $case[1] -or $r.Gate -cne $case[2]){throw ('RUNTIME_READINESS_MISCLASSIFIED expected='+$case[2]+' actual='+$r.Gate+' verified='+$r.Verified)}
    $checks++
}
$script:BootstrapSeams['RuntimeHttp']={param($uri)[pscustomobject]@{StatusCode=503;Content='ready'}}
$r=Get-OfficialRuntimeVerification -Root 'unused' -TimeoutSeconds 1 -Alias 'fixture' -ClientPath 'unused'
if($r.Verified -or $r.Gate -cne 'RUNTIME_HEALTHZ_FAILED'){throw 'HTTP_FAILURE_ACCEPTED'};$checks++
[ordered]@{state='PASS';checks=$checks;authChallengeRejected=$true;unknownBodyRejected=$true;realHttpRequests=0;nativeProcessesStarted=0;productionMutations=0;credentialReads=0}|ConvertTo-Json -Compress
