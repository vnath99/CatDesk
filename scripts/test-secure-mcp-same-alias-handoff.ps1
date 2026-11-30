#Requires -Version 7.5
param([string]$OnlyCase='')
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$astTokens=$null;$astErrors=$null
$ast=[Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot 'setup-secure-mcp.ps1'),[ref]$astTokens,[ref]$astErrors)
if($astErrors.Count){throw 'SETUP_PARSE_FAILED'}
foreach($name in @('Initialize-SecureMcpRetainedOwnerType','Invoke-SecureMcpRetainedOwnerStop','Get-SecureMcpReconnectIdentityDigest','Get-SecureMcpNativeProfilePreimage','Assert-SecureMcpExistingRuntimeProfile','Assert-SecureMcpAdminProfileBinding','Invoke-SecureMcpSameAliasHandoff','Read-ReconnectRuntimeStatus','Get-ReconnectRuntimeOwner','Get-ReconnectMcpProbeState','Get-LocalMcpRuntimeAuthorization','Open-LocalMcpBearerFile','Assert-SecureMcpClientQuiescent','Invoke-SecureMcpStoppedRuntimeRecovery')){
    $nodes=@($ast.FindAll({param($n)$n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -ceq $name}.GetNewClosure(),$true))
    if($nodes.Count -ne 1){throw 'TRANSACTION_HELPER_UNPROVEN'}
    . ([scriptblock]::Create($nodes[0].Extent.Text))
}
$bootstrapAst=[Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot 'start-catdesk-stack.ps1'),[ref]$astTokens,[ref]$astErrors)
foreach($name in @('Get-CatDeskRuntimeMcpReadyBodyGate','Get-LocalMcpProbeHeaders')){
    $node=$bootstrapAst.Find({param($n)$n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -ceq $name}.GetNewClosure(),$true)
    . ([scriptblock]::Create($node.Extent.Text))
}
. (Join-Path $PSScriptRoot 'catdesk-release-recovery.ps1')
function Need([bool]$value,[string]$reason){if(!$value){throw $reason}}
function Reason($ErrorRecord){$e=$ErrorRecord.Exception;while($e.InnerException){$e=$e.InnerException};return $e.Message}
$fixture=Join-Path ([IO.Path]::GetTempPath()) ('catdesk-same-alias-'+[Guid]::NewGuid().ToString('N'))
[void][IO.Directory]::CreateDirectory($fixture)
$hostExe=(Get-Process -Id $PID).Path
$hostHash=(Get-FileHash -LiteralPath $hostExe -Algorithm SHA256).Hash.ToLowerInvariant()
$allChildren=[Collections.Generic.List[Diagnostics.Process]]::new()
$allLeases=[Collections.Generic.List[IO.FileStream]]::new()
$environmentNames=@('CONTROL_PLANE_API_KEY','CATDESK_MCP_AUTH_TOKEN','MCP_EXTRA_HEADERS','MCP_DISCOVERY_EXTRA_HEADERS')
$saved=@{};foreach($name in $environmentNames){$saved[$name]=[Environment]::GetEnvironmentVariable($name,'Process');[Environment]::SetEnvironmentVariable($name,$null,'Process')}
[Environment]::SetEnvironmentVariable('CONTROL_PLANE_API_KEY','synthetic-runtime-only','Process')
[Environment]::SetEnvironmentVariable('CATDESK_MCP_AUTH_TOKEN','synthetic-local-bearer-0123456789','Process')
function Get-ConfiguredLocalMcpAuthToken { 'synthetic-local-bearer-0123456789' }
function Start-OwnedChild {
    $p=[Diagnostics.Process]::new()
    $p.StartInfo=[Diagnostics.ProcessStartInfo]::new()
    $p.StartInfo.FileName=$hostExe;$p.StartInfo.UseShellExecute=$false;$p.StartInfo.CreateNoWindow=$true
    foreach($arg in @('-NoLogo','-NoProfile','-NonInteractive','-Command','Start-Sleep -Seconds 60')){$p.StartInfo.ArgumentList.Add($arg)}
    foreach($name in @($p.StartInfo.Environment.Keys)){
        if($name -match '^(CATDESK_|CONTROL_PLANE_|MCP_|OPENAI_)'){$null=$p.StartInfo.Environment.Remove($name)}
    }
    Need ($p.Start()) 'OWNED_CHILD_START_FAILED'
    $allChildren.Add($p);return $p
}
# Only external dependencies are replaced: fixed-client byte admission,
# backend inspection and the native status/connect endpoints. All lease,
# identity, process signaling, files, receipts and controller bodies are real.
function Open-LocalMcpBearerClient([string]$Path) {
    Need ($Path -ceq $hostExe) 'FIXTURE_CLIENT_CHANGED'
    $pin=[IO.File]::Open($Path,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::Read)
    # Preserve the real admission helper's cursor contract: hashing consumes
    # the stream. The transaction must independently seek before rehashing.
    try {
        $null=Get-FileHash -InputStream $pin -Algorithm SHA256
        Need ($pin.Position -eq $pin.Length) 'FIXTURE_CLIENT_HASH_CURSOR_UNPROVEN'
        return $pin
    }catch{$pin.Dispose();throw}
}
function Open-LocalMcpBearerConfig([string]$Path,[switch]$RequireCanonicalListener,[string]$CanonicalWorkspace) {
    Need ($RequireCanonicalListener -and $CanonicalWorkspace -ceq $script:caseRoot) 'CONNECT_CANONICAL_ROOT_NOT_BOUND'
    if($script:caseName -ceq 'connect-admission-refused'){throw 'LOCAL_MCP_AUTH_SCOPE_INVALID'}
    return [pscustomobject]@{File=[IO.File]::Open($ConfigPath,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::Read);Endpoint=$script:local}
}
function Assert-SecureMcpClientQuiescent([string]$ClientPath) {
    Need ($ClientPath -ceq $hostExe) 'RECOVERY_CLIENT_SCOPE_CHANGED'
    if($script:clientQuiescentBlocked -or ($null -ne $script:newOwner -and !$script:newOwner.HasExited)){
        throw 'SECURE_MCP_RECONNECT_RECOVERY_OWNER_PRESENT'
    }
}
function Resolve-TrustedBootstrapHelperPath([string]$Path,[string]$FailureMessage) {
    $item=Get-Item -LiteralPath $Path -Force -ErrorAction Stop
    if($item -isnot [IO.FileInfo] -or $item.Attributes -band [IO.FileAttributes]::ReparsePoint){throw $FailureMessage}
    return $item.FullName
}
function Test-ReconnectBackendOwner {
    param($Local,$Canonical,$Expected,$OwnerMode)
    Need ($OwnerMode -ceq 'BACKEND_ONLY') 'BACKEND_SCOPE_CHANGED'
    if($script:caseName -ceq 'backend-changed-after-stop' -and $script:original.HasExited){return $false}
    return $true
}
function Get-ExistingSecureMcpStateDirectory { return $script:caseRoot }
function Invoke-BoundedTunnelClient {
    param($Path,$CommandArgs,$TimeoutSeconds,[int]$MaxOutputBytes)
    Need ($MaxOutputBytes -eq 1048576) 'STATUS_CATALOG_CAPTURE_BOUND_WRONG'
    Need (($CommandArgs -join ' ') -ceq ('runtimes status '+$RuntimeAlias+' --json')) 'UNEXPECTED_NATIVE_COMMAND'
    $script:statusReads++
    if($script:caseName -ceq 'replacement-appeared' -and $script:statusReads -eq 2){$script:newOwner=Start-OwnedChild}
    $selected=if($null -ne $script:newOwner){$script:newOwner}else{$script:original}
    $live=!$selected.HasExited
    $body=if($null -eq $script:newOwner){'ready (mcp initialize requires auth: synthetic)'}else{'ready'}
    if($script:caseName -ceq 'already-ready'){$body='ready'}
    if($script:caseName -ceq 'new-owner-auth-failure' -and $null -ne $script:newOwner){$body='ready (mcp initialize requires auth: synthetic)'}
    $target=if($script:caseName -ceq 'wrong-target'){'http://127.0.0.1:3200/other-registered-route-0123456789/mcp'}else{$script:local.Uri}
    $status=[ordered]@{alias=$RuntimeAlias;tunnel_id=$TunnelId;profile_name=$ProfileName;profile_path=$script:profilePath;profile_dir=$script:profileDir;health_url_file=$script:healthFile;admin_profile='fixture-admin';admin_profile_path=$script:adminPath
        process_running=$live;healthy=$true;ready=$true
        process=@{pid=$selected.Id;alias=$RuntimeAlias;tunnel_id=$TunnelId;mode='process';target_kind='server_url';target_value=$target;log_path=$script:logFile}
        local=@{health=@{readyz=@{ok=$true;status=200;body=$body}}}}
    if(($script:caseName -ceq 'admin-after-stop-changed' -and $script:statusReads -ge 2) -or ($script:caseName -ceq 'admin-after-connect-changed' -and $script:statusReads -ge 3)){$status.admin_profile='other-admin'}
    $script:lastStatus=$status
    return [pscustomobject]@{Stdout=($status|ConvertTo-Json -Depth 8 -Compress);Stderr=''}
}
function Connect-Runtime {
    param($ClientPath,$McpConfig,$ExistingProfileDirectory,$ExistingAdminProfile,[switch]$ReturnNativeReceipt,[string]$CanonicalWorkspace)
    Need ($ReturnNativeReceipt -and $ClientPath -ceq $hostExe -and $ExistingProfileDirectory -ceq $script:profileDir -and $ExistingAdminProfile -ceq 'fixture-admin') 'CONNECT_DESTINATION_CHANGED'
    Need ($CanonicalWorkspace -ceq $script:caseRoot) 'CONNECT_RELEASE_ROOT_NOT_FORWARDED'
    Need ($script:original.HasExited) 'CONNECT_BEFORE_ORIGINAL_EXIT'
    if($script:caseName.StartsWith('connect-helper-refused')){throw 'LOCAL_MCP_AUTH_SCOPE_INVALID'}
    $script:connectCalls++
    $writeProbe=[IO.File]::Open($script:profilePath,[IO.FileMode]::Open,[IO.FileAccess]::Write,[IO.FileShare]::Read);$writeProbe.Dispose()
    $script:newOwner=Start-OwnedChild
    $tunnel=if($script:caseName -ceq 'wrong-connect-receipt'){'tunnel_'+('f'*32)}else{$TunnelId}
    $receipt=@{alias=$RuntimeAlias;tunnel=@{id=$tunnel};admin_profile='fixture-admin';admin_profile_path=$script:adminPath;profile_name=$ProfileName;profile_path=$script:profilePath;profile_dir=$script:profileDir;mode='process'
        launched=$true;started=$true;already_running=$false;pid=$script:newOwner.Id;process=@{pid=$script:newOwner.Id}}
    if($script:caseName -ceq 'admin-receipt-changed'){$receipt.admin_profile='other-admin'}
    if($script:caseName -ceq 'reused-owner'){$receipt.launched=$false;$receipt.already_running=$true}
    if($script:caseName -ceq 'profile-changed'){[IO.File]::AppendAllText($script:profilePath,[Environment]::NewLine)}
    return [pscustomobject]@{ExitCode=if($script:caseName -ceq 'native-failure'){7}else{0};TimedOut=($script:caseName -ceq 'ambiguous-connect')
        TerminationFailed=$false;OutputDrainTimedOut=$false;Overflow=$false;Stdout=($receipt|ConvertTo-Json -Depth 5 -Compress);Stderr='synthetic native evidence'}
}
$cases=@(
 @('complete','SECURE_MCP_RECONNECT_REPLACEMENT_READY',1,$true),
 @('wrong-client-digest','SECURE_MCP_RECONNECT_CLIENT_CHANGED',0,$false),
 @('connect-admission-refused','LOCAL_MCP_AUTH_SCOPE_INVALID',0,$false),
 @('connect-helper-refused','SECURE_MCP_RECONNECT_HANDOFF_UNPROVEN_NO_RETRY',0,$true),
 @('connect-helper-refused-cold-timeout','SECURE_MCP_RECONNECT_HANDOFF_UNPROVEN_NO_RETRY',0,$true),
 @('compact-profile','SECURE_MCP_RECONNECT_PROFILE_REGENERATION_UNPROVEN',0,$false),
 @('empty-url-path','SECURE_MCP_RECONNECT_PROFILE_REGENERATION_UNPROVEN',0,$false),
 @('non-native-log','SECURE_MCP_RECONNECT_NATIVE_PROFILE_BINDING_UNPROVEN',0,$false),
 @('admin-receipt-changed','SECURE_MCP_RECONNECT_NATIVE_RECEIPT_UNPROVEN_NO_RETRY',1,$true),
 @('admin-after-stop-changed','SECURE_MCP_RECONNECT_REPLACEMENT_APPEARED_NO_RETRY',0,$true),
 @('admin-after-connect-changed','SECURE_MCP_RECONNECT_NEW_OWNER_CHANGED_NO_RETRY',1,$true),
 @('already-ready','SECURE_MCP_RECONNECT_EXISTING_RUNTIME_READY',0,$false),
 @('wrong-profile','SECURE_MCP_RECONNECT_PROFILE_UNSUPPORTED',0,$false),
 @('malformed-profile','SECURE_MCP_RECONNECT_PROFILE_UNSUPPORTED',0,$false),
 @('malformed-admin-profile','SECURE_MCP_RECONNECT_ADMIN_PROFILE_UNSUPPORTED',0,$false),
 @('wrong-target','SECURE_MCP_RECONNECT_IDENTITY_UNPROVEN',0,$false),
 @('admin-profile-mismatch','SECURE_MCP_RECONNECT_ADMIN_PROFILE_UNSUPPORTED',0,$false),
 @('missing-runtime-key','SECURE_MCP_RECONNECT_RUNTIME_KEY_UNAVAILABLE',0,$false),
 @('backend-changed-after-stop','SECURE_MCP_RECONNECT_BACKEND_OWNER_CHANGED_NO_RETRY',0,$true),
 @('replacement-appeared','SECURE_MCP_RECONNECT_REPLACEMENT_APPEARED_NO_RETRY',0,$true),
 @('ambiguous-connect','SECURE_MCP_RECONNECT_CONNECT_UNPROVEN_NO_RETRY',1,$true),
 @('native-failure','SECURE_MCP_RECONNECT_CONNECT_UNPROVEN_NO_RETRY',1,$true),
 @('wrong-connect-receipt','SECURE_MCP_RECONNECT_NATIVE_RECEIPT_UNPROVEN_NO_RETRY',1,$true),
 @('reused-owner','SECURE_MCP_RECONNECT_NATIVE_RECEIPT_UNPROVEN_NO_RETRY',1,$true),
 @('profile-changed','SECURE_MCP_RECONNECT_POST_CONNECT_STATE_CHANGED_NO_RETRY',1,$true),
 @('new-owner-auth-failure','SECURE_MCP_RECONNECT_NEW_OWNER_MCP_UNVERIFIED_NO_RETRY',1,$true)
)
$checks=0;$clock=[Diagnostics.Stopwatch]::StartNew()
try {
    $ForwardLocalMcpBearer=$true;$RuntimeAlias=$ProfileName='synthetic-canonical';$TunnelId='tunnel_'+('0'*32);$RuntimeCommandTimeoutSeconds=1
    $ExpectedBackendSha256='c'*64;$ExpectedTunnelClientSha256=$hostHash
    $ConfigPath=Join-Path $fixture 'synthetic-config.toml'
    [IO.File]::WriteAllText($ConfigPath,'synthetic fixture config')
    $script:clientQuiescentBlocked=$false;$recoveryChecks=0
    if($OnlyCase){$selected=@();foreach($entry in $cases){if($entry[0] -ceq $OnlyCase){$selected+=,$entry}};$cases=$selected;Need ($cases.Count -eq 1) 'FIXTURE_CASE_UNAVAILABLE'}
    foreach($case in $cases){
        $ExpectedTunnelClientSha256=if($case[0] -ceq 'wrong-client-digest'){'f'*64}else{$hostHash}
        $script:caseName=$case[0];$caseRoot=Join-Path $fixture $script:caseName;$script:caseRoot=$caseRoot;[void][IO.Directory]::CreateDirectory($caseRoot)
        $lease=Enter-CatDeskStoppedLifecycleLease $caseRoot;$allLeases.Add($lease)
        $script:profileDir=Join-Path $caseRoot 'native-profile';[void][IO.Directory]::CreateDirectory($script:profileDir)
        $script:profilePath=Join-Path $script:profileDir ($ProfileName+'.yaml');$script:healthFile=Join-Path $caseRoot ('health\'+$RuntimeAlias+'.url');$script:logFile=Join-Path $caseRoot ('logs\'+$RuntimeAlias+'.log')
        $script:local=[pscustomobject]@{Port=3200;Uri='http://127.0.0.1:3200/abcdefghijklmnopqrstuvwxyz012345/mcp'}
        $profilePayload=[ordered]@{admin_ui=[ordered]@{open_browser=$false};config_version=1;control_plane=[ordered]@{api_key='env:CONTROL_PLANE_API_KEY';base_url='https://synthetic.example.invalid';tunnel_id=$TunnelId};health=[ordered]@{listen_addr='127.0.0.1:0';url_file=$script:healthFile};log=[ordered]@{file=$script:logFile;format='json';level='info'};mcp=[ordered]@{server_urls=@([ordered]@{channel='main';url=$script:local.Uri})}}
        if($script:caseName -ceq 'empty-url-path'){$profilePayload.control_plane['url_path']=''}
        if($script:caseName -ceq 'non-native-log'){$script:logFile=Join-Path $caseRoot 'other-retained.log';$profilePayload.log.file=$script:logFile}
        if($script:caseName -ceq 'wrong-profile'){$profilePayload['unknown_user_option']=$true}
        if($script:caseName -ceq 'malformed-profile'){$profilePayload.control_plane=$null}
        Need ([IO.Path]::IsPathRooted($script:profilePath) -and [IO.Path]::GetFullPath($script:profilePath).StartsWith([IO.Path]::GetFullPath($fixture)+[IO.Path]::DirectorySeparatorChar,[StringComparison]::OrdinalIgnoreCase)) 'FIXTURE_PROFILE_WRITE_SCOPE_UNPROVEN'
        $profileText=($profilePayload|ConvertTo-Json -Depth 8).Replace("`r`n","`n")+"`n"
        if($script:caseName -ceq 'compact-profile'){$profileText=($profilePayload|ConvertTo-Json -Depth 8 -Compress)+"`n"}
        [IO.File]::WriteAllText($script:profilePath,$profileText,[Text.UTF8Encoding]::new($false))
        $script:adminPath=Join-Path $caseRoot 'admin_profiles.yaml'
        $adminBase=if($script:caseName -ceq 'admin-profile-mismatch'){'https://other-synthetic.example.invalid'}else{'https://synthetic.example.invalid'}
        $admin=@{active_profile='fixture-admin';profiles=@{'fixture-admin'=@{name='fixture-admin';control_plane_base_url=$adminBase;admin_key='env:CONTROL_PLANE_ADMIN_KEY'}}}
        if($script:caseName -ceq 'malformed-admin-profile'){$admin.profiles['fixture-admin']=$null}
        [IO.File]::WriteAllText($script:adminPath,($admin|ConvertTo-Json -Depth 5),[Text.UTF8Encoding]::new($false))
        $script:original=Start-OwnedChild;$script:newOwner=$null;$script:connectCalls=0;$script:statusReads=0
        $ExpectedRuntimeOwnerPid=$script:original.Id;$ExpectedRuntimeOwnerCreatedUtc=$script:original.StartTime.ToUniversalTime().ToString('o')
        $canonical=[pscustomobject]@{Sha256=$ExpectedBackendSha256};$backend=[pscustomobject]@{OwnerMode='BACKEND_ONLY'}
        if($script:caseName -ceq 'missing-runtime-key'){[Environment]::SetEnvironmentVariable('CONTROL_PLANE_API_KEY',$null,'Process')}
        try{
            try{$result=Invoke-SecureMcpSameAliasHandoff -Root $caseRoot -LifecycleLease $lease -Original $script:original -Canonical $canonical -Local $script:local -Backend $backend -ClientPath $hostExe;$state=$result.state}catch{$state=Reason $_}
            if($state -cne $case[1]){
                $nativeShape=if($script:statusReads -eq 0){[ordered]@{phase='BEFORE_NATIVE_STATUS';state=$state}}else{[ordered]@{aliasMatches=($script:lastStatus.alias -ceq $RuntimeAlias);tunnelMatches=($script:lastStatus.tunnel_id -ceq $TunnelId);profileMatches=($script:lastStatus.profile_name -ceq $ProfileName);rootedProfile=[IO.Path]::IsPathRooted($script:lastStatus.profile_path);runningIsBoolean=($script:lastStatus.process_running -is [bool]);mode=$script:lastStatus.process.mode;processAliasMatches=($script:lastStatus.process.alias -ceq $RuntimeAlias);processTunnelMatches=($script:lastStatus.process.tunnel_id -ceq $TunnelId);targetKind=$script:lastStatus.process.target_kind;targetMatches=($script:lastStatus.process.target_value -ceq $script:local.Uri)}}
                [Console]::Error.WriteLine(($nativeShape|ConvertTo-Json -Compress))
            }
            Need ($state -ceq $case[1]) ('CASE_WRONG '+$script:caseName+' expected='+$case[1]+' actual='+$state);$checks++
            Need ($script:connectCalls -eq $case[2]) ('CONNECT_COUNT_WRONG '+$script:caseName);$checks++
            Need ($script:original.HasExited -eq $case[3]) ('ORIGINAL_OWNER_SETTLEMENT_WRONG '+$script:caseName);$checks++
            if($case[3]){
                $before=$script:connectCalls
                try{$null=Invoke-SecureMcpSameAliasHandoff -Root $caseRoot -LifecycleLease $lease -Original $script:original -Canonical $canonical -Local $script:local -Backend $backend -ClientPath $hostExe;throw 'REPLAY_ACCEPTED'}catch{Need ((Reason $_) -ceq 'SECURE_MCP_RECONNECT_ATTEMPT_EXISTS_NO_RETRY') ('REPLAY_REFUSAL_WRONG '+$script:caseName)}
                Need ($script:connectCalls -eq $before) 'REPLAY_INVOKED_CONNECT';$checks++
                $digest=Get-SecureMcpReconnectIdentityDigest $RuntimeAlias $TunnelId $ExpectedRuntimeOwnerPid $ExpectedRuntimeOwnerCreatedUtc
                $resultFile=Join-Path $caseRoot ('.catdesk\recovery-evidence\secure-mcp-reconnect-'+$digest+'.result.json')
                $retained=Get-Content -LiteralPath $resultFile -Raw|ConvertFrom-Json
                Need ($retained.state -ceq $case[1] -and !$retained.replayAllowed -and !$retained.webDiscoveryVerified) 'DURABLE_RESULT_OVERCLAIMED';$checks++
                if($script:caseName -ceq 'native-failure'){Need ($retained.native.exitCode -eq 7) 'NATIVE_EXIT_FACT_LOST';$checks++}
                if($script:caseName -ceq 'ambiguous-connect'){Need $retained.native.timedOut 'AMBIGUOUS_NATIVE_FACT_LOST';$checks++}
                if($script:caseName -ceq 'new-owner-auth-failure'){Need ($retained.mcpProbeState -ceq 'SECURE_MCP_RECONNECT_MCP_AUTH_REQUIRED_NO_RETRY') 'MCP_FAILURE_CLASS_LOST';$checks++}
            }
            if($script:caseName.StartsWith('connect-helper-refused')){
                $coldTimeout=$script:caseName.EndsWith('-cold-timeout')
                $script:caseName='cold-recovery'
                $base=Join-Path $caseRoot ('.catdesk\recovery-evidence\secure-mcp-reconnect-'+$digest)
                $oldSuffixes=@('.json','.owner-exit.json','.connect.json','.result.json','.profile.original')
                $oldBytes=@{};foreach($suffix in $oldSuffixes){$oldBytes[$suffix]=[IO.File]::ReadAllBytes($base+$suffix)}
                $priorHash=(Get-FileHash -LiteralPath ($base+'.result.json') -Algorithm SHA256).Hash.ToLowerInvariant()
                foreach($negative in @('wrong-hash','owner-present','bad-prior-claim','bad-exit','changed-profile','wrong-client','admission','fence')){
                    $expected='';$givenHash=$priorHash
                    try{
                        switch($negative){
                            'wrong-hash'{$givenHash='f'*64;$expected='SECURE_MCP_RECONNECT_RECOVERY_REFERENCE_UNPROVEN'}
                            'owner-present'{$script:clientQuiescentBlocked=$true;$expected='SECURE_MCP_RECONNECT_RECOVERY_OWNER_PRESENT'}
                            'bad-prior-claim'{
                                $record=ConvertFrom-CatDeskLiteralJson ([Text.Encoding]::UTF8.GetString($oldBytes['.result.json']))
                                $record.webDiscoveryVerified=$true
                                [IO.File]::WriteAllText($base+'.result.json',($record|ConvertTo-Json -Depth 8))
                                $givenHash=(Get-FileHash -LiteralPath ($base+'.result.json')).Hash.ToLowerInvariant()
                                $expected='SECURE_MCP_RECONNECT_RECOVERY_REFERENCE_UNPROVEN'
                            }
                            'bad-exit'{
                                $record=ConvertFrom-CatDeskLiteralJson ([Text.Encoding]::UTF8.GetString($oldBytes['.owner-exit.json']))
                                $record.originalOwnerExitVerified=$false
                                [IO.File]::WriteAllText($base+'.owner-exit.json',($record|ConvertTo-Json -Depth 8))
                                $expected='SECURE_MCP_RECONNECT_RECOVERY_REFERENCE_UNPROVEN'
                            }
                            'changed-profile'{
                                [IO.File]::AppendAllText($script:profilePath,' ')
                                $expected='SECURE_MCP_RECONNECT_PROFILE_REGENERATION_UNPROVEN'
                            }
                            'wrong-client'{$ExpectedTunnelClientSha256='f'*64;$expected='SECURE_MCP_RECONNECT_CLIENT_CHANGED'}
                            'admission'{$script:caseName='connect-admission-refused';$expected='LOCAL_MCP_AUTH_SCOPE_INVALID'}
                            'fence'{[IO.File]::WriteAllText($base+'.recovery.intent.json','preserved fixture fence');$expected='SECURE_MCP_RECONNECT_RECOVERY_EXISTS_NO_RETRY'}
                        }
                        $reason=''
                        try{
                            $null=Invoke-SecureMcpStoppedRuntimeRecovery -Root $caseRoot -LifecycleLease $lease -Canonical $canonical -Local $script:local -Backend $backend -ClientPath $hostExe -PriorResultSha256 $givenHash
                            throw 'RECOVERY_NEGATIVE_ACCEPTED'
                        }catch{$reason=Reason $_}
                        Need ($reason -ceq $expected) ('RECOVERY_WRONG '+$negative+' expected='+$expected+' actual='+$reason)
                        Need ($script:connectCalls -eq 0 -and $null -eq $script:newOwner) 'RECOVERY_NEGATIVE_STARTED_PROCESS'
                        if($negative -ceq 'fence'){Need ([IO.File]::ReadAllText($base+'.recovery.intent.json') -ceq 'preserved fixture fence') 'RECOVERY_FENCE_REWRITTEN'}
                        else{Need (!(Test-Path -LiteralPath ($base+'.recovery.intent.json'))) 'RECOVERY_NEGATIVE_PUBLISHED_INTENT'}
                        $recoveryChecks+=3
                    }finally{
                        $script:caseName='cold-recovery';$script:clientQuiescentBlocked=$false;$ExpectedTunnelClientSha256=$hostHash
                        foreach($suffix in $oldSuffixes){[IO.File]::WriteAllBytes($base+$suffix,$oldBytes[$suffix])}
                        [IO.File]::WriteAllBytes($script:profilePath,$oldBytes['.profile.original'])
                        if($negative -ceq 'fence'){[IO.File]::Delete($base+'.recovery.intent.json')}
                    }
                }
                $script:caseName=if($coldTimeout){'ambiguous-connect'}else{'cold-recovery'}
                $recovered=Invoke-SecureMcpStoppedRuntimeRecovery -Root $caseRoot -LifecycleLease $lease -Canonical $canonical -Local $script:local -Backend $backend -ClientPath $hostExe -PriorResultSha256 $priorHash
                $expectedRecovery=if($coldTimeout){'SECURE_MCP_RECONNECT_CONNECT_UNPROVEN_NO_RETRY'}else{'SECURE_MCP_RECONNECT_RECOVERED_RUNTIME_READY'}
                if($recovered.state -cne $expectedRecovery){
                    [Console]::Error.WriteLine((@{scope='SYNTHETIC_RECOVERY_FIXTURE_ONLY';phase=$recovered.phase;category=$recovered.failureCategory;exceptionType=$Error[0].Exception.GetType().Name}|ConvertTo-Json -Compress))
                }
                Need ($recovered.state -ceq $expectedRecovery -and !$recovered.stopInvoked -and $recovered.connectInvoked) ('RECOVERY_POSITIVE_FAILED '+$recovered.state)
                Need ($script:connectCalls -eq 1 -and $null -ne $script:newOwner -and !$script:newOwner.HasExited) 'RECOVERY_NEW_OWNER_UNPROVEN'
                Need ((ConvertFrom-CatDeskLiteralJson ([IO.File]::ReadAllText($base+'.recovery.result.json'))).priorResultSha256 -ceq $priorHash) 'RECOVERY_RESULT_NOT_LINKED'
                foreach($suffix in $oldSuffixes){
                    Need ([Convert]::ToBase64String([IO.File]::ReadAllBytes($base+$suffix)) -ceq [Convert]::ToBase64String($oldBytes[$suffix])) 'ORIGINAL_RECOVERY_EVIDENCE_CHANGED'
                }
                if($coldTimeout){
                    $retained=ConvertFrom-CatDeskLiteralJson ([IO.File]::ReadAllText($base+'.recovery.result.json'))
                    Need ($retained.native.timedOut -is [bool] -and $retained.native.timedOut -and $null -eq $retained.replacementOwner -and !$retained.replayAllowed) 'AMBIGUOUS_RECOVERY_WAS_PROMOTED'
                    $recoveryChecks++
                }
                $recoveryChecks+=8
                try{
                    $null=Invoke-SecureMcpStoppedRuntimeRecovery -Root $caseRoot -LifecycleLease $lease -Canonical $canonical -Local $script:local -Backend $backend -ClientPath $hostExe -PriorResultSha256 $priorHash
                    throw 'RECOVERY_REPLAY_ACCEPTED'
                }catch{Need ((Reason $_) -ceq 'SECURE_MCP_RECONNECT_RECOVERY_EXISTS_NO_RETRY') 'RECOVERY_DUPLICATE_NOT_FENCED'}
                Need ($script:connectCalls -eq 1 -and !$script:newOwner.HasExited) 'RECOVERY_DUPLICATE_CHANGED_OWNER'
                $recoveryChecks+=2
            }
        }finally{
            [Environment]::SetEnvironmentVariable('CONTROL_PLANE_API_KEY','synthetic-runtime-only','Process')
            foreach($child in @($script:original,$script:newOwner)){if($null -ne $child -and !$child.HasExited){$child.Kill();Need ($child.WaitForExit(5000)) 'OWNED_CASE_CHILD_EXIT_UNPROVEN'}}
        }
    }
    Need ($clock.Elapsed.TotalSeconds -lt 60) 'PROTOCOL_FIXTURE_DEADLINE_EXCEEDED'
    $facts=[ordered]@{state='PASS';cases=$cases.Count;checks=$checks;realWindowsOwnerProcesses=$allChildren.Count;stoppedTransportRecoveryChecks=$recoveryChecks;nativeStatusAndConnectSimulated=$true;realLeaseAndDurableFiles=$true;realOriginalHandleStop=$true;officialRuntimeStarts=0;productionActions=0;codexModelCalls=0;parentEnvironmentRestored=$true}
}finally{
    foreach($lease in $allLeases){$lease.Dispose()}
    foreach($child in $allChildren){if(!$child.HasExited){$child.Kill()};Need ($child.WaitForExit(5000)) 'OWNED_FIXTURE_CLEANUP_UNPROVEN';$child.Dispose()}
    foreach($name in $environmentNames){[Environment]::SetEnvironmentVariable($name,$saved[$name],'Process')}
    $full=[IO.Path]::GetFullPath($fixture)
    if(!$full.StartsWith([IO.Path]::GetFullPath([IO.Path]::GetTempPath()),[StringComparison]::OrdinalIgnoreCase) -or (Get-Item -LiteralPath $full).Attributes -band [IO.FileAttributes]::ReparsePoint){throw 'FIXTURE_DELETE_SCOPE_UNPROVEN'}
    Remove-Item -LiteralPath $full -Recurse -Force
}
$facts['ownedChildrenExited']=$true;$facts['fixtureRemoved']=!(Test-Path -LiteralPath $fixture);$facts['elapsedMilliseconds']=$clock.ElapsedMilliseconds
$facts|ConvertTo-Json -Compress
