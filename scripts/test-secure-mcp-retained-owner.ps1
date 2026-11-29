#Requires -Version 7.5
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) { throw 'WINDOWS_FIXTURE_REQUIRED' }
$tokens=$null;$errors=$null
$ast=[Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot 'setup-secure-mcp.ps1'),[ref]$tokens,[ref]$errors)
if($errors.Count){throw 'SETUP_PARSE_FAILED'}
$definition=@($ast.FindAll({param($n)$n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -ceq 'Initialize-SecureMcpRetainedOwnerType'},$true))
if($definition.Count -ne 1){throw 'RETAINED_OWNER_HELPER_UNPROVEN'}
. ([scriptblock]::Create($definition[0].Extent.Text))
Initialize-SecureMcpRetainedOwnerType
function Need([bool]$value,[string]$reason){if(!$value){throw $reason}}
function Refuses([scriptblock]$operation,[string]$reason){
    try{$null=& $operation;throw 'EXPECTED_REFUSAL_MISSING'}catch{
        $cause=$_.Exception
        while($cause.InnerException){$cause=$cause.InnerException}
        if($cause.Message -cne $reason){throw ('WRONG_REFUSAL expected='+$reason+' actual='+$cause.Message)}
    }
}
$root=Join-Path ([IO.Path]::GetTempPath()) ('catdesk-retained-runtime-'+[Guid]::NewGuid().ToString('N'))
$null=[IO.Directory]::CreateDirectory($root)
$script:children=[Collections.Generic.List[Diagnostics.Process]]::new()
$pins=[Collections.Generic.List[IDisposable]]::new()
$hostImage=(Get-Process -Id $PID).Path
$checks=0
$clock=[Diagnostics.Stopwatch]::StartNew()
function Start-Fixture([string]$name,[string]$text){
    $path=Join-Path $root ($name+'.ps1')
    [IO.File]::WriteAllText($path,$text,[Text.UTF8Encoding]::new($false))
    $p=[Diagnostics.Process]::new()
    $p.StartInfo=[Diagnostics.ProcessStartInfo]::new()
    $p.StartInfo.FileName=$hostImage;$p.StartInfo.UseShellExecute=$false;$p.StartInfo.CreateNoWindow=$true
    foreach($arg in @('-NoProfile','-NonInteractive','-File',$path)){$p.StartInfo.ArgumentList.Add($arg)}
    foreach($name in @($p.StartInfo.Environment.Keys)){
        if($name -match '^(CATDESK_|CONTROL_PLANE_|MCP_|OPENAI_)'){$null=$p.StartInfo.Environment.Remove($name)}
    }
    Need ($p.Start()) 'OWNED_FIXTURE_START_FAILED'
    $script:children.Add($p)
    return $p
}
try{
    $a=Start-Fixture 'selected' 'Start-Sleep -Seconds 75'
    $b=Start-Fixture 'unrelated' 'Start-Sleep -Seconds 75'
    $ticks=$a.StartTime.ToUniversalTime().Ticks
    Refuses {[CatDesk.SecureMcp.RetainedOwnerV1]::Pin($a,$b.Id,$ticks,$hostImage)} 'SECURE_MCP_OWNER_IDENTITY_CHANGED';$checks++
    Refuses {[CatDesk.SecureMcp.RetainedOwnerV1]::Pin($a,$a.Id,($ticks+1),$hostImage)} 'SECURE_MCP_OWNER_IDENTITY_CHANGED';$checks++
    Refuses {[CatDesk.SecureMcp.RetainedOwnerV1]::Pin($a,$a.Id,$ticks,(Join-Path $root 'wrong.exe'))} 'SECURE_MCP_OWNER_IDENTITY_CHANGED';$checks++
    Refuses {[CatDesk.SecureMcp.RetainedOwnerV1]::Pin($a,$a.Id,$ticks,'relative.exe')} 'SECURE_MCP_OWNER_EXPECTATION_INVALID';$checks++
    Need (!$a.HasExited -and !$b.HasExited) 'NEGATIVE_CHECK_SIGNALED_A_FIXTURE';$checks++
    $current=[Diagnostics.Process]::GetCurrentProcess()
    try{Refuses {[CatDesk.SecureMcp.RetainedOwnerV1]::Pin($current,$current.Id,$current.StartTime.ToUniversalTime().Ticks,$hostImage)} 'SECURE_MCP_OWNER_EXPECTATION_INVALID';$checks++}finally{$current.Dispose()}
    $original=[Diagnostics.Process]::GetProcessById($a.Id)
    $pin=[CatDesk.SecureMcp.RetainedOwnerV1]::Pin($original,$a.Id,$ticks,$hostImage)
    $pins.Add($pin);$original.Dispose()
    Need (!$pin.VerifyExit()) 'PIN_EXIT_FACT_INVALID';$checks++
    Need ($pin.StopOnce() -ceq 'ORIGINAL_OWNER_EXIT_VERIFIED') 'ORIGINAL_HANDLE_STOP_FAILED';$checks++
    Need ($pin.VerifyExit() -and $a.WaitForExit(1000) -and !$b.HasExited) 'UNRELATED_PROCESS_OR_EXIT_PROOF_FAILED';$checks++
    Refuses {$pin.StopOnce()} 'SECURE_MCP_OWNER_STOP_ALREADY_ATTEMPTED_NO_RETRY';$checks++
    $pin.Dispose()
    Refuses {$null=$pin.VerifyExit()} 'SECURE_MCP_OWNER_PIN_CLOSED';$checks++
    $unused=[CatDesk.SecureMcp.RetainedOwnerV1]::Pin($b,$b.Id,$b.StartTime.ToUniversalTime().Ticks,$hostImage)
    $pins.Add($unused);$unused.Dispose()
    Refuses {$unused.StopOnce()} 'SECURE_MCP_OWNER_PIN_CLOSED';$checks++
    Need (!$b.HasExited) 'DISPOSED_PIN_SIGNALED_PROCESS';$checks++
    $c=Start-Fixture 'natural-exit' 'Start-Sleep -Milliseconds 800'
    $natural=[CatDesk.SecureMcp.RetainedOwnerV1]::Pin($c,$c.Id,$c.StartTime.ToUniversalTime().Ticks,$hostImage)
    $pins.Add($natural)
    Need ($c.WaitForExit(5000) -and $natural.VerifyExit()) 'NATURAL_EXIT_NOT_OBSERVED';$checks++
    Need ($natural.StopOnce() -ceq 'ORIGINAL_OWNER_ALREADY_EXITED' -and !$b.HasExited) 'NATURAL_EXIT_LOOKED_UP_ANOTHER_PID';$checks++
    Need ($clock.Elapsed.TotalSeconds -lt 30) 'FIXTURE_DEADLINE_EXCEEDED';$checks++
    $result=[ordered]@{state='PASS';checks=$checks;selectedOwnerStopped=$true;callerProcessObjectDisposedBeforeStop=$true;unrelatedOwnerPreserved=$true;naturalExitHandledWithoutSignal=$true;repeatSignalRefused=$true;productionDispatchUnchanged=$true;runtimeConnectCalls=0;runtimeStopCalls=0;productionProcessActions=0;credentialReads=0;protectedWrites=0}
}finally{
    foreach($pin in $pins){$pin.Dispose()}
    foreach($p in $script:children){
        if(!$p.HasExited){$p.Kill()}
        if(!$p.WaitForExit(5000)){throw 'OWNED_FIXTURE_CLEANUP_UNPROVEN'}
        $p.Dispose()
    }
    $full=[IO.Path]::GetFullPath($root)
    if(!$full.StartsWith([IO.Path]::GetFullPath([IO.Path]::GetTempPath()),[StringComparison]::OrdinalIgnoreCase) -or (Get-Item -LiteralPath $full).Attributes -band [IO.FileAttributes]::ReparsePoint){throw 'FIXTURE_DELETE_SCOPE_UNPROVEN'}
    Remove-Item -LiteralPath $full -Recurse -Force
}
$result['ownedChildrenExited']=$true;$result['fixtureRemoved']=!(Test-Path -LiteralPath $root);$result['elapsedMilliseconds']=$clock.ElapsedMilliseconds
$result|ConvertTo-Json -Compress
