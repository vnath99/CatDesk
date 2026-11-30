#Requires -Version 7.5
$ErrorActionPreference='Stop'
$ScheduledOwnerPacketPath='';$ScheduledOwnerPacketSha256='';$script:SecureMcpControllerScriptPath=Join-Path $PSScriptRoot 'setup-secure-mcp.ps1'
Set-StrictMode -Version Latest
$t=$null;$e=$null
$ast=[Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot 'setup-secure-mcp.ps1'),[ref]$t,[ref]$e)
if($e.Count){throw 'SETUP_PARSE_FAILED'}
$node=$ast.Find({param($n)$n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -ceq 'Invoke-SecureMcpGuardedExecution'},$true)
. ([scriptblock]::Create($node.Extent.Text))
function Need([bool]$Value,[string]$Code){if(!$Value){throw $Code}}
$fixture=Join-Path ([IO.Path]::GetTempPath()) ('catdesk-public-admission-'+[Guid]::NewGuid().ToString('N'))
[void][IO.Directory]::CreateDirectory($fixture)
$script:leases=[Collections.Generic.List[IO.FileStream]]::new()
$Mode='reconnect';$RuntimeAlias='fixture';$ProfileName='fixture';$TunnelId='fixture-id';$TunnelClientPath='fixture-client'
$ExpectedTunnelClientSha256='a'*64;$ExpectedBackendSha256='b'*64;$ExpectedRuntimeOwnerPid=123;$ExpectedRuntimeOwnerCreatedUtc='2026-11-29T20:00:00.1234567Z'
$ReconnectWorkspace='fixture-root';$ConfigPath='fixture-config';$ForwardLocalMcpBearer=$true;$ExecuteReconnect=$true;$RuntimeCommandTimeoutSeconds=15;$LegacyDirectManaged=$false
$RecoverStoppedSameAlias=$false;$ExpectedReconnectResultSha256=''
function Test-IndependentBackendHandoffHost { $script:case -cnotin @('contained-host','qualification-proof','truthy-proof','rejected-task-proof','valid-task-proof','stopped-recovery','recovery-wrong-stop','recovery-unknown') }
function Test-SecureMcpQualifiedScheduledHost {
 param($PacketPath,$PacketSha256,$ControllerPath,$RequiredPurpose,$ActualInvocation)
 Need ($RequiredPurpose -ceq 'Reconnect' -and $ActualInvocation.Mode -ceq 'reconnect' -and $ActualInvocation.ExecuteReconnect -is [bool] -and $ActualInvocation.ExecuteReconnect) 'MUTATION_PROOF_PURPOSE_OR_INVOCATION_NOT_BOUND'
 if($script:case -ceq 'rejected-task-proof'){return [pscustomobject]@{Verified=$false;ReconnectEligible=$false;state='SECURE_MCP_RECONNECT_TASK_PROOF_UNPROVEN'}}
 $eligible=if($script:case -ceq 'truthy-proof'){'true'}elseif($script:case -ceq 'qualification-proof'){$false}else{$true}
 [pscustomobject]@{Verified=$true;ReconnectEligible=$eligible;state='SECURE_MCP_RECONNECT_QUALIFIED_SCHEDULED_HOST'}
}
function Enter-CatDeskStoppedLifecycleLease([string]$Root){
    $script:leaseCalls++
    if($script:case -ceq 'busy-lease'){throw 'synthetic busy'}
    $lease=[IO.File]::Open((Join-Path $Root 'synthetic.lock'),[IO.FileMode]::OpenOrCreate,[IO.FileAccess]::ReadWrite,[IO.FileShare]::None)
    $script:leases.Add($lease);return $lease
}
function Get-CatDeskReleaseStartupGate([string]$Root,[IO.FileStream]$HeldLifecycleLease){
    Need ($null -ne $HeldLifecycleLease -and !$HeldLifecycleLease.SafeFileHandle.IsClosed) 'LEASE_NOT_HELD_AT_REVALIDATION'
    if($script:case -ceq 'release-changed'){return 'UNVERIFIED'};return 'READY'
}
function Invoke-SecureMcpSameAliasHandoff {
    param($Root,$LifecycleLease,$Original,$Canonical,$Local,$Backend,$ClientPath)
    $script:handoffCalls++
    $script:transactionCalls++
    Need (!$LifecycleLease.SafeFileHandle.IsClosed) 'LEASE_NOT_HELD_AT_HANDOFF'
    if($script:case -ceq 'exception-unknown'){throw 'synthetic endpoint sensitive text'}
    if($script:case -ceq 'existing-intent'){throw 'SECURE_MCP_RECONNECT_ATTEMPT_EXISTS_NO_RETRY'}
    if($script:case -ceq 'already-ready'){return [pscustomobject]@{state='SECURE_MCP_RECONNECT_EXISTING_RUNTIME_READY';stopInvoked=$false;connectInvoked=$false}}
    $state=if($script:case -ceq 'auth-failure'){'SECURE_MCP_RECONNECT_NEW_OWNER_MCP_UNVERIFIED_NO_RETRY'}else{'SECURE_MCP_RECONNECT_REPLACEMENT_READY'}
    $result=[pscustomobject]@{state=$state;originalOwnerExitVerified=$true;connectInvoked=$true;replayAllowed=$false;webDiscoveryVerified=$false}
    if($script:case -ceq 'malformed-result'){$result.originalOwnerExitVerified='true'}
    if($script:case -ceq 'replay-allowed'){$result.replayAllowed=$true}
    if($script:case -ceq 'web-overclaim'){$result.webDiscoveryVerified=$true}
    return $result
}
function Invoke-SecureMcpStoppedRuntimeRecovery {
    param($Root,$LifecycleLease,$Canonical,$Local,$Backend,$ClientPath,$PriorResultSha256)
    $script:transactionCalls++;$script:recoveryCalls++
    Need (!$LifecycleLease.SafeFileHandle.IsClosed -and $PriorResultSha256 -ceq ('d'*64)) 'RECOVERY_ADMISSION_NOT_BOUND'
    if($script:case -ceq 'recovery-unknown'){throw 'synthetic unclassified recovery exception'}
    [pscustomobject]@{state='SECURE_MCP_RECONNECT_RECOVERED_RUNTIME_READY';originalOwnerExitVerified=$true;stopInvoked=($script:case -ceq 'recovery-wrong-stop');connectInvoked=$true;replayAllowed=$false;webDiscoveryVerified=$false}
}
$checks=0;$cases=@(
 @('contained-host','INDEPENDENT_HOST_REQUIRED',0,0,$false,$false),
 @('qualification-proof','TASK_PURPOSE_NOT_AUTHORIZED',0,0,$false,$false),
 @('truthy-proof','TASK_PURPOSE_NOT_AUTHORIZED',0,0,$false,$false),
 @('rejected-task-proof','TASK_PROOF_UNPROVEN',0,0,$false,$false),
 @('valid-task-proof','REPLACEMENT_READY',1,1,$true,$true),
 @('stopped-recovery','RECOVERED_RUNTIME_READY',1,1,$false,$true),
 @('recovery-wrong-stop','HANDOFF_UNPROVEN_NO_RETRY',1,1,$null,$null),
 @('recovery-unknown','HANDOFF_UNPROVEN_NO_RETRY',1,1,$null,$null),
 @('full-stack-backend','BACKEND_ONLY_REQUIRED',0,0,$false,$false),
 @('busy-lease','LIFECYCLE_BUSY',1,0,$false,$false),
 @('release-changed','RELEASE_UNAVAILABLE',1,0,$false,$false),
 @('complete','REPLACEMENT_READY',1,1,$true,$true),
 @('already-ready','EXISTING_RUNTIME_READY',1,1,$false,$false),
 @('auth-failure','NEW_OWNER_MCP_UNVERIFIED_NO_RETRY',1,1,$true,$true),
 @('exception-unknown','HANDOFF_UNPROVEN_NO_RETRY',1,1,$null,$null),
 @('existing-intent','ATTEMPT_EXISTS_NO_RETRY',1,1,$null,$null),
 @('malformed-result','HANDOFF_UNPROVEN_NO_RETRY',1,1,$null,$null),
 @('replay-allowed','HANDOFF_UNPROVEN_NO_RETRY',1,1,$null,$null),
 @('web-overclaim','HANDOFF_UNPROVEN_NO_RETRY',1,1,$null,$null)
)
try{
 foreach($entry in $cases){
  $script:case=$entry[0];$script:leaseCalls=0;$script:transactionCalls=0
  $script:handoffCalls=0;$script:recoveryCalls=0;$RecoverStoppedSameAlias=$script:case.StartsWith('recovery-') -or $script:case -ceq 'stopped-recovery';$ExpectedReconnectResultSha256=if($RecoverStoppedSameAlias){'d'*64}else{''}
  $ScheduledOwnerPacketPath=if($script:case -cin @('qualification-proof','truthy-proof','rejected-task-proof','valid-task-proof','stopped-recovery','recovery-wrong-stop','recovery-unknown')){'fixture-packet'}else{''}
  $ScheduledOwnerPacketSha256=if($ScheduledOwnerPacketPath){'c'*64}else{''}
  $backend=[pscustomobject]@{OwnerMode=if($script:case -ceq 'full-stack-backend'){'FULL_STACK'}else{'BACKEND_ONLY'}}
  $r=Invoke-SecureMcpGuardedExecution -Root $fixture -Original $null -Canonical $null -Local $null -Backend $backend -ClientPath 'synthetic-client'
  Need ($r.state -ceq ('SECURE_MCP_RECONNECT_'+$entry[1])) ('WRONG_STATE '+$entry[0]);$checks++
  Need ($script:leaseCalls -eq $entry[2] -and $script:transactionCalls -eq $entry[3]) ('WRONG_ACTION_COUNT '+$entry[0]);$checks++
  Need ($r.stopInvoked -ceq $entry[4] -and $r.connectInvoked -ceq $entry[5]) ('UNSUPPORTED_ZERO_EFFECT_CLAIM '+$entry[0]);$checks++
  Need (($RecoverStoppedSameAlias -and $script:handoffCalls -eq 0) -or (!$RecoverStoppedSameAlias -and $script:recoveryCalls -eq 0)) 'WRONG_LIFECYCLE_ENTERED';$checks++
  Need (!$r.replayAllowed -and !$r.webDiscoveryVerified -and $r.scope -ceq 'GUARDED_SAME_ALIAS_EXECUTION') 'PUBLIC_AUTHORITY_OVERCLAIM';$checks++
  foreach($lease in $script:leases){Need $lease.SafeFileHandle.IsClosed 'LEASE_LEAKED'};$checks++
 }
 # Verify the CLI routes explicit execution only to the new guarded admission;
 # the historical inspection-only disposition cannot accidentally grant it.
 $caller=$ast.Find({param($n)$n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -ceq 'Invoke-ExistingRuntimeReconnect'},$true).Extent.Text
 Need ($caller.Contains('if ($ExecuteReconnect) {') -and $caller.Contains('return Invoke-SecureMcpGuardedExecution -Root $root')) 'PUBLIC_EXECUTION_NOT_GUARDED';$checks++
 $facts=[ordered]@{state='PASS';cases=$cases.Count;checks=$checks;realExclusiveLease=$true;hostAndNativeEndpointsSimulated=$true;productionActions=0;officialRuntimeStarts=0;codexModelCalls=0}
}finally{
 foreach($lease in $script:leases){$lease.Dispose()}
 $full=[IO.Path]::GetFullPath($fixture)
 Need ($full.StartsWith([IO.Path]::GetFullPath([IO.Path]::GetTempPath()),[StringComparison]::OrdinalIgnoreCase) -and !((Get-Item -LiteralPath $full).Attributes -band [IO.FileAttributes]::ReparsePoint)) 'FIXTURE_DELETE_SCOPE_UNPROVEN'
 Remove-Item -LiteralPath $full -Recurse -Force
}
$facts['fixtureRemoved']=!(Test-Path -LiteralPath $fixture)
$facts|ConvertTo-Json -Compress
