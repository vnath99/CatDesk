[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$facade = Join-Path $root 'catdesk.ps1'
$checks = 0
function Assert-Owner([bool]$Condition, [string]$Message) {
    if (-not $Condition) { throw "owner admission assertion failed: $Message" }
    $script:checks++
}
$Global:OwnerFixtureActions = [Collections.Generic.List[string]]::new()
function Reset-OwnerFixture {
    $Global:OwnerFixtureActions.Clear()
    $Global:OwnerFixtureOwned = $false
    $Global:OwnerFixtureRunning = $false
    $Global:OwnerFixtureContextReads = 0
    $Global:OwnerFixtureContext = [pscustomobject]@{ Verified=$true; Elevated=$false; InWindowsJob=$false; KillOnJobClose=$false }
}
function Invoke-OwnerFixture([string]$Action, [hashtable]$Overrides=@{}, [string]$Workspace=$root) {
    $seams = @{
        CurrentUser = { 'FIXTURE\owner' }
        AutostartPowerShellHost = { 'C:\fixture\powershell.exe' }
        ScheduledTaskGet = { param($d) $Global:OwnerFixtureDefinition=$d; $null }
        ScheduledTaskRegister = { param($d) $Global:OwnerFixtureActions.Add('task-register'); throw 'fixture scheduler unavailable' }
        ScheduledTaskUnregister = { throw 'fixture must not unregister a task' }
        AutostartRunKeyGet = { param($d) if($Global:OwnerFixtureOwned){$d.RunKeyValue}else{$null} }
        AutostartRunKeyRegister = { param($d) $Global:OwnerFixtureActions.Add('run-register'); $Global:OwnerFixtureOwned=$true }
        AutostartRunKeyUnregister = { param($d) $Global:OwnerFixtureActions.Add('run-remove'); $Global:OwnerFixtureOwned=$false }
        AutostartSupervisorRunning = { param($d) $Global:OwnerFixtureRunning }
        AutostartSupervisorStart = { param($d) $Global:OwnerFixtureActions.Add('start'); $Global:OwnerFixtureRunning=$true }
        AutostartCallerContext = { $Global:OwnerFixtureContextReads++; $Global:OwnerFixtureContext }
    }
    foreach($key in $Overrides.Keys){$seams[$key]=$Overrides[$key]}
    & $facade autostart $Action -Workspace $Workspace -TestSeams $seams | ConvertFrom-Json
}
$temp = Join-Path ([IO.Path]::GetTempPath()) ('catdesk-owner-admission-'+[Guid]::NewGuid().ToString('N'))
[void][IO.Directory]::CreateDirectory((Join-Path $temp 'scripts'))
try {
    # Installation scripts are registration data, never evaluated on readback.
    $poison = 'function Get-SupervisorWorkspaceId { throw ''UNTRUSTED_WORKSPACE_CODE_EXECUTED'' }; throw ''UNTRUSTED_TOP_LEVEL_EXECUTED'''
    [IO.File]::WriteAllText((Join-Path $temp 'catdesk.ps1'), $poison)
    [IO.File]::WriteAllText((Join-Path $temp 'scripts\catdesk-autostart-supervisor.ps1'), $poison)
    Reset-OwnerFixture
    $Global:OwnerFixtureRunning=$true
    $cross = Invoke-OwnerFixture status -Workspace $temp -Overrides @{
        AutostartRunKeyGet = {
            param($d)
            $args='-NoProfile -NonInteractive -WindowStyle Hidden -ExecutionPolicy Bypass -File "{0}" -Workspace "{1}"' -f (Join-Path $temp 'scripts\catdesk-autostart-supervisor.ps1'),$temp
            '"C:\fixture\powershell.exe" '+$args
        }
    }
    Assert-Owner ($cross.state -ceq 'AUTOSTART_ENABLED') 'separate installed registration is recognized without evaluating it'
    Assert-Owner ($Global:OwnerFixtureDefinition.Arguments.Contains((Join-Path $temp 'scripts\catdesk-autostart-supervisor.ps1'))) 'expected command belongs to installation, not source'
    Assert-Owner ($Global:OwnerFixtureActions.Count -eq 0 -and $Global:OwnerFixtureContextReads -eq 0) 'cross-root status is read-only'
    [IO.File]::Delete((Join-Path $temp 'catdesk.ps1'))
    $missing = Invoke-OwnerFixture status -Workspace $temp
    Assert-Owner ($missing.state -ceq 'AUTOSTART_UNAVAILABLE' -and $Global:OwnerFixtureActions.Count -eq 0) 'missing installed facade cannot become owned'

    foreach($case in @(
        @{Context=@{Verified=$true;Elevated=$true;InWindowsJob=$false;KillOnJobClose=$false};Expected='AUTOSTART_STANDARD_USER_REQUIRED'},
        @{Context=@{Verified=$true;Elevated=$false;InWindowsJob=$true;KillOnJobClose=$true};Expected='AUTOSTART_INDEPENDENT_OWNER_REQUIRED'},
        @{Context=@{Verified=$false;Elevated=$false;InWindowsJob=$false;KillOnJobClose=$false};Expected='AUTOSTART_OWNER_CONTEXT_UNVERIFIED'},
        @{Context=@{Verified=$true;Elevated='false';InWindowsJob=$false;KillOnJobClose=$false};Expected='AUTOSTART_OWNER_CONTEXT_UNVERIFIED'},
        @{Context=@{Verified=$true;Elevated=$false;InWindowsJob=$false};Expected='AUTOSTART_OWNER_CONTEXT_UNVERIFIED'}
    )) {
        Reset-OwnerFixture
        $Global:OwnerFixtureContext=[pscustomobject]$case.Context
        $denied=Invoke-OwnerFixture enable
        Assert-Owner ($denied.state -ceq $case.Expected) 'unsafe or unknown direct launcher has actionable refusal'
        Assert-Owner ($Global:OwnerFixtureActions.Count -eq 0 -and -not $Global:OwnerFixtureOwned) 'refusal precedes registration or launch'
    }
    Reset-OwnerFixture
    $enabled=Invoke-OwnerFixture enable
    Assert-Owner ($enabled.state -ceq 'AUTOSTART_ENABLED' -and ($Global:OwnerFixtureActions -join ',') -ceq 'task-register,run-register,start') 'safe caller activates fallback'
    Assert-Owner ($Global:OwnerFixtureContextReads -eq 2) 'context checked before persistence and spawn'
    Reset-OwnerFixture
    $Global:OwnerFixtureContext.InWindowsJob=$true
    $ordinary=Invoke-OwnerFixture enable
    Assert-Owner ($ordinary.state -ceq 'AUTOSTART_ENABLED') 'benign Job is not blanket rejected'
    Reset-OwnerFixture
    $Global:OwnerFixtureOwned=$true
    $Global:OwnerFixtureRunning=$true
    $Global:OwnerFixtureContext.Elevated=$true
    $again=Invoke-OwnerFixture enable
    Assert-Owner ($again.state -ceq 'AUTOSTART_ENABLED' -and $Global:OwnerFixtureContextReads -eq 0 -and $Global:OwnerFixtureActions.Count -eq 0) 'idempotent existing owner is not relaunched or reclassified'
    $status=Invoke-OwnerFixture status
    Assert-Owner ($status.state -ceq 'AUTOSTART_ENABLED' -and $Global:OwnerFixtureContextReads -eq 0) 'status needs no launch permission'
    $disable=Invoke-OwnerFixture disable
    Assert-Owner ($disable.state -ceq 'AUTOSTART_UNREGISTERED_MONITOR_ACTIVE' -and ($Global:OwnerFixtureActions -join ',') -ceq 'run-remove') 'disable changes only persistence'
    Reset-OwnerFixture
    $Global:OwnerFixtureOwned=$true
    $race=Invoke-OwnerFixture enable -Overrides @{
        AutostartSupervisorRunning={param($d) $false}
        AutostartCallerContext={
            $Global:OwnerFixtureContextReads++
            [pscustomobject]@{Verified=$true;Elevated=($Global:OwnerFixtureContextReads -gt 1);InWindowsJob=$false;KillOnJobClose=$false}
        }
    }
    Assert-Owner ($race.state -ceq 'AUTOSTART_STANDARD_USER_REQUIRED' -and $Global:OwnerFixtureContextReads -eq 2 -and $Global:OwnerFixtureActions.Count -eq 0) 'context change before spawn refuses launch'
    Reset-OwnerFixture
    $Global:OwnerFixtureOwned=$true
    $Global:OwnerFixtureRunningReads=0
    $disappeared=Invoke-OwnerFixture enable -Overrides @{
        AutostartSupervisorRunning={param($d) $Global:OwnerFixtureRunningReads++; $Global:OwnerFixtureRunningReads -eq 1}
        AutostartCallerContext={ [pscustomobject]@{Verified=$true;Elevated=$false;InWindowsJob=$true;KillOnJobClose=$true} }
    }
    Assert-Owner ($disappeared.state -ceq 'AUTOSTART_INDEPENDENT_OWNER_REQUIRED' -and $Global:OwnerFixtureActions.Count -eq 0) 'disappearing owner cannot bypass spawn guard'
    Reset-OwnerFixture
    $failedQuery=Invoke-OwnerFixture enable -Overrides @{AutostartCallerContext={throw 'private native context query'}}
    Assert-Owner ($failedQuery.state -ceq 'AUTOSTART_OWNER_CONTEXT_UNVERIFIED' -and $Global:OwnerFixtureActions.Count -eq 0) 'query exception redacted and denied'

    # Actual Windows helper only: no production lifecycle operation invoked.
    $tokens=$null;$errors=$null
    $ast=[Management.Automation.Language.Parser]::ParseFile($facade,[ref]$tokens,[ref]$errors)
    Assert-Owner ($errors.Count -eq 0) 'facade parses'
    foreach($name in @('Invoke-LifecycleSeam','Get-AutostartCallerContext','Assert-AutostartDirectOwnerContext')) {
        $defs=@($ast.FindAll({param($n) $n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -ceq $name},$true))
        Assert-Owner ($defs.Count -eq 1) 'one authoritative context helper'
        Invoke-Expression $defs[0].Extent.Text
    }
    $script:LifecycleSeams=@{}
    $real=Get-AutostartCallerContext
    Assert-Owner ($real.Verified -and $real.Elevated -is [bool] -and $real.InWindowsJob -is [bool] -and $real.KillOnJobClose -is [bool]) 'actual token and Job observed read-only'
    if($real.Elevated -or $real.KillOnJobClose){
        $code='';try{Assert-AutostartDirectOwnerContext}catch{$code=$_.Exception.Message}
        $expected=if($real.Elevated){'AUTOSTART_STANDARD_USER_REQUIRED'}else{'AUTOSTART_INDEPENDENT_OWNER_REQUIRED'}
        Assert-Owner ($code -ceq $expected) 'actual unsafe native context denied without launch'
    }
    [pscustomobject]@{state='AUTOSTART_OWNER_ADMISSION_TESTS_PASSED';checks=$checks;actualCaller=$real;productionActions=0}|ConvertTo-Json -Compress -Depth 4
} finally {
    foreach($relative in @('catdesk.ps1','scripts\catdesk-autostart-supervisor.ps1')){
        $path=Join-Path $temp $relative
        if([IO.File]::Exists($path)){[IO.File]::Delete($path)}
    }
    [IO.Directory]::Delete((Join-Path $temp 'scripts'))
    [IO.Directory]::Delete($temp)
    Get-Variable -Name OwnerFixture* -Scope Global | Remove-Variable -Scope Global -ErrorAction SilentlyContinue
}