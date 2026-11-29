#Requires -Version 7.5
[CmdletBinding()]
param([Parameter(Mandatory)][string]$EvidenceDirectory,[switch]$Execute)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$root=Split-Path -Parent $PSScriptRoot
$allowed=[IO.Path]::GetFullPath((Join-Path $root 'target'))+[IO.Path]::DirectorySeparatorChar
$evidence=[IO.Path]::GetFullPath($EvidenceDirectory)
if(!$evidence.StartsWith($allowed,[StringComparison]::OrdinalIgnoreCase) -or
 !([IO.Path]::GetFileName($evidence)).StartsWith('ordinary-child-lifetime-')){throw 'LIFETIME_EVIDENCE_ROOT_INVALID'}
if(!$Execute){[pscustomobject]@{state='UNRUN_ORDINARY_CHILD_LIFETIME_QUALIFICATION';taskStarts=0;productionActions=0}|ConvertTo-Json -Compress;return}
if(Test-Path -LiteralPath $evidence){throw 'LIFETIME_ATTEMPT_EXISTS_NO_RETRY'}
[void][IO.Directory]::CreateDirectory($evidence)
. (Join-Path $PSScriptRoot 'catdesk-release-recovery.ps1')
$wrapper=Join-Path $PSScriptRoot 'invoke-reviewed-secure-mcp-owner-once.ps1'
$t=$null;$errors=$null;$ast=[Management.Automation.Language.Parser]::ParseFile($wrapper,[ref]$t,[ref]$errors)
if($errors.Count -gt 0){throw 'LIFETIME_SOURCE_PARSE_FAILED'}
foreach($name in @('Need','Task-Matches','Get-ExactOwnerTask','Get-OwnerCurrentJobObservation')){
 $node=$ast.Find({param($n)$n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -ceq $name}.GetNewClosure(),$true)
 if($null -eq $node){throw 'LIFETIME_REVIEWED_HELPER_MISSING'}
 . ([scriptblock]::Create($node.Extent.Text))
 if($name -ceq 'Get-OwnerCurrentJobObservation'){$jobSource=$node.Extent.Text}
}
$setup=Join-Path $PSScriptRoot 'setup-secure-mcp.ps1'
$ast=[Management.Automation.Language.Parser]::ParseFile($setup,[ref]$t,[ref]$errors)
foreach($name in @('ConvertTo-NativeCommandLineArgument','Initialize-SecureMcpRetainedOwnerType')){
 $node=$ast.Find({param($n)$n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -ceq $name}.GetNewClosure(),$true)
 if($null -eq $node){throw 'LIFETIME_RETAINED_HELPER_MISSING'};. ([scriptblock]::Create($node.Extent.Text))
}
Initialize-SecureMcpRetainedOwnerType
$fixtureHost=[Diagnostics.Process]::GetCurrentProcess().MainModule.FileName
$hostHash=(Get-FileHash -LiteralPath $fixtureHost).Hash.ToLowerInvariant()
$sid=[Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$childSource=@'
param([Parameter(Mandatory)][string]$Evidence)
$ErrorActionPreference='Stop'
__JOB_SOURCE__
$final=Join-Path $Evidence 'child-job.private.json';[IO.File]::WriteAllText(($final+'.tmp'),((Get-OwnerCurrentJobObservation)|ConvertTo-Json -Compress),[Text.UTF8Encoding]::new($false));[IO.File]::Move(($final+'.tmp'),$final)
Start-Sleep -Seconds 60
'@
$ownerSource=@'
param([Parameter(Mandatory)][string]$Evidence)
$ErrorActionPreference='Stop'
__JOB_SOURCE__
$final=Join-Path $Evidence 'task-job.private.json';[IO.File]::WriteAllText(($final+'.tmp'),((Get-OwnerCurrentJobObservation)|ConvertTo-Json -Compress),[Text.UTF8Encoding]::new($false));[IO.File]::Move(($final+'.tmp'),$final)
$start=[Diagnostics.ProcessStartInfo]::new([Diagnostics.Process]::GetCurrentProcess().MainModule.FileName)
foreach($arg in @('-NoProfile','-NonInteractive','-File',(Join-Path $Evidence 'child.ps1'),'-Evidence',$Evidence)){[void]$start.ArgumentList.Add($arg)}
$start.UseShellExecute=$false;$start.CreateNoWindow=$true
$child=[Diagnostics.Process]::Start($start)
try{
 $identity=@{pid=$child.Id;createdUtc=$child.StartTime.ToUniversalTime().ToString('o');image=[Diagnostics.Process]::GetCurrentProcess().MainModule.FileName;maximumChildSeconds=60;breakawayFlagsUsed=$false}
 $final=Join-Path $Evidence 'child-identity.private.json';[IO.File]::WriteAllText(($final+'.tmp'),($identity|ConvertTo-Json -Compress),[Text.UTF8Encoding]::new($false));[IO.File]::Move(($final+'.tmp'),$final)
 $clock=[Diagnostics.Stopwatch]::StartNew()
 while(!(Test-Path -LiteralPath (Join-Path $Evidence 'child-pinned.private.json')) -and $clock.Elapsed.TotalSeconds -lt 10){Start-Sleep -Milliseconds 100}
 if(!(Test-Path -LiteralPath (Join-Path $Evidence 'child-pinned.private.json'))){throw 'LIFETIME_COORDINATOR_PIN_NOT_ACKNOWLEDGED'}
}finally{$child.Dispose()}
'@
$childSource=$childSource.Replace('__JOB_SOURCE__',$jobSource)
$ownerSource=$ownerSource.Replace('__JOB_SOURCE__',$jobSource)
$childPath=Join-Path $evidence 'child.ps1';$ownerPath=Join-Path $evidence 'task-owner.ps1'
[IO.File]::WriteAllText($childPath,$childSource,[Text.UTF8Encoding]::new($false))
[IO.File]::WriteAllText($ownerPath,$ownerSource,[Text.UTF8Encoding]::new($false))
$taskName='CatDesk.SecureMcp.Lifetime.'+[Guid]::NewGuid().ToString('N').Substring(0,16)
$arguments=(@('-NoProfile','-NonInteractive','-WindowStyle','Hidden','-File',$ownerPath,'-Evidence',$evidence)|ForEach-Object{ConvertTo-NativeCommandLineArgument $_}) -join ' '
$manifest=@{scope='ONE_INERT_ORDINARY_CHILD_LIFETIME_NO_PRODUCTION';createdUtc=[DateTimeOffset]::UtcNow.ToString('o');taskName=$taskName;hostSha256=$hostHash;wrapperSha256=(Get-FileHash -LiteralPath $wrapper).Hash.ToLowerInvariant();coordinatorPid=$PID;coordinatorCreatedUtc=(Get-Process -Id $PID).StartTime.ToUniversalTime().ToString('o');childSourceSha256=(Get-FileHash -LiteralPath $childPath).Hash.ToLowerInvariant();ownerSourceSha256=(Get-FileHash -LiteralPath $ownerPath).Hash.ToLowerInvariant();replayAllowed=$false;maximumTaskSeconds=180;maximumChildSeconds=60}
Write-CatDeskDurableBytes (Join-Path $evidence 'intent.private.json') ([Text.Encoding]::UTF8.GetBytes(($manifest|ConvertTo-Json -Compress)))
$taskOwned=$false;$taskRemoved=$false;$pin=$null;$child=$null;$success=$false;$failure=$null
try{
 Need ($null -eq (Get-ExactOwnerTask $taskName)) 'LIFETIME_TASK_EXISTS'
 $action=New-ScheduledTaskAction -Execute $fixtureHost -Argument $arguments -WorkingDirectory $evidence
 $principal=New-ScheduledTaskPrincipal -UserId $sid -LogonType Interactive -RunLevel Limited
 $settings=New-ScheduledTaskSettingsSet -ExecutionTimeLimit (New-TimeSpan -Seconds 180) -MultipleInstances IgnoreNew -Hidden -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
 Register-ScheduledTask -TaskPath '\' -TaskName $taskName -Action $action -Principal $principal -Settings $settings|Out-Null
 $task=Get-ExactOwnerTask $taskName
 Need (Task-Matches $task $sid $fixtureHost $arguments $evidence) 'LIFETIME_TASK_DEFINITION_CHANGED';$taskOwned=$true
 Write-CatDeskDurableBytes (Join-Path $evidence 'start-requested.private.json') ([Text.Encoding]::UTF8.GetBytes((@{startedUtc=[DateTimeOffset]::UtcNow.ToString('o');startCalls=1;replayAllowed=$false}|ConvertTo-Json -Compress)))
 Start-ScheduledTask -InputObject $task
 $clock=[Diagnostics.Stopwatch]::StartNew();$identityPath=Join-Path $evidence 'child-identity.private.json'
 while(!(Test-Path -LiteralPath $identityPath) -and $clock.Elapsed.TotalSeconds -lt 15){Start-Sleep -Milliseconds 100}
 Need (Test-Path -LiteralPath $identityPath) 'LIFETIME_CHILD_IDENTITY_MISSING'
 $identity=ConvertFrom-CatDeskLiteralJson ([IO.File]::ReadAllText($identityPath))
 Need ($identity.image -ceq $fixtureHost -and $identity.maximumChildSeconds -eq 60 -and !$identity.breakawayFlagsUsed) 'LIFETIME_CHILD_SCOPE_CHANGED'
 $child=Get-Process -Id $identity.pid
 $pin=[CatDesk.SecureMcp.RetainedOwnerV1]::Pin($child,$child.Id,[DateTimeOffset]::Parse($identity.createdUtc).UtcTicks,$fixtureHost)
 Need (!$pin.VerifyExit()) 'LIFETIME_CHILD_EXITED_BEFORE_ACK'
 Write-CatDeskDurableBytes (Join-Path $evidence 'child-pinned.private.json') ([Text.Encoding]::UTF8.GetBytes('{"pinned":true}'))
 do{
  Start-Sleep -Milliseconds 100;$task=Get-ExactOwnerTask $taskName
  Need (Task-Matches $task $sid $fixtureHost $arguments $evidence) 'LIFETIME_TASK_CHANGED'
 }while([string]$task.State -cne 'Ready' -and $clock.Elapsed.TotalSeconds -lt 25)
 Need ([string]$task.State -ceq 'Ready' -and (Get-ScheduledTaskInfo -InputObject $task).LastTaskResult -eq 0) 'LIFETIME_TASK_COMPLETION_UNPROVEN'
 Unregister-ScheduledTask -InputObject $task -Confirm:$false
 Need ($null -eq (Get-ExactOwnerTask $taskName)) 'LIFETIME_TASK_REMOVAL_UNPROVEN';$taskRemoved=$true
 Start-Sleep -Milliseconds 500;Need (!$pin.VerifyExit()) 'LIFETIME_CHILD_DIED_WITH_TASK'
 $jobPath=Join-Path $evidence 'child-job.private.json'
 while(!(Test-Path -LiteralPath $jobPath) -and $clock.Elapsed.TotalSeconds -lt 28){Start-Sleep -Milliseconds 100}
 Need (Test-Path -LiteralPath $jobPath) 'LIFETIME_CHILD_JOB_OBSERVATION_MISSING'
 $result=@{state='TASK_REMOVED_CHILD_ALIVE_AWAITING_COORDINATOR_EXIT_READBACK';taskCompletionVerified=$true;taskRemoved=$true;childAliveAfterTaskRemoval=$true;coordinatorWillExit=$true;childIdentitySha256=(Get-FileHash -LiteralPath $identityPath).Hash.ToLowerInvariant();hostSha256=$hostHash;credentialReads=0;runtimeStops=0;runtimeConnects=0;productionActions=0;maximumChildSeconds=60;breakawayFlagsUsed=$false;replayAllowed=$false}
 Write-CatDeskDurableBytes (Join-Path $evidence 'coordinator-result.private.json') ([Text.Encoding]::UTF8.GetBytes(($result|ConvertTo-Json -Compress)))
 $success=$true;$result|ConvertTo-Json -Compress
}catch{$failure=$_}
finally{
 if(!$success -and $null -ne $pin){try{[void]$pin.StopOnce()}catch{}}
 if($null -ne $pin){$pin.Dispose()};if($null -ne $child){$child.Dispose()}
 if($taskOwned -and !$taskRemoved){
  $current=Get-ExactOwnerTask $taskName
  if((Task-Matches $current $sid $fixtureHost $arguments $evidence) -and [string]$current.State -ceq 'Ready'){Unregister-ScheduledTask -InputObject $current -Confirm:$false}
 }
}
if($null -ne $failure){throw $failure}
