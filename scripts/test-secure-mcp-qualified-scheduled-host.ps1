#Requires -Version 7.5
$ErrorActionPreference='Stop';Set-StrictMode -Version Latest
. (Join-Path $PSScriptRoot 'catdesk-release-recovery.ps1')
$t=$null;$e=$null;$setup=Join-Path $PSScriptRoot 'setup-secure-mcp.ps1'
$ast=[Management.Automation.Language.Parser]::ParseFile($setup,[ref]$t,[ref]$e)
foreach($name in @('ConvertTo-NativeCommandLineArgument','Assert-SecureMcpFrozenReconnectInvocation','Assert-SecureMcpOwnerInvocationEntry','Test-SecureMcpQualifiedScheduledHost')){
 $node=$ast.Find({param($n)$n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -ceq $name}.GetNewClosure(),$true)
 if($null -eq $node){throw 'QUALIFIED_HOST_HELPER_MISSING'};. ([scriptblock]::Create($node.Extent.Text))
}
$checks=0
function Check([bool]$Value,[string]$Code){if(!$Value){throw $Code};$script:checks++}
# Actual mutation arguments must equal the immutable operation, including zero
# tolerance for a changed identity, mode, path, timeout or extra parameter.
$frozen=[pscustomobject]@{Mode='reconnect';RuntimeAlias='fixture';ProfileName='fixture';TunnelId='fixture-id';TunnelClientPath='fixture-client';ExpectedTunnelClientSha256=('a'*64);ExpectedBackendSha256=('b'*64);ExpectedRuntimeOwnerPid=123;ExpectedRuntimeOwnerCreatedUtc='2026-11-29T20:00:00.1234567Z';ReconnectWorkspace='fixture-root';ConfigPath='fixture-config';ForwardLocalMcpBearer=$true}
$actual=@{};$frozen.PSObject.Properties|ForEach-Object{$actual[$_.Name]=$_.Value}
$actual.ExecuteReconnect=$true;$actual.ScheduledOwnerPacketPath='fixture-packet';$actual.ScheduledOwnerPacketSha256=('c'*64);$actual.RuntimeCommandTimeoutSeconds=15;$actual.LegacyDirectManaged=$false
Assert-SecureMcpFrozenReconnectInvocation $frozen $actual 'fixture-packet' ('c'*64)
Check $true 'EXACT_FROZEN_INVOCATION'
foreach($name in @($actual.Keys)){
 $changed=$actual.Clone()
 if($changed[$name] -is [bool]){$changed[$name]=!$changed[$name]}
 elseif($changed[$name] -is [int]){$changed[$name]=[int]$changed[$name]+1}
 else{$changed[$name]=[string]$changed[$name]+'-changed'}
 $refused=$false;try{Assert-SecureMcpFrozenReconnectInvocation $frozen $changed 'fixture-packet' ('c'*64)}catch{$refused=$true}
 Check $refused ('CHANGED_INVOCATION_'+$name)
}
$changed=$actual.Clone();$changed['unapproved']='extra';$refused=$false
try{Assert-SecureMcpFrozenReconnectInvocation $frozen $changed 'fixture-packet' ('c'*64)}catch{$refused=$true}
Check $refused 'UNKNOWN_INVOCATION_FIELD'
# Recovery is a material frozen invocation field, not an ambient mode toggle.
$changed=$actual.Clone();$changed.RecoverStoppedSameAlias=$true;$refused=$false
try{Assert-SecureMcpFrozenReconnectInvocation $frozen $changed 'fixture-packet' ('c'*64)}catch{$refused=$true}
Check $refused 'UNFROZEN_RECOVERY_FLAG'
$recoveryFrozen=$frozen.PSObject.Copy()
$recoveryFrozen|Add-Member NoteProperty RecoverStoppedSameAlias $true
$recoveryFrozen|Add-Member NoteProperty ExpectedReconnectResultSha256 ('d'*64)
$recoveryActual=$actual.Clone();$recoveryActual.RecoverStoppedSameAlias=$true;$recoveryActual.ExpectedReconnectResultSha256='d'*64
Assert-SecureMcpFrozenReconnectInvocation $recoveryFrozen $recoveryActual 'fixture-packet' ('c'*64)
Check $true 'EXACT_FROZEN_RECOVERY_IDENTITY'
foreach($field in @('RecoverStoppedSameAlias','ExpectedReconnectResultSha256')){
    $changed=$recoveryActual.Clone();$changed[$field]=if($field -ceq 'RecoverStoppedSameAlias'){$false}else{'e'*64}
    $refused=$false;try{Assert-SecureMcpFrozenReconnectInvocation $recoveryFrozen $changed 'fixture-packet' ('c'*64)}catch{$refused=$true}
    Check $refused ('RECOVERY_FIELD_CHANGED_'+$field)
}
$badRecovery=$recoveryFrozen.PSObject.Copy();$badRecovery.ExpectedReconnectResultSha256='not-a-digest';$badActual=$recoveryActual.Clone();$badActual.ExpectedReconnectResultSha256='not-a-digest';$refused=$false
try{Assert-SecureMcpFrozenReconnectInvocation $badRecovery $badActual 'fixture-packet' ('c'*64)}catch{$refused=$true}
Check $refused 'RECOVERY_REFERENCE_NOT_A_DIGEST'
$stamp='2026-11-29T20:00:00.1234567Z';$guid=[Guid]::NewGuid()
$expected=@{packetSha256=('a'*64);intentSha256=('b'*64);startRequestSha256=('c'*64);taskDefinitionSha256=('d'*64);pid=123;createdTicks=[DateTimeOffset]::Parse($stamp).UtcTicks;instanceGuid=$guid;enginePid=123;engineRelationship='OWNER_PROCESS'}
$entry=[pscustomobject]@{scope='EXACT_FROZEN_OWNER_TASK';packetSha256=('a'*64);intentSha256=('b'*64);startRequestSha256=('c'*64);taskDefinitionSha256=('d'*64);pid=123;createdUtc=$stamp;taskInstanceGuid=$guid.ToString('D');taskEngineIdentityVerified=$true;enginePid=123;engineRelationship='OWNER_PROCESS'}
Assert-SecureMcpOwnerInvocationEntry $entry $expected
Check $true 'EXACT_OWNER_INVOCATION_ENTRY'
foreach($name in @($entry.PSObject.Properties.Name)){
 $changed=$entry.PSObject.Copy()
 if($changed.$name -is [bool]){$changed.$name=$false}
 elseif($changed.$name -is [int]){$changed.$name=[int]$changed.$name+1}
 elseif($name -ceq 'createdUtc'){$changed.$name='2026-11-29T20:00:01.1234567Z'}
 elseif($name -ceq 'taskInstanceGuid'){$changed.$name=[Guid]::NewGuid().ToString('D')}
 else{$changed.$name=[string]$changed.$name+'-changed'}
 $refused=$false;try{Assert-SecureMcpOwnerInvocationEntry $changed $expected}catch{$refused=$true}
 Check $refused ('CHANGED_OWNER_ENTRY_'+$name)
}
$temp=Join-Path ([IO.Path]::GetTempPath()) ('catdesk-qualified-task-host-'+[Guid]::NewGuid().ToString('N'))
[void][IO.Directory]::CreateDirectory((Join-Path $temp 'controller/scripts'))
try{
 $files=@()
 foreach($relative in @('scripts/setup-secure-mcp.ps1','scripts/start-catdesk-stack.ps1','scripts/catdesk-release-recovery.ps1','scripts/query-catdesk-windows-inventory.ps1')){
  $dest=Join-Path (Join-Path $temp 'controller') $relative;$text=[IO.File]::ReadAllText((Join-Path (Split-Path -Parent $PSScriptRoot) $relative)).Replace(([string][char]13+[char]10),[string][char]10);[IO.File]::WriteAllText($dest,$text,[Text.UTF8Encoding]::new($false))
  $files+=@{path=$relative;sha256=(Get-FileHash -LiteralPath $dest).Hash.ToLowerInvariant()}
 }
 $wrapper=Join-Path $temp 'invoke-reviewed-secure-mcp-owner-once.ps1';$text=[IO.File]::ReadAllText((Join-Path $PSScriptRoot 'invoke-reviewed-secure-mcp-owner-once.ps1')).Replace(([string][char]13+[char]10),[string][char]10);[IO.File]::WriteAllText($wrapper,$text,[Text.UTF8Encoding]::new($false))
 $receipt=Join-Path $temp 'ordinary-child-qualification.private.json'
 $receiptBytes=[Text.Encoding]::UTF8.GetBytes([IO.File]::ReadAllText((Join-Path (Split-Path -Parent $PSScriptRoot) 'docs/verification/SECURE_MCP_OWNED_TASK_CHILD_LIFETIME_2026_11_29.json')).Replace(([string][char]13+[char]10),[string][char]10))
 [IO.File]::WriteAllBytes($receipt,$receiptBytes);$receiptHash=(Get-FileHash -LiteralPath $receipt).Hash.ToLowerInvariant()
 $params=Join-Path $temp 'reconnect-parameters.private.json';[IO.File]::WriteAllText($params,'{}')
 $manifest=@{scope='INERT_QUALIFICATION_CONTROLLER_PACKAGE_NOT_PRODUCTION_INSTALL';sourceCommit='fixture-not-release-authority';files=$files;parametersSha256=(Get-FileHash -LiteralPath $params).Hash.ToLowerInvariant()}
 $manifestPath=Join-Path $temp 'manifest.private.json'
 $fixtureHost=[Diagnostics.Process]::GetCurrentProcess().MainModule.FileName
 $packet=@{purpose='QUALIFY_INDEPENDENT_OWNER_ONCE';expiresUtc=[DateTimeOffset]::UtcNow.AddMinutes(2).ToUnixTimeSeconds();taskName='CatDesk.SecureMcp.Once.0123456789abcdef';expectedUserSid=[Security.Principal.WindowsIdentity]::GetCurrent().User.Value;wrapperSha256=(Get-FileHash -LiteralPath $wrapper).Hash.ToLowerInvariant();ownedTaskLifetimeReceiptSha256=$receiptHash;hostPath=$fixtureHost;hostSha256=(Get-FileHash -LiteralPath $fixtureHost).Hash.ToLowerInvariant();controllerSourceCommit='fixture-not-release-authority'}
 $packetPath=Join-Path $temp 'owner-packet.private.json';$controller=Join-Path $temp 'controller/scripts/setup-secure-mcp.ps1'
 foreach($case in @('NO_PACKET','PACKET_HASH','ADAPTER_HASH','LIFETIME_HASH','LIFETIME_BYTES','ACCOUNT','HOST_HASH','RECONNECT_WITH_UNREVIEWED_SCOPE','CONTROLLER_PATH','VALID_FILES_DIRECT_CALLER')){
  $current=$packet.Clone();$currentManifest=$manifest.Clone();$selectedController=$controller
  [IO.File]::WriteAllBytes($receipt,$receiptBytes)
  switch($case){
   ADAPTER_HASH {$current.wrapperSha256=('0'*64)}
   LIFETIME_HASH {$current.ownedTaskLifetimeReceiptSha256=('0'*64)}
   LIFETIME_BYTES {[IO.File]::WriteAllText($receipt,'{}')}
   ACCOUNT {$current.expectedUserSid='S-1-5-18'}
   HOST_HASH {$current.hostSha256=('0'*64)}
   RECONNECT_WITH_UNREVIEWED_SCOPE {$current.purpose='EXISTING_SAME_ALIAS_RECONNECT_ONCE'}
   CONTROLLER_PATH {$selectedController=Join-Path $temp 'other.ps1'}
  }
  [IO.File]::WriteAllText($manifestPath,($currentManifest|ConvertTo-Json -Depth 5 -Compress))
  $current.controllerManifestSha256=(Get-FileHash -LiteralPath $manifestPath).Hash.ToLowerInvariant()
  [IO.File]::WriteAllText($packetPath,($current|ConvertTo-Json -Compress))
  $hash=(Get-FileHash -LiteralPath $packetPath).Hash.ToLowerInvariant()
  $selected=$packetPath
  if($case -ceq 'NO_PACKET'){$selected='';$hash=''}
  if($case -ceq 'PACKET_HASH'){$hash=('0'*64)}
  $result=Test-SecureMcpQualifiedScheduledHost -PacketPath $selected -PacketSha256 $hash -ControllerPath $selectedController -RequiredPurpose Qualification
  Check ($result.Verified -is [bool] -and !$result.Verified) ('UNPROVEN_HOST_ADMITTED_'+$case)
  Check ($result.processActions -eq 0 -and $result.credentialReads -eq 0) ('UNEXPECTED_EFFECTS_'+$case)
  if($case -ceq 'VALID_FILES_DIRECT_CALLER'){
   $mutation=Test-SecureMcpQualifiedScheduledHost -PacketPath $selected -PacketSha256 $hash -ControllerPath $selectedController -RequiredPurpose Reconnect -ActualInvocation $actual
   Check (!$mutation.Verified -and !$mutation.ReconnectEligible -and $mutation.state -ceq 'SECURE_MCP_RECONNECT_TASK_PROOF_SCOPE_INVALID') 'QUALIFICATION_PACKET_CANNOT_CONFER_RECONNECT'
  }
  if($case -ceq 'VALID_FILES_DIRECT_CALLER'){Check ($result.state -ceq 'SECURE_MCP_RECONNECT_TASK_ACTION_UNPROVEN') 'DIRECT_CALLER_REFUSAL_NOT_TASK_BOUND'}
 }
}finally{
 $full=[IO.Path]::GetFullPath($temp);$allowed=[IO.Path]::GetFullPath([IO.Path]::GetTempPath())
 if(!$full.StartsWith($allowed,[StringComparison]::OrdinalIgnoreCase) -or !([IO.Path]::GetFileName($full)).StartsWith('catdesk-qualified-task-host-')){throw 'QUALIFIED_FIXTURE_CLEANUP_TARGET_INVALID'}
 Remove-Item -LiteralPath $full -Recurse -Force
}
[pscustomobject]@{state='PASS';checks=$checks;artifactCases=10;frozenInvocationAndOwnerEntryMutationMatrix=$true;validFrozenFilesDoNotAdmitDirectCaller=$true;taskRegistrations=0;credentialReads=0;processActions=0;productionActions=0;fixtureRemoved=$true}|ConvertTo-Json -Compress
