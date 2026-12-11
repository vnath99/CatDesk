[CmdletBinding()]
param()
$ErrorActionPreference='Stop';Set-StrictMode -Version Latest
$root=[IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$facade=Join-Path $PSScriptRoot 'catdesk-dev-lane.ps1'
$manifest=Microsoft.PowerShell.Management\Get-Item -LiteralPath (Join-Path $root 'Cargo.toml')
$binary=Join-Path $root 'target\debug\catdesk.exe'
$cases=[Collections.Generic.List[string]]::new()
function Check([bool]$Ok,[string]$Name){if(!$Ok){throw $Name};$cases.Add($Name)}
$tokens=$null;$errors=$null
$ast=[Management.Automation.Language.Parser]::ParseFile($facade,[ref]$tokens,[ref]$errors)
Check (!$errors.Count) 'facade_parses'
$admission=@($ast.FindAll({param($n)$n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -ceq 'Invoke-DevLaneStoragePreflight'},$true))
Check ($admission.Count -eq 1) 'one_existing_facade_admission_function'
. ([scriptblock]::Create($admission[0].Extent.Text))
. (Join-Path $PSScriptRoot 'catdesk-dev-lane-local-target.ps1')
function Reset-Fixture([string]$Mode='allow'){
    $script:admissionFixture=@{Mode=$Mode;Preflights=0;Cargo=[Collections.Generic.List[string]]::new();DocChecks=0;
        Argv=@();Environment=@();Config=$false;MissingGuard=$false;CargoFailure=$false;
        Facts=0;Begin=0;Start=0;Finish=0;Close=0;Disposed=0;Events=[Collections.Generic.List[string]]::new()}
}
function git {
    $global:LASTEXITCODE=0
    switch($args -join ' '){
        'rev-parse --show-toplevel' {return $root}
        'rev-parse --verify HEAD' {return ('a'*40)}
        'status --porcelain' {return}
        default {throw 'UNEXPECTED_GIT_CALL'}
    }
}
function cargo {
    $admissionFixture.Cargo.Add(($args -join ' '));$admissionFixture.Events.Add('cargo')
    $global:LASTEXITCODE=if($admissionFixture.CargoFailure){77}else{0}
}
function python {
    if($args -notcontains 'preflight'){$admissionFixture.DocChecks++;$global:LASTEXITCODE=0;return}
    $admissionFixture.Preflights++;$admissionFixture.Events.Add('admission');$argv=@($args);$admissionFixture.Argv=$argv
    if($admissionFixture.Mode -ceq 'python_failure'){throw 'PRIVATE_PYTHON_ERROR'}
    $get={param($name) $i=[Array]::IndexOf($argv,$name);if($i -lt 0){throw 'MISSING_TEST_ARGUMENT'};return $argv[$i+1]}
    $writeRoots=@(for($i=0;$i -lt $argv.Count;$i++){if($argv[$i] -ceq '--write-root'){$argv[$i+1]}})
    $r=[ordered]@{observed_at='2026-11-30T00:00:00+00:00';owner=(& $get '--owner');task_id=(& $get '--task-id');
        peak_additional_bytes=[long]([double]::Parse((& $get '--peak-gib'),[Globalization.CultureInfo]::InvariantCulture)*1GB);
        expected_retained_bytes=[long]([double]::Parse((& $get '--retained-gib'),[Globalization.CultureInfo]::InvariantCulture)*1GB);
        rollback_bytes=[long]([double]::Parse((& $get '--rollback-gib'),[Globalization.CultureInfo]::InvariantCulture)*1GB);
        write_roots=$writeRoots;free_bytes=[long](200GB);reserve_bytes=[long]0;authorization_reference=$null;
        heavy=$true;admitted=$true;reasons=@()}
    $global:LASTEXITCODE=0
    switch -CaseSensitive($admissionFixture.Mode){
        'deny' {$r.admitted=$false;$r.free_bytes=1GB;$r.reasons=@('HEAVY_REQUIRES_EXPLICIT_BUDGET_AUTHORIZATION','PROJECTED_RESERVE_BREACH');$global:LASTEXITCODE=2}
        'bad_json' {return '{PRIVATE_BROKEN_RESPONSE'}
        'extra_output' {Write-Output 'PRIVATE_EXTRA_OUTPUT'}
        'huge_output' {return ('x'*32769)}
        'exit_failure' {$global:LASTEXITCODE=3}
        'wrong_owner' {$r.owner='another-project'}
        'wrong_task' {$r.task_id='another-task'}
        'wrong_roots' {$r.write_roots=@('C:\unrelated','C:\unrelated')}
        'lightweight' {$r.heavy=$false}
        'wrong_budget' {$r.peak_additional_bytes++}
        'wrong_reserve' {$r.reserve_bytes=[long](50GB)}
        'approval_override' {$r.authorization_reference='UNREQUESTED'}
        'false_success' {$r.admitted=$false;$r.reasons=@('PROJECTED_RESERVE_BREACH')}
        'false_denial' {$global:LASTEXITCODE=2}
        'private_reason' {$r.admitted=$false;$r.reasons=@('PRIVATE path C:\secret');$global:LASTEXITCODE=2}
        'boolean_free' {$r.free_bytes=$true}
        'invalid_time' {$r.observed_at='PRIVATE_NOT_A_TIMESTAMP'}
    }
    $r|ConvertTo-Json -Compress
}
function Get-Item {
    [CmdletBinding()]param([Parameter(Position=0)][string]$LiteralPath,[switch]$Force)
    if($LiteralPath -ceq $binary){return $manifest}
    if([IO.Path]::GetFileName($LiteralPath) -cin @('storage_guard.py','STORAGE_POLICY.md')){
        if($admissionFixture.MissingGuard){throw 'PRIVATE_MISSING_GUARD_PATH'};return $manifest
    }
    Microsoft.PowerShell.Management\Get-Item @PSBoundParameters
}
function Test-Path {
    [CmdletBinding()]param([Parameter(Position=0)][string]$LiteralPath,[string]$PathType)
    if($LiteralPath -ceq $binary){return $false}
    if($LiteralPath -match '\\.cargo\\config(?:\.toml)?$'){return $admissionFixture.Config}
    Microsoft.PowerShell.Management\Test-Path @PSBoundParameters
}
function Get-ChildItem {
    [CmdletBinding()]param([Parameter(Position=0)][string]$Path)
    if($Path -ceq 'Env:'){return $admissionFixture.Environment}
    throw 'UNEXPECTED_DIRECTORY_ENUMERATION'
}
function Get-FileHash {
    [CmdletBinding()]param([string]$LiteralPath,[string]$Algorithm)
    if($LiteralPath -ceq $binary){return [pscustomobject]@{Hash=('b'*64)}}
    throw 'UNEXPECTED_FILE_HASH'
}
function Get-CimInstance {
    return [pscustomobject]@{FreeSpace=[long](128GB);Capacity=[long](256GB);DeviceID='\\?\Volume{00000000-0000-0000-0000-000000000001}\'}
}
function Assert-RegularFile([string]$Path){return Get-Item -LiteralPath $Path -Force}
$budget=@{taskId='storage-unit-test';peakGiB=2.5;retainedGiB=1;rollbackGiB=0}
function Run-Public([string]$Operation,[hashtable]$Budget=$budget){
    $writer=[IO.StringWriter]::new();$prior=[Console]::Error;$cwd=(Get-Location).Path
    $output=@();$failure=$null
    try{[Console]::SetError($writer);try{$output=@(& $facade -Command $Operation -StorageBudget $Budget -StorageWarningFreeBytes 0)}catch{$failure=$_.Exception.Message}}
    finally{[Console]::SetError($prior)}
    $stderr=$writer.ToString();$writer.Dispose()
    Check ((Get-Location).Path -ceq $cwd) ('cwd_restored_'+$cases.Count)
    return [pscustomobject]@{Output=$output;Failure=$failure;Stderr=$stderr}
}
foreach($operation in @('build','verify')){
    Reset-Fixture
    $r=Run-Public $operation
    $expected=if($operation -ceq 'build'){@('build --locked --offline --bin catdesk')}else{@('fmt --all -- --check','clippy --locked --offline --workspace --all-targets --all-features -- -D warnings','test --locked --offline --bin catdesk')}
    Check (!$r.Failure -and ($admissionFixture.Cargo -join '|') -ceq ($expected -join '|')) ($operation+'_original_cargo_recipe')
    Check ($admissionFixture.Preflights -eq 1 -and $admissionFixture.Events[0] -ceq 'admission') ($operation+'_mandatory_even_when_advisory_disabled')
    Check ($admissionFixture.DocChecks -eq $(if($operation -ceq 'verify'){1}else{0})) ($operation+'_existing_doc_check')
    $keys=@('schemaVersion','mode','operation','sourceCommit','workingTreeClean','debugImageSha256','productionInstallationChanged','daemonOrBrowserStarted','isolatedRuntimeReady')|Sort-Object
    Check ($r.Output.Count -eq 1 -and !(Compare-Object $keys @(($r.Output[0]|ConvertFrom-Json).PSObject.Properties.Name|Sort-Object))) ($operation+'_nine_field_receipt_preserved')
    Check ($r.Stderr -notmatch 'C:\\|PRIVATE|write_roots' -and ($r.Stderr.Trim()|ConvertFrom-Json).admitted) ($operation+'_bounded_private_path_free_admission_receipt')
    Check ($admissionFixture.Argv -notcontains '--lightweight' -and $admissionFixture.Argv -notcontains '--authorized-budget-reference' -and $admissionFixture.Argv -notcontains '--reserve-gib') ($operation+'_no_heavy_policy_override')
    Reset-Fixture deny;$r=Run-Public $operation
    Check ($r.Failure -ceq 'DEVELOPMENT_STORAGE_ADMISSION_REFUSED' -and !$admissionFixture.Cargo.Count -and !$admissionFixture.DocChecks) ($operation+'_refusal_before_all_verification_allocations')
}
foreach($mode in @('bad_json','extra_output','huge_output','exit_failure','python_failure','wrong_owner','wrong_task','wrong_roots','lightweight','wrong_budget','wrong_reserve','approval_override','false_success','false_denial','private_reason','boolean_free','invalid_time')){
    Reset-Fixture $mode;$r=Run-Public build
    Check ($r.Failure -ceq 'DEVELOPMENT_STORAGE_ADMISSION_UNAVAILABLE' -and !$admissionFixture.Cargo.Count -and $r.Stderr -notmatch 'PRIVATE') ('untrusted_receipt_'+$mode)
}
foreach($bad in @($null,@{},@{taskId='x';peakGiB=0;retainedGiB=0;rollbackGiB=0},@{taskId='x';peakGiB=-1;retainedGiB=0;rollbackGiB=0},@{taskId='x';peakGiB=[double]::NaN;retainedGiB=0;rollbackGiB=0},@{taskId='x';peakGiB=[double]::PositiveInfinity;retainedGiB=0;rollbackGiB=0},@{taskId='x';peakGiB=1;retainedGiB=2;rollbackGiB=0},@{taskId='x';peakGiB='1';retainedGiB=0;rollbackGiB=0},@{taskId='space task';peakGiB=1;retainedGiB=0;rollbackGiB=0})){
    Reset-Fixture;$r=Run-Public build $bad
    Check ($r.Failure -cin @('DEVELOPMENT_STORAGE_BUDGET_REQUIRED','DEVELOPMENT_STORAGE_BUDGET_INVALID') -and !$admissionFixture.Preflights -and !$admissionFixture.Cargo.Count) ('budget_refused_before_child_'+$cases.Count)
}
Reset-Fixture;$admissionFixture.MissingGuard=$true;$r=Run-Public build
Check ($r.Failure -ceq 'DEVELOPMENT_STORAGE_GUARD_UNAVAILABLE' -and !$admissionFixture.Cargo.Count) 'missing_shared_tool_is_not_a_bypass'
Reset-Fixture;$admissionFixture.Config=$true;$r=Run-Public build
Check ($r.Failure -ceq 'DEVELOPMENT_STORAGE_TARGET_UNQUALIFIED' -and !$admissionFixture.Preflights -and !$admissionFixture.Cargo.Count) 'cargo_config_not_assumed_to_use_default_target'
Reset-Fixture;$admissionFixture.Environment=@([pscustomobject]@{Name='CARGO_TARGET_DIR';Value='C:\redirect'});$r=Run-Public verify
Check ($r.Failure -ceq 'LOCAL_TARGET_INHERITED_POLICY_REFUSED' -and !$admissionFixture.Preflights -and !$admissionFixture.Cargo.Count) 'reuse_existing_inherited_redirect_refusal'
foreach($op in @('status','storage-status')){
    Reset-Fixture;$r=Run-Public $op $null
    Check (!$r.Failure -and !$admissionFixture.Preflights -and !$admissionFixture.Cargo.Count -and $r.Output.Count -eq 1) ($op+'_remains_available_without_budget_or_shared_tool')
}
Reset-Fixture;$admissionFixture.CargoFailure=$true;$r=Run-Public verify
Check ($r.Failure -ceq 'DEVELOPMENT_COMMAND_FAILED' -and $admissionFixture.Cargo.Count -eq 1) 'original_cargo_failure_after_admission'
Reset-Fixture;$denied=$false
try{Invoke-DevLaneStoragePreflight $budget $root 'D:\unqualified'}catch{$denied=$_.Exception.Message -ceq 'DEVELOPMENT_STORAGE_VOLUME_UNQUALIFIED'}
Check ($denied -and !$admissionFixture.Preflights) 'guard_current_c_volume_scope_not_misrepresented'
Reset-Fixture;$writer=[IO.StringWriter]::new();$old=[Console]::Error;$denied=$false;$writer.Dispose()
try{[Console]::SetError($writer);try{Invoke-DevLaneStoragePreflight $budget $root (Join-Path $root 'target')}catch{$denied=$_.Exception.Message -ceq 'DEVELOPMENT_STORAGE_ADMISSION_UNAVAILABLE'}}
finally{[Console]::SetError($old)}
Check ($denied -and !$admissionFixture.Cargo.Count) 'unrecordable_admission_refuses_before_compiler'
$priorCulture=[Threading.Thread]::CurrentThread.CurrentCulture
try{[Threading.Thread]::CurrentThread.CurrentCulture=[Globalization.CultureInfo]::GetCultureInfo('de-DE');Reset-Fixture;$r=Run-Public build;Check (!$r.Failure -and $admissionFixture.Argv -contains '2.5' -and $admissionFixture.Argv -notcontains '2,5') 'invariant_budget_argument_format'}
finally{[Threading.Thread]::CurrentThread.CurrentCulture=$priorCulture}

# Exercise the real local engine and real production Admission callback with
# only Facts/Begin/Start/Run/Finish/Close side effects replaced. No native entry.
function New-LocalMock {
    $backend=New-DevLaneLocalBackend
    $backend.Facts={param($source,$base)
        $admissionFixture.Facts++;$scope=[pscustomobject]@{}
        $scope|Add-Member ScriptMethod Dispose {$admissionFixture.Disposed++}
        return [pscustomobject]@{owner='S-1-5-18';workspaceIdentity=('1'*48);local='C:\synthetic-cache';cargoPath='NOT_EXECUTED';rustcPath='C:\synthetic-toolchain\rustc.exe';sourceCommit=('a'*40);scope=$scope}}
    $backend.Begin={param($facts,$key)
        $admissionFixture.Begin++;$admissionFixture.Events.Add('begin')
        return [pscustomobject]@{target=(Join-Path $facts.local ('CatDeskDev\ordinary-targets-v2\'+$key+'\target'));targetIdentity=('2'*48);
            state=[pscustomobject]@{schemaVersion=2;workspaceKey=$key;targetIdentity=('2'*48);active=$false;orphan=$false;recordCount=0;phase='READY'}}}
    $backend.Start={param($session,$id,$facts,$command) $admissionFixture.Start++}
    $backend.Run={param($program,$arguments,$run) $admissionFixture.Cargo.Add(($arguments -join ' '));$run.returned=$true;$run.exitCode=[int]0}
    $backend.Finish={param($session,$id,$codes,$failed) $admissionFixture.Finish++}
    $backend.ImageHash={param($binary,$required) return ('b'*64)}
    $backend.Dirty={return $false}
    $backend.Advisory={}
    $backend.Close={param($session) $admissionFixture.Close++;$admissionFixture.Disposed++}
    return $backend
}
foreach($op in @('build','verify')){
    foreach($mode in @('allow','deny')){
        Reset-Fixture $mode
        $writer=[IO.StringWriter]::new();$old=[Console]::Error;$failure=$null;$out=@()
        try{[Console]::SetError($writer);try{$out=@(Invoke-DevLaneLocalEngine $op $root 0 (New-LocalMock) '' $budget)}catch{$failure=$_.Exception.Message}}
        finally{[Console]::SetError($old);$writer.Dispose()}
        if($mode -ceq 'deny'){
            Check ($failure -ceq 'DEVELOPMENT_STORAGE_ADMISSION_REFUSED' -and !$admissionFixture.Begin -and !$admissionFixture.Start -and !$admissionFixture.Cargo.Count -and $admissionFixture.Disposed -eq 1) ($op+'_local_denial_before_state_creation_and_fact_scope_closed')
        }else{
            Check (!$failure -and $admissionFixture.Preflights -eq 1 -and $admissionFixture.Events[0] -ceq 'admission' -and $admissionFixture.Begin -eq 1 -and $admissionFixture.Finish -eq 1 -and $admissionFixture.Close -eq 1 -and $out.Count -eq 1) ($op+'_local_admission_before_owned_lifecycle')
        }
    }
}
Check ($ast.Extent.Text.Contains('-LocalTargetBase $LocalTargetBase -StorageBudget $StorageBudget')) 'public_local_branch_forwards_exact_budget'
[pscustomobject]@{schemaVersion=1;passed=$cases.Count;cases=@($cases);realCargoInvocations=0;realGuardInvocations=0;nativeFixtures=0;temporaryFilesCreated=0;hostVersion=$PSVersionTable.PSVersion.ToString()}|ConvertTo-Json -Depth 4 -Compress
