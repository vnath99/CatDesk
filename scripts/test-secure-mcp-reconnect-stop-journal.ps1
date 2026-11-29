#Requires -Version 7.5
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) { throw 'WINDOWS_FIXTURE_REQUIRED' }
$tokens=$null;$errors=$null
$ast=[Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot 'setup-secure-mcp.ps1'),[ref]$tokens,[ref]$errors)
if($errors.Count){throw 'SETUP_PARSE_FAILED'}
foreach($name in @('Initialize-SecureMcpRetainedOwnerType','Invoke-SecureMcpRetainedOwnerStop')){
    $nodes=@($ast.FindAll({param($n)$n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -ceq $name}.GetNewClosure(),$true))
    if($nodes.Count -ne 1){throw 'INTERNAL_HELPER_UNPROVEN'}
    . ([scriptblock]::Create($nodes[0].Extent.Text))
}
. (Join-Path $PSScriptRoot 'catdesk-release-recovery.ps1')
function Need([bool]$ok,[string]$why){if(!$ok){throw $why}}
function Refuses([scriptblock]$call,[string]$why){
    try{$null=& $call;throw 'EXPECTED_REFUSAL_MISSING'}catch{
        $outer=$_.Exception
        $messages=[Collections.Generic.List[string]]::new()
        while($null -ne $outer){$messages.Add($outer.Message);$outer=$outer.InnerException}
        if(-not @($messages | Where-Object {$_ -ceq $why}).Count){throw ('WRONG_REFUSAL '+($messages -join '|'))}
    }
}
$fixture=Join-Path ([IO.Path]::GetTempPath()) ('catdesk-reconnect-journal-'+[Guid]::NewGuid().ToString('N'))
[void][IO.Directory]::CreateDirectory($fixture)
$children=[Collections.Generic.List[Diagnostics.Process]]::new()
$leases=[Collections.Generic.List[IO.FileStream]]::new()
$checks=0
$clock=[Diagnostics.Stopwatch]::StartNew()
$hostImage=(Get-Process -Id $PID).Path
function Start-OwnedChild{
    $p=[Diagnostics.Process]::new()
    $p.StartInfo=[Diagnostics.ProcessStartInfo]::new()
    $p.StartInfo.FileName=$hostImage;$p.StartInfo.UseShellExecute=$false;$p.StartInfo.CreateNoWindow=$true
    foreach($arg in @('-NoProfile','-NonInteractive','-Command','Start-Sleep -Seconds 60')){$p.StartInfo.ArgumentList.Add($arg)}
    foreach($key in @($p.StartInfo.Environment.Keys)){
        if($key -match '^(CATDESK_|CONTROL_PLANE_|MCP_|OPENAI_)'){$null=$p.StartInfo.Environment.Remove($key)}
    }
    Need ($p.Start()) 'FIXTURE_CHILD_START_FAILED'
    $children.Add($p)
    return $p
}
function New-FixtureRoot([string]$name){
    $path=Join-Path $fixture $name;[void][IO.Directory]::CreateDirectory($path)
    return $path
}
function Stop-Selected([string]$root,[IO.FileStream]$lease,[Diagnostics.Process]$owner,[string]$digest){
    Invoke-SecureMcpRetainedOwnerStop -Root $root -LifecycleLease $lease -Original $owner -ExpectedPid $owner.Id -ExpectedCreatedUtcTicks $owner.StartTime.ToUniversalTime().Ticks -ExpectedImage $hostImage -IdentityDigest $digest
}
try{
    $a=Start-OwnedChild;$b=Start-OwnedChild
    $digest='a'*64
    $root=New-FixtureRoot 'accepted'
    $lease=Enter-CatDeskStoppedLifecycleLease $root;$leases.Add($lease)
    Refuses {Stop-Selected $root $null $a $digest} 'SECURE_MCP_RECONNECT_LIFECYCLE_LEASE_REQUIRED';$checks++
    Refuses {Stop-Selected $root $lease $a 'invalid'} 'SECURE_MCP_RECONNECT_IDENTITY_REQUIRED';$checks++
    try{
        $extra=Enter-CatDeskStoppedLifecycleLease $root
        $extra.Dispose()
        throw 'LEASE_NOT_EXCLUSIVE'
    }catch{
        Need ($_.Exception.GetBaseException().HResult -eq [int]0x80070020) 'LIFECYCLE_SHARE_VIOLATION_UNPROVEN'
    }
    $checks++
    Need (!$a.HasExited -and !$b.HasExited) 'NEGATIVE_CASE_SIGNALED_OWNER';$checks++
    Refuses {Invoke-SecureMcpRetainedOwnerStop -Root $root -LifecycleLease $lease -Original $a -ExpectedPid $a.Id -ExpectedCreatedUtcTicks ($a.StartTime.ToUniversalTime().Ticks+1) -ExpectedImage $hostImage -IdentityDigest $digest} 'SECURE_MCP_OWNER_IDENTITY_CHANGED';$checks++
    Need (!(Test-Path -LiteralPath (Join-Path $root '.catdesk\recovery-evidence'))) 'INVALID_IDENTITY_WROTE_INTENT';$checks++
    $r=Stop-Selected $root $lease $a $digest
    Need ($r.phase -ceq 'ORIGINAL_OWNER_EXIT_VERIFIED' -and $r.originalOwnerExitVerified -and !$r.connectInvoked -and $a.WaitForExit(1000) -and !$b.HasExited) 'EXACT_JOURNALED_STOP_UNPROVEN';$checks++
    $attempt=Join-Path $root ('.catdesk\recovery-evidence\secure-mcp-reconnect-'+$digest+'.json')
    $exitRecord=Join-Path $root ('.catdesk\recovery-evidence\secure-mcp-reconnect-'+$digest+'.owner-exit.json')
    $before=(Get-FileHash -LiteralPath $attempt).Hash
    $intent=Get-Content -LiteralPath $attempt -Raw|ConvertFrom-Json
    Need ($intent.phase -ceq 'ORIGINAL_OWNER_STOP_ARMED' -and $intent.originalOwner.pid -eq $a.Id -and (Test-Path -LiteralPath $exitRecord)) 'IMMUTABLE_RECORDS_MISSING';$checks++
    Refuses {Stop-Selected $root $lease $b $digest} 'SECURE_MCP_RECONNECT_ATTEMPT_EXISTS_NO_RETRY';$checks++
    Need (!$b.HasExited -and (Get-FileHash -LiteralPath $attempt).Hash -ceq $before) 'REPLAY_CHANGED_OWNER_OR_INTENT';$checks++
    $partial=New-FixtureRoot 'interrupted'
    $partialLease=Enter-CatDeskStoppedLifecycleLease $partial;$leases.Add($partialLease)
    $partialPath=Join-Path $partial ('.catdesk\recovery-evidence\secure-mcp-reconnect-'+$digest+'.json')
    Write-CatDeskDurableBytes $partialPath ([Text.Encoding]::UTF8.GetBytes('{"phase":'))
    Refuses {Stop-Selected $partial $partialLease $b $digest} 'SECURE_MCP_RECONNECT_ATTEMPT_EXISTS_NO_RETRY';$checks++
    Need (!$b.HasExited -and [IO.File]::ReadAllText($partialPath) -ceq '{"phase":') 'INTERRUPTED_INTENT_NOT_PRESERVED';$checks++
    $foreign=New-FixtureRoot 'foreign-lease'
    Refuses {Stop-Selected $foreign $lease $b $digest} 'SECURE_MCP_RECONNECT_LIFECYCLE_LEASE_REQUIRED';$checks++
    $done=New-FixtureRoot 'result-exists'
    $doneLease=Enter-CatDeskStoppedLifecycleLease $done;$leases.Add($doneLease)
    Write-CatDeskDurableBytes (Join-Path $done ('.catdesk\recovery-evidence\secure-mcp-reconnect-'+$digest+'.result.json')) ([Text.Encoding]::UTF8.GetBytes('{}'))
    Refuses {Stop-Selected $done $doneLease $b $digest} 'SECURE_MCP_RECONNECT_ATTEMPT_EXISTS_NO_RETRY';$checks++
    Need (!$b.HasExited) 'INDEPENDENT_OWNER_NOT_PRESERVED';$checks++
    $failedIntent=New-FixtureRoot 'intent-write-interrupted'
    $failedIntentLease=Enter-CatDeskStoppedLifecycleLease $failedIntent;$leases.Add($failedIntentLease)
    $script:normalWriter=(Get-Command Write-CatDeskDurableBytes -CommandType Function).ScriptBlock
    function Write-CatDeskDurableBytes([string]$Path,[byte[]]$Bytes){
        & $script:normalWriter $Path ([Text.Encoding]::UTF8.GetBytes('{"phase":'))
        throw 'SYNTHETIC_INTENT_IO_FAILURE'
    }
    try{
        Refuses {Stop-Selected $failedIntent $failedIntentLease $b $digest} 'SECURE_MCP_RECONNECT_STOP_INTENT_UNPROVEN_NO_RETRY';$checks++
        Need (!$b.HasExited) 'INTENT_WRITE_FAILURE_SIGNALED_OWNER';$checks++
    }finally{Set-Item -LiteralPath Function:Write-CatDeskDurableBytes -Value $script:normalWriter}
    Refuses {Stop-Selected $failedIntent $failedIntentLease $b $digest} 'SECURE_MCP_RECONNECT_ATTEMPT_EXISTS_NO_RETRY';$checks++
    $c=Start-OwnedChild
    $failedExit=New-FixtureRoot 'exit-record-write-interrupted'
    $failedExitLease=Enter-CatDeskStoppedLifecycleLease $failedExit;$leases.Add($failedExitLease)
    function Write-CatDeskDurableBytes([string]$Path,[byte[]]$Bytes){
        if($Path.EndsWith('.owner-exit.json',[StringComparison]::Ordinal)){throw 'SYNTHETIC_EXIT_RECORD_IO_FAILURE'}
        & $script:normalWriter $Path $Bytes
    }
    try{
        Refuses {Stop-Selected $failedExit $failedExitLease $c $digest} 'SECURE_MCP_RECONNECT_STOP_RECORD_UNPROVEN_NO_RETRY';$checks++
        Need ($c.WaitForExit(1000) -and !$b.HasExited) 'EXIT_RECORD_FAILURE_OWNER_SETTLEMENT_WRONG';$checks++
    }finally{Set-Item -LiteralPath Function:Write-CatDeskDurableBytes -Value $script:normalWriter}
    $failedExitAttempt=Join-Path $failedExit ('.catdesk\recovery-evidence\secure-mcp-reconnect-'+$digest+'.json')
    Need ((Test-Path -LiteralPath $failedExitAttempt) -and !(Test-Path -LiteralPath ($failedExitAttempt -replace '\.json$','.owner-exit.json'))) 'STOP_INTENT_LOST_AFTER_RECORD_FAILURE';$checks++
    Refuses {Stop-Selected $failedExit $failedExitLease $b $digest} 'SECURE_MCP_RECONNECT_ATTEMPT_EXISTS_NO_RETRY';$checks++
    Need (!$b.HasExited) 'UNCERTAIN_STOP_REPLAYED_ON_DIFFERENT_OWNER';$checks++
    $d=Start-OwnedChild
    $script:retainedLeaseRoot=New-FixtureRoot 'caller-disposes-lease'
    $script:callerLease=Enter-CatDeskStoppedLifecycleLease $script:retainedLeaseRoot;$leases.Add($script:callerLease)
    $script:closedLeaseObserved=$false
    function Write-CatDeskDurableBytes([string]$Path,[byte[]]$Bytes){
        if(!$script:closedLeaseObserved){
            $script:callerLease.Dispose()
            try{
                $competing=Enter-CatDeskStoppedLifecycleLease $script:retainedLeaseRoot
                $competing.Dispose()
                throw 'CALLER_DISPOSAL_RELEASED_EXCLUSIVE_LEASE_EARLY'
            }catch{
                Need ($_.Exception.GetBaseException().HResult -eq [int]0x80070020) 'RETAINED_LEASE_EXCLUSIVITY_UNPROVEN'
            }
            $script:closedLeaseObserved=$true
        }
        & $script:normalWriter $Path $Bytes
    }
    try{$disposedCaller=Stop-Selected $script:retainedLeaseRoot $script:callerLease $d $digest}finally{Set-Item -LiteralPath Function:Write-CatDeskDurableBytes -Value $script:normalWriter}
    Need ($script:closedLeaseObserved -and $disposedCaller.originalOwnerExitVerified -and $d.WaitForExit(1000) -and !$b.HasExited) 'CALLER_LEASE_DISPOSAL_SETTLEMENT_WRONG';$checks++
    $reopened=Enter-CatDeskStoppedLifecycleLease $script:retainedLeaseRoot
    Need ($reopened.CanRead -and $reopened.CanWrite) 'RETAINED_LEASE_NOT_RELEASED_AFTER_SETTLEMENT';$checks++
    $reopened.Dispose()
    Refuses {Stop-Selected $script:retainedLeaseRoot $script:callerLease $b $digest} 'SECURE_MCP_RECONNECT_LIFECYCLE_LEASE_REQUIRED';$checks++
    $result=[ordered]@{state='PASS';checks=$checks;actualWindowsChildren=4;originalOwnerStopped=$true;unrelatedOwnerPreserved=$true;exclusiveExistingLifecycleLease=$true;callerLeaseDisposalPreservesKernelLock=$true;intentDurableBeforeSignal=$true;partialIntentRefusedWithoutSignal=$true;intentWriteFailureSignalsNothing=$true;exitRecordFailureRetainsIntent=$true;replayRefused=$true;runtimeConnectCalls=0;productionProcessActions=0;protectedWrites=0}
}finally{
    foreach($lease in $leases){$lease.Dispose()}
    foreach($child in $children){if(!$child.HasExited){$child.Kill()};Need ($child.WaitForExit(5000)) 'FIXTURE_CHILD_EXIT_UNPROVEN';$child.Dispose()}
    $full=[IO.Path]::GetFullPath($fixture)
    if(!$full.StartsWith([IO.Path]::GetFullPath([IO.Path]::GetTempPath()),[StringComparison]::OrdinalIgnoreCase) -or (Get-Item -LiteralPath $full).Attributes -band [IO.FileAttributes]::ReparsePoint){throw 'FIXTURE_DELETE_SCOPE_UNPROVEN'}
    Remove-Item -LiteralPath $full -Recurse -Force
}
$result['ownedChildrenExited']=$true;$result['fixtureRemoved']=!(Test-Path -LiteralPath $fixture);$result['elapsedMilliseconds']=$clock.ElapsedMilliseconds
$result|ConvertTo-Json -Compress
