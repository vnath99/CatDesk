#Requires -Version 7.5
[CmdletBinding()]
param()
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$checks=0;$children=0
function Check([bool]$Value,[string]$Label){if(!$Value){throw "OWNER_FIXTURE_FAILED_$Label"};$script:checks++}
$root=Split-Path -Parent $PSScriptRoot
$wrapper=Join-Path $PSScriptRoot 'invoke-reviewed-secure-mcp-owner-once.ps1'
. (Join-Path $PSScriptRoot 'catdesk-release-recovery.ps1')
$tokens=$null;$errors=$null
$ast=[Management.Automation.Language.Parser]::ParseFile($wrapper,[ref]$tokens,[ref]$errors)
Check ($errors.Count -eq 0) 'PARSE'
foreach($name in @('Need','Task-Matches','Get-ExactOwnerTask','Read-OwnerEvidence','Assert-OwnerDemandRecords','Assert-OwnerControllerFacts','Get-OwnerFinalState','Find-ExactOwnerRunningTask','Get-OwnerEngineRelationship','Get-OwnerCurrentJobObservation')){
    $node=$ast.Find({param($n)$n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -ceq $name}.GetNewClosure(),$true)
    Check ($null -ne $node) 'HELPER_PRESENT'
    . ([scriptblock]::Create($node.Extent.Text))
}
$sid=[Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$hostPath=[Diagnostics.Process]::GetCurrentProcess().MainModule.FileName
$action=New-ScheduledTaskAction -Execute $hostPath -Argument '-NoProfile' -WorkingDirectory $env:TEMP
$principal=New-ScheduledTaskPrincipal -UserId $sid -LogonType Interactive -RunLevel Limited
$settings=New-ScheduledTaskSettingsSet -ExecutionTimeLimit (New-TimeSpan -Seconds 180) -MultipleInstances IgnoreNew -Hidden -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
$definition=New-ScheduledTask -Action $action -Principal $principal -Settings $settings
Check ($null -eq $definition.Triggers) 'ACTUAL_WINDOWS_NULL_TRIGGERS'
Check (Task-Matches $definition $sid $hostPath '-NoProfile' $env:TEMP) 'ACTUAL_IN_MEMORY_DEFINITION_ACCEPTED'
function New-FakeDefinition {
 [pscustomobject]@{
  TaskName='CatDesk.SecureMcp.Once.0123456789abcdef';State='Ready'
  Principal=[pscustomobject]@{UserId=$sid;RunLevel=0;LogonType=3}
  Actions=@([pscustomobject]@{Execute=$hostPath;Arguments='-NoProfile';WorkingDirectory=$env:TEMP})
  Triggers=$null
  Settings=[pscustomobject]@{Enabled=$true;AllowDemandStart=$true;RestartCount=0;MultipleInstances=2;ExecutionTimeLimit='PT3M'}
 }
}
Check (Task-Matches (New-FakeDefinition) $sid $hostPath '-NoProfile' $env:TEMP) 'FIXTURE_POSITIVE'
foreach($case in @('SID','ELEVATION','LOGON','EXECUTABLE','ARGUMENTS','CWD','TRIGGER','TWO_ACTIONS','DISABLED','NO_DEMAND','RESTART','MULTIPLE','UNBOUNDED','MALFORMED_LIMIT')){
 $d=New-FakeDefinition
 switch($case){
  SID {$d.Principal.UserId='S-1-5-18'}
  ELEVATION {$d.Principal.RunLevel=1}
  LOGON {$d.Principal.LogonType=5}
  EXECUTABLE {$d.Actions[0].Execute='other.exe'}
  ARGUMENTS {$d.Actions[0].Arguments='other'}
  CWD {$d.Actions[0].WorkingDirectory='other'}
  TRIGGER {$d.Triggers=@([pscustomobject]@{Enabled=$true})}
  TWO_ACTIONS {$d.Actions=@($d.Actions[0],$d.Actions[0])}
  DISABLED {$d.Settings.Enabled=$false}
  NO_DEMAND {$d.Settings.AllowDemandStart=$false}
  RESTART {$d.Settings.RestartCount=1}
  MULTIPLE {$d.Settings.MultipleInstances=0}
  UNBOUNDED {$d.Settings.ExecutionTimeLimit='PT0S'}
  MALFORMED_LIMIT {$d.Settings.ExecutionTimeLimit='not-a-duration'}
 }
 Check (!(Task-Matches $d $sid $hostPath '-NoProfile' $env:TEMP)) $case
}
Check (!(Task-Matches $null $sid $hostPath '-NoProfile' $env:TEMP)) 'NULL_TASK'
Check (!(Task-Matches ([pscustomobject]@{}) $sid $hostPath '-NoProfile' $env:TEMP)) 'MISSING_FIELDS'
# Only this local function supplies task data. No registration/start occurs.
$script:FakeTaskQuery='NONE'
function Get-ScheduledTask {
 param($TaskPath,$ErrorAction)
 switch($script:FakeTaskQuery){
  'NONE' {return}
  'ONE' {New-FakeDefinition;return}
  'DENIED' {throw 'FIXTURE_ACCESS_DENIED'}
  'TWO' {New-FakeDefinition;New-FakeDefinition}
 }
}
Check ($null -eq (Get-ExactOwnerTask 'CatDesk.SecureMcp.Once.0123456789abcdef')) 'ABSENCE'
$script:FakeTaskQuery='ONE'
Check ($null -ne (Get-ExactOwnerTask 'CatDesk.SecureMcp.Once.0123456789abcdef')) 'EXACT_LOOKUP'
$script:FakeTaskQuery='DENIED';$refused=$false
try{Get-ExactOwnerTask 'CatDesk.SecureMcp.Once.0123456789abcdef'|Out-Null}catch{$refused=$_.Exception.Message -ceq 'FIXTURE_ACCESS_DENIED'}
Check $refused 'DENIED_IS_NOT_ABSENT'
$script:FakeTaskQuery='TWO';$refused=$false
try{Get-ExactOwnerTask 'CatDesk.SecureMcp.Once.0123456789abcdef'|Out-Null}catch{$refused=$_.Exception.Message -ceq 'OWNER_TASK_IDENTITY_AMBIGUOUS'}
Check $refused 'AMBIGUOUS_TASKS'
# Read only current immediate Job metadata; never create/change a Job.
$job=Get-OwnerCurrentJobObservation
Check ($job.membershipQuerySucceeded -and $job.inJob) 'ACTUAL_CURRENT_JOB_MEMBERSHIP_READ'
Check ($job.limitsQuerySucceeded -and $job.structureBytes -in @(112,144)) 'ACTUAL_CURRENT_JOB_LIMITS_READ'
Check ($job.processOrJobActions -eq 0 -and $job.scope -ceq 'CURRENT_PROCESS_IMMEDIATE_JOB_ONLY_OUTER_CHAIN_NOT_PROVEN') 'READONLY_JOB_SCOPE'
# Exact hidden-task projection and both positively observed engine identities.
$target=[pscustomobject]@{Name='fixture';Path='\fixture'}
$foreign=[pscustomobject]@{Name='fixture';Path='\other\fixture'}
Check ((Find-ExactOwnerRunningTask @($foreign,$target) 'fixture' '\fixture') -eq $target) 'EXACT_NATIVE_TASK_PROJECTION'
foreach($items in @(@($foreign),@($target,$target))){
 $refused=$false;try{Find-ExactOwnerRunningTask $items 'fixture' '\fixture'|Out-Null}catch{$refused=$true}
 Check $refused 'ABSENT_OR_DUPLICATE_NATIVE_TASK'
}
Check ((Get-OwnerEngineRelationship 12 12 11) -ceq 'OWNER_PROCESS') 'ENGINE_IS_ACTION_PROCESS'
Check ((Get-OwnerEngineRelationship 11 12 11) -ceq 'DIRECT_PARENT') 'ENGINE_IS_DIRECT_PARENT'
foreach($engine in @(0,-1,13)){
 $refused=$false;try{Get-OwnerEngineRelationship $engine 12 11|Out-Null}catch{$refused=$true}
 Check $refused 'UNRELATED_ENGINE_REFUSED'
}
# Closed result and settlement contracts are exercised independently of Task Scheduler.
function New-Facts {
 [pscustomobject]@{state='SECURE_MCP_RECONNECT_REPLACEMENT_READY';controllerEntered=$true;executionAttempted=$true;independentHostVerified=$true;stopInvoked=$true;connectInvoked=$true;replayAllowed=$false;webDiscoveryVerified=$false}
}
$f=New-Facts;Assert-OwnerControllerFacts $f
Check ((Get-OwnerFinalState $f 'EXACT_READY_TASK_REMOVED' '') -ceq 'OWNER_ADAPTER_COMPLETE') 'READY_CLEANUP_SETTLED'
foreach($state in @('SECURE_MCP_RECONNECT_REPLACEMENT_READY','SECURE_MCP_RECONNECT_EXISTING_RUNTIME_READY','SECURE_MCP_RECONNECT_RECOVERED_RUNTIME_READY')){
 $f=New-Facts;$f.state=$state
 if($state -ceq 'SECURE_MCP_RECONNECT_EXISTING_RUNTIME_READY'){$f.stopInvoked=$false;$f.connectInvoked=$false}
 if($state -ceq 'SECURE_MCP_RECONNECT_RECOVERED_RUNTIME_READY'){$f.stopInvoked=$false;$f.connectInvoked=$true}
 foreach($cleanup in @('TASK_CLEANUP_UNPROVEN_NO_RETRY','TASK_PRESERVED_STATE_OR_IDENTITY_UNPROVEN','NOT_CREATED')){
  Check ((Get-OwnerFinalState $f $cleanup '') -ceq 'OWNER_ADAPTER_SETTLEMENT_UNPROVEN_NO_RETRY') 'ANY_SUCCESS_REQUIRES_CLEANUP'
 }
}
$cold=New-Facts;$cold.state='SECURE_MCP_RECONNECT_RECOVERED_RUNTIME_READY';$cold.stopInvoked=$false
Check ((Get-OwnerFinalState $cold 'EXACT_READY_TASK_REMOVED' '') -ceq 'OWNER_ADAPTER_COMPLETE') 'RECOVERY_READY_WITH_NO_NEW_STOP'
foreach($field in @('stopInvoked','connectInvoked')){
 $bad=$cold.PSObject.Copy();$bad.$field=!$bad.$field;$refused=$false
 try{Assert-OwnerControllerFacts $bad}catch{$refused=$true}
 Check $refused ('RECOVERY_CONTRADICTORY_EFFECT_'+$field)
}
foreach($case in @('STOP_STRING','CONNECT_NULL','WEB_TRUE','REPLAY_TRUE','ENTRY_FALSE','EXECUTION_NULL','HOST_FALSE','EXTRA_FIELD','CONTRADICTORY_EFFECTS')){
 $f=New-Facts
 switch($case){
  STOP_STRING {$f.stopInvoked='true'}
  CONNECT_NULL {$f.connectInvoked=$null}
  WEB_TRUE {$f.webDiscoveryVerified=$true}
  REPLAY_TRUE {$f.replayAllowed=$true}
  ENTRY_FALSE {$f.controllerEntered=$false}
  EXECUTION_NULL {$f.executionAttempted=$null}
  HOST_FALSE {$f.independentHostVerified=$false}
  EXTRA_FIELD {$f|Add-Member -NotePropertyName unknown -NotePropertyValue 'untrusted'}
  CONTRADICTORY_EFFECTS {$f.connectInvoked=$false}
 }
 $refused=$false;try{Assert-OwnerControllerFacts $f}catch{$refused=$true}
 Check $refused $case
}
$qualified=New-Facts;$qualified.state='OWNER_INDEPENDENT_HOST_QUALIFIED';$qualified.controllerEntered=$false;$qualified.executionAttempted=$false;$qualified.stopInvoked=$false;$qualified.connectInvoked=$false
Check ((Get-OwnerFinalState $qualified 'EXACT_READY_TASK_REMOVED' '') -ceq 'OWNER_ADAPTER_QUALIFICATION_COMPLETE') 'INERT_QUALIFIED_NO_CONTROLLER'
Check ((Get-OwnerFinalState $qualified 'TASK_CLEANUP_UNPROVEN_NO_RETRY' '') -ceq 'OWNER_ADAPTER_SETTLEMENT_UNPROVEN_NO_RETRY') 'INERT_QUALIFICATION_REQUIRES_CLEANUP'
foreach($name in @('controllerEntered','executionAttempted','stopInvoked','connectInvoked')){
 $bad=$qualified.PSObject.Copy();$bad.$name=$true;$refused=$false;try{Assert-OwnerControllerFacts $bad}catch{$refused=$true}
 Check $refused ('INERT_NO_EFFECT_'+$name)
}
$f=New-Facts;$f.state='OWNER_CONTROLLER_REFUSED_NO_RETRY';$f.executionAttempted=$null;$f.stopInvoked=$null;$f.connectInvoked=$null
Assert-OwnerControllerFacts $f
Check ($null -eq $f.stopInvoked -and $null -eq $f.connectInvoked) 'UNKNOWN_EFFECTS_PRESERVED'

$temp=Join-Path ([IO.Path]::GetTempPath()) ('catdesk-owner-source-fixture-'+[Guid]::NewGuid().ToString('N'))
$active=[Collections.Generic.List[Diagnostics.Process]]::new()
$pins=[Collections.Generic.List[IO.FileStream]]::new();$fixtureFailure=$null
try{
 [void][IO.Directory]::CreateDirectory((Join-Path $temp 'controller/scripts'))
 Copy-Item -LiteralPath $wrapper -Destination (Join-Path $temp 'invoke-reviewed-secure-mcp-owner-once.ps1')
 $files=@()
 foreach($relative in @('scripts/setup-secure-mcp.ps1','scripts/start-catdesk-stack.ps1','scripts/catdesk-release-recovery.ps1','scripts/query-catdesk-windows-inventory.ps1')){
  $dest=Join-Path (Join-Path $temp 'controller') $relative
  Copy-Item -LiteralPath (Join-Path $root $relative) -Destination $dest
  $files+=@{path=$relative;sha256=(Get-FileHash -LiteralPath $dest).Hash.ToLowerInvariant()}
 }
 $parameters=@{Mode='reconnect';ForwardLocalMcpBearer=$true;ReconnectWorkspace=$temp;ConfigPath=(Join-Path $temp 'not-a-production-config.toml')}
 $parametersPath=Join-Path $temp 'reconnect-parameters.private.json'
 [IO.File]::WriteAllText($parametersPath,($parameters|ConvertTo-Json -Compress),[Text.UTF8Encoding]::new($false))
 $manifest=@{scope='INERT_EXACT_REVIEWED_CONTROLLER_PACKAGE_NOT_PRODUCTION_INSTALL';sourceCommit=('1'*40);files=$files;parametersSha256=(Get-FileHash -LiteralPath $parametersPath).Hash.ToLowerInvariant()}
 $manifestPath=Join-Path $temp 'manifest.private.json'
 [IO.File]::WriteAllText($manifestPath,($manifest|ConvertTo-Json -Depth 5 -Compress),[Text.UTF8Encoding]::new($false))
 $packet=@{purpose='EXISTING_SAME_ALIAS_RECONNECT_ONCE';expiresUtc=[DateTimeOffset]::UtcNow.AddMinutes(2).ToUnixTimeSeconds();taskName='CatDesk.SecureMcp.Once.0123456789abcdef';expectedUserSid=$sid;wrapperSha256=(Get-FileHash -LiteralPath $wrapper).Hash.ToLowerInvariant();controllerManifestSha256=(Get-FileHash -LiteralPath $manifestPath).Hash.ToLowerInvariant();controllerSourceCommit=('1'*40);nativeStateDirectory=$temp;hostPath=$hostPath;hostSha256=(Get-FileHash -LiteralPath $hostPath).Hash.ToLowerInvariant()}
 $packetPath=Join-Path $temp 'packet.private.json'
 function Save-Packet { [IO.File]::WriteAllText($packetPath,($packet|ConvertTo-Json -Compress),[Text.UTF8Encoding]::new($false));(Get-FileHash -LiteralPath $packetPath).Hash.ToLowerInvariant() }
 function Invoke-FixtureChild([string]$Mode,[string]$Hash){
  $start=[Diagnostics.ProcessStartInfo]::new($hostPath)
  foreach($arg in @('-NoProfile','-NonInteractive','-File',(Join-Path $temp 'invoke-reviewed-secure-mcp-owner-once.ps1'),'-Mode',$Mode,'-PacketPath',$packetPath,'-PacketSha256',$Hash)){[void]$start.ArgumentList.Add($arg)}
  $start.UseShellExecute=$false;$start.CreateNoWindow=$true;$start.RedirectStandardOutput=$true;$start.RedirectStandardError=$true
  $child=[Diagnostics.Process]::Start($start);$active.Add($child);$script:children++
  $out=$child.StandardOutput.ReadToEndAsync();$err=$child.StandardError.ReadToEndAsync()
  if(!$child.WaitForExit(20000)){$child.Kill();[void]$child.WaitForExit(5000);throw 'FIXTURE_CHILD_TIMEOUT'}
  [pscustomobject]@{exitCode=$child.ExitCode;stdout=$out.GetAwaiter().GetResult();stderr=$err.GetAwaiter().GetResult()}
 }
 $hash=Save-Packet
 $run=Invoke-FixtureChild 'preflight' $hash
 Check ($run.exitCode -eq 0) 'REAL_PREFLIGHT_EXIT'
 $value=$run.stdout|ConvertFrom-Json
 Check ($value.state -ceq 'REVIEWED_OWNER_PACKET_VALIDATED_NO_TASK' -and !$value.taskCreated -and $value.productionActions -eq 0) 'REAL_PREFLIGHT_STATE'
 Check (!(Test-Path -LiteralPath (Join-Path $temp 'owner-attempt'))) 'PREFLIGHT_NO_ATTEMPT'
 $packet.purpose='QUALIFY_INDEPENDENT_OWNER_ONCE';$inertHash=Save-Packet
 $run=Invoke-FixtureChild 'preflight' $inertHash
 Check ($run.exitCode -eq 0 -and ($run.stdout|ConvertFrom-Json).state -ceq 'REVIEWED_OWNER_PACKET_VALIDATED_NO_TASK') 'INERT_PACKET_PREFLIGHT_NO_TASK'
 $packet.purpose='EXISTING_SAME_ALIAS_RECONNECT_ONCE';$hash=Save-Packet
 $run=Invoke-FixtureChild 'preflight' ('0'*64)
 Check ($run.exitCode -ne 0 -and $run.stderr.Contains('OWNER_FILE_HASH_CHANGED')) 'WRONG_PACKET_HASH'
 $expiry=$packet.expiresUtc;$packet.expiresUtc=1;$hash=Save-Packet
 $run=Invoke-FixtureChild 'preflight' $hash
 Check ($run.exitCode -ne 0 -and $run.stderr.Contains('OWNER_PACKET_SCOPE_OR_EXPIRY_INVALID')) 'EXPIRED_PACKET'
 $packet.expiresUtc=$expiry;$packet.expectedUserSid='S-1-5-18';$hash=Save-Packet
 $run=Invoke-FixtureChild 'preflight' $hash
 Check ($run.exitCode -ne 0 -and $run.stderr.Contains('OWNER_ACCOUNT_MISMATCH')) 'OTHER_ACCOUNT'
 $packet.expectedUserSid=$sid;$hash=Save-Packet
 # Query the real, unchanged guard before allowing the actual fixture owner.
 $probe=New-Module -ArgumentList (Join-Path $temp 'controller/scripts/start-catdesk-stack.ps1'),$temp,$parameters.ConfigPath -ScriptBlock {
  param($Engine,$Workspace,$Config);. $Engine -Workspace $Workspace -ConfigPath $Config;Export-ModuleMember -Function Test-IndependentBackendHandoffHost
 }
 Check (!(& $probe.ExportedCommands['Test-IndependentBackendHandoffHost'])) 'ACTUAL_UNCHANGED_GUARD_ON_CONTAINED_TEST_HOST'
 [void][IO.Directory]::CreateDirectory((Join-Path $temp 'owner-attempt'))
 $run=Invoke-FixtureChild 'owner' $hash
 Check ($run.exitCode -ne 0 -and $run.stderr.Contains('OWNER_DEMAND_RECORDS_REQUIRED')) 'DIRECT_OWNER_MISSING_DEMAND_REFUSED'
 Check (!(Test-Path -LiteralPath (Join-Path $temp 'owner-attempt/owner-entry.private.json'))) 'NO_ENTRY_WITHOUT_PARENT_RECORDS'
 $diagnostic=Get-Content -LiteralPath (Join-Path $temp 'owner-attempt/admission-refusal.private.json') -Raw | ConvertFrom-Json
 Check ($diagnostic.state -ceq 'OWNER_DEMAND_RECORDS_REQUIRED' -and $diagnostic.packetSha256 -ceq $hash) 'EXACT_ADMISSION_DIAGNOSTIC_RETAINED'
 Check (!$diagnostic.controllerEntered -and !$diagnostic.stopInvoked -and !$diagnostic.connectInvoked -and !$diagnostic.replayAllowed) 'ADMISSION_DIAGNOSTIC_THIS_CALL_NO_EFFECTS'

 $run=Invoke-FixtureChild 'execute' $hash
 Check ($run.exitCode -ne 0 -and $run.stderr.Contains('OWNER_ATTEMPT_EXISTS_NO_RETRY')) 'DUPLICATE_ATTEMPT_CLOSED_BEFORE_SCHEDULER'
 Check (!(Test-Path -LiteralPath (Join-Path $temp '.catdesk'))) 'NO_CONTROLLER_JOURNAL_OR_STATE'
 $pins=[Collections.Generic.List[IO.FileStream]]::new()
 foreach($case in @('VALID','INTENT_PACKET','INTENT_TASK','INTENT_DEFINITION','INTENT_REPLAY','PID_TYPE','START_PACKET','START_TASK','START_DEFINITION','INTENT_HASH','COUNT','REPLAY')){
  $dir=Join-Path $temp ('records-'+$case);[void][IO.Directory]::CreateDirectory($dir)
  $intent=@{scope='EXACT_ONE_DEMAND_OWNER_INTENT';packetSha256=('a'*64);taskName='fixture';taskDefinitionSha256=('b'*64);coordinatorPid=$PID;coordinatorCreatedUtc=[DateTimeOffset]::UtcNow.ToString('o');replayAllowed=$false}
  switch($case){
   INTENT_PACKET {$intent.packetSha256=('c'*64)}
   INTENT_TASK {$intent.taskName='other'}
   INTENT_DEFINITION {$intent.taskDefinitionSha256=('c'*64)}
   INTENT_REPLAY {$intent.replayAllowed=$true}
   PID_TYPE {$intent.coordinatorPid='123'}
  }
  $ip=Join-Path $dir 'intent.private.json';[IO.File]::WriteAllText($ip,($intent|ConvertTo-Json -Compress))
  $start=@{packetSha256=('a'*64);taskName='fixture';taskDefinitionSha256=('b'*64);intentSha256=(Get-FileHash -LiteralPath $ip).Hash.ToLowerInvariant();startInvocations=1;replayAllowed=$false}
  switch($case){
   START_PACKET {$start.packetSha256=('c'*64)}
   START_TASK {$start.taskName='other'}
   START_DEFINITION {$start.taskDefinitionSha256=('c'*64)}
   INTENT_HASH {$start.intentSha256=('c'*64)}
   COUNT {$start.startInvocations=2}
   REPLAY {$start.replayAllowed=$true}
  }
  [IO.File]::WriteAllText((Join-Path $dir 'start-requested.private.json'),($start|ConvertTo-Json -Compress))
  $refused=$false
  try{Assert-OwnerDemandRecords $dir ('a'*64) 'fixture' ('b'*64)|Out-Null}catch{$refused=$true}
  finally{foreach($pin in $pins){$pin.Dispose()};$pins.Clear()}
  Check ($refused -eq ($case -cne 'VALID')) ('BOUND_DEMAND_'+$case)
 }
 # The actual outer finally covers both cleanup and final evidence publication.
 $outer=@($ast.EndBlock.Statements|Where-Object{$_ -is [Management.Automation.Language.TryStatementAst]})[-1]
 Check ($outer.Body.Extent.Text.Contains("'cleanup.private.json'") -and $outer.Body.Extent.Text.Contains("'final.private.json'")) 'PUBLICATIONS_INSIDE_OUTER_FINALLY'
 $setupAst=[Management.Automation.Language.Parser]::ParseFile((Join-Path $root 'scripts/setup-secure-mcp.ps1'),[ref]$tokens,[ref]$errors)
 $node=$setupAst.Find({param($n)$n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -ceq 'Initialize-SecureMcpRetainedOwnerType'},$true)
 . ([scriptblock]::Create($node.Extent.Text));Initialize-SecureMcpRetainedOwnerType
 $start=[Diagnostics.ProcessStartInfo]::new($hostPath)
 foreach($arg in @('-NoProfile','-NonInteractive','-Command','Start-Sleep -Seconds 30')){[void]$start.ArgumentList.Add($arg)}
 $start.UseShellExecute=$false;$start.CreateNoWindow=$true
 $sleep=[Diagnostics.Process]::Start($start);$active.Add($sleep);$children++
 $process=Get-Process -Id $sleep.Id
 $witnessPath=Join-Path $temp 'actual-process-witness.private.json'
 $stamp=$sleep.StartTime.ToUniversalTime().ToString('o')
 [IO.File]::WriteAllText($witnessPath,(@{createdUtc=$stamp;expectedOwnerCreatedUtc=$stamp}|ConvertTo-Json -Compress))
 $literal=Read-OwnerEvidence $witnessPath
 Check ($literal.value.createdUtc -is [string] -and $literal.value.createdUtc -ceq $stamp) 'ACTUAL_PROCESS_LITERAL_WITNESS'
 Check ([DateTimeOffset]::Parse($literal.value.createdUtc).UtcTicks -eq $sleep.StartTime.ToUniversalTime().Ticks) 'ACTUAL_PROCESS_UTC_TICKS_PRESERVED'
 function Bind-Timestamp([string]$Value){$Value}
 Check ((Bind-Timestamp $literal.value.expectedOwnerCreatedUtc) -ceq $stamp) 'PARAMETER_TIMESTAMP_LITERAL_BINDING'
 $directReaders=@($ast.FindAll({param($n)$n -is [Management.Automation.Language.CommandAst] -and $n.GetCommandName() -ceq 'ConvertFrom-Json'},$true))
 Check ($directReaders.Count -eq 3) 'ONLY_PRE_IMPORT_INPUTS_USE_DIRECT_READER'
 foreach($reader in $directReaders){Check ($reader.Extent.Text.Contains('-DateKind String')) 'PRE_IMPORT_DATE_KIND_EXPLICIT'}
 $instance=[CatDesk.SecureMcp.RetainedOwnerV1]::Pin($process,$sleep.Id,$sleep.StartTime.ToUniversalTime().Ticks,$hostPath)
 $pin=[IO.File]::OpenRead($packetPath);$pins.Add($pin)
 $refused=$false
 try{& ([scriptblock]::Create("try {throw 'FIXTURE_SETTLEMENT_PUBLICATION_FAILURE'} finally "+$outer.Finally.Extent.Text))}
 catch{$refused=$_.Exception.GetBaseException().Message -ceq 'FIXTURE_SETTLEMENT_PUBLICATION_FAILURE'}
 Check $refused 'ACTUAL_OUTER_FINALLY_INJECTED_FAILURE'
 $closed=$false;try{[void]$instance.VerifyExit()}catch{$closed=$_.Exception.GetBaseException().Message -ceq 'SECURE_MCP_OWNER_PIN_CLOSED'}
 Check $closed 'RETAINED_REFERENCE_DISPOSED'
 $closed=$false;try{[void]$process.WaitForExit(0)}catch{$closed=$true}
 Check $closed 'PROCESS_WRAPPER_DISPOSED'
 $closed=$false;try{[void]$pin.ReadByte()}catch{$closed=$_.Exception.GetBaseException() -is [ObjectDisposedException]}
 Check $closed 'FILE_PIN_DISPOSED'
 Check (!$sleep.HasExited) 'DISPOSAL_DID_NOT_STOP_CHILD'
 $sleep.Kill();Check ($sleep.WaitForExit(5000)) 'OWNED_DISPOSAL_CHILD_EXIT'

}catch{$fixtureFailure=$_}
finally{
 foreach($held in $pins){$held.Dispose()}
 foreach($child in $active){try{if(!$child.HasExited){$child.Kill();[void]$child.WaitForExit(5000)};Check $child.HasExited 'OWNED_CHILD_EXIT'}finally{$child.Dispose()}}
 if(Test-Path -LiteralPath $temp){
  $resolved=[IO.Path]::GetFullPath($temp)
  Check ($resolved.StartsWith([IO.Path]::GetFullPath([IO.Path]::GetTempPath()),[StringComparison]::OrdinalIgnoreCase) -and ([IO.Path]::GetFileName($resolved)).StartsWith('catdesk-owner-source-fixture-')) 'CLEANUP_CONTAINED'
  try{Remove-Item -LiteralPath $resolved -Recurse -Force}catch{if($null -eq $fixtureFailure){$fixtureFailure=$_}}
 }
}
if($null -ne $fixtureFailure){throw $fixtureFailure}
Check (!(Test-Path -LiteralPath $temp)) 'TEMP_REMOVED'
[pscustomobject]@{state='PASS';checks=$checks;actualOwnedWindowsChildren=$children;actualWindowsInMemoryTaskDefinition=$true;actualUnchangedJobGuardOnContainedHost=$true;directOwnerWithoutDemandRecordsRefused=$true;actualRetainedReferenceDisposalOnInjectedPublicationFailure=$true;schedulerRegistrationCalls=0;schedulerStartCalls=0;productionActions=0;ownedChildrenExited=$true;fixtureRemoved=$true;qualification='SOURCE_AND_CONTAINED_OWNER_REFUSAL_NOT_SCHEDULER_OR_INSTALLED_ACCEPTANCE'}|ConvertTo-Json -Compress

