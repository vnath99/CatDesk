#Requires -Version 7.5
[CmdletBinding()]
param()
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$checks=0;$children=0
function Check([bool]$Value,[string]$Label){if(!$Value){throw "OWNER_FIXTURE_FAILED_$Label"};$script:checks++}
$root=Split-Path -Parent $PSScriptRoot
$wrapper=Join-Path $PSScriptRoot 'invoke-reviewed-secure-mcp-owner-once.ps1'
$tokens=$null;$errors=$null
$ast=[Management.Automation.Language.Parser]::ParseFile($wrapper,[ref]$tokens,[ref]$errors)
Check ($errors.Count -eq 0) 'PARSE'
foreach($name in @('Need','Task-Matches','Get-ExactOwnerTask')){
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
$temp=Join-Path ([IO.Path]::GetTempPath()) ('catdesk-owner-source-fixture-'+[Guid]::NewGuid().ToString('N'))
$active=[Collections.Generic.List[Diagnostics.Process]]::new()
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
 Check (!(& $probe.ExportedCommands['Test-IndependentBackendHandoffHost'])) 'ACTUAL_CONTAINED_TEST_HOST'
 [void][IO.Directory]::CreateDirectory((Join-Path $temp 'owner-attempt'))
 $run=Invoke-FixtureChild 'owner' $hash
 Check ($run.exitCode -eq 0) 'ACTUAL_OWNER_GUARD_EXIT'
 $r=Get-Content -LiteralPath (Join-Path $temp 'owner-attempt/owner-result.private.json') -Raw | ConvertFrom-Json
 Check ($r.state -ceq 'SECURE_MCP_RECONNECT_INDEPENDENT_HOST_REQUIRED' -and !$r.controllerEntered -and !$r.stopInvoked -and !$r.connectInvoked -and !$r.replayAllowed) 'ACTUAL_JOB_REFUSED_BEFORE_CONTROLLER'
 $before=(Get-FileHash -LiteralPath (Join-Path $temp 'owner-attempt/owner-entry.private.json')).Hash
 $run=Invoke-FixtureChild 'owner' $hash
 Check ($run.exitCode -ne 0) 'DUPLICATE_OWNER_ENTRY_REFUSED'
 Check ((Get-FileHash -LiteralPath (Join-Path $temp 'owner-attempt/owner-entry.private.json')).Hash -ceq $before) 'ORIGINAL_ENTRY_PRESERVED'
 Check (!(Test-Path -LiteralPath (Join-Path $temp '.catdesk'))) 'NO_CONTROLLER_JOURNAL_OR_STATE'
}finally{
 foreach($child in $active){try{if(!$child.HasExited){$child.Kill();[void]$child.WaitForExit(5000)};Check $child.HasExited 'OWNED_CHILD_EXIT'}finally{$child.Dispose()}}
 if(Test-Path -LiteralPath $temp){
  $resolved=[IO.Path]::GetFullPath($temp)
  Check ($resolved.StartsWith([IO.Path]::GetFullPath([IO.Path]::GetTempPath()),[StringComparison]::OrdinalIgnoreCase) -and ([IO.Path]::GetFileName($resolved)).StartsWith('catdesk-owner-source-fixture-')) 'CLEANUP_CONTAINED'
  Remove-Item -LiteralPath $resolved -Recurse -Force
 }
}
Check (!(Test-Path -LiteralPath $temp)) 'TEMP_REMOVED'
[pscustomobject]@{state='PASS';checks=$checks;actualOwnedWindowsChildren=$children;actualWindowsInMemoryTaskDefinition=$true;actualUnchangedJobGuardRefusedBeforeController=$true;schedulerRegistrationCalls=0;schedulerStartCalls=0;productionActions=0;ownedChildrenExited=$true;fixtureRemoved=$true;qualification='SOURCE_AND_CONTAINED_OWNER_REFUSAL_NOT_SCHEDULER_OR_INSTALLED_ACCEPTANCE'}|ConvertTo-Json -Compress

