#Requires -Version 7.5
[CmdletBinding()]
param(
    [ValidateSet('preflight','execute','owner')][string]$Mode='preflight',
    [Parameter(Mandatory)][string]$PacketPath,
    [Parameter(Mandatory)][ValidatePattern('\A[a-f0-9]{64}\z')][string]$PacketSha256
)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
# One demand-only, limited-current-user Windows task invokes the existing
# reviewed controller. It is not a logon monitor, service or release installer.
function Need([bool]$Value,[string]$Code){if(!$Value){throw $Code}}
function Open-PinnedOwnerFile([string]$Path,[string]$Hash){
    $item=Get-Item -LiteralPath $Path -Force -ErrorAction Stop
    Need ($item -is [IO.FileInfo] -and !($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) 'OWNER_FILE_IDENTITY_UNPROVEN'
    $pin=[IO.File]::Open($item.FullName,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::Read)
    try{Need ((Get-FileHash -InputStream $pin -Algorithm SHA256).Hash.ToLowerInvariant() -ceq $Hash) 'OWNER_FILE_HASH_CHANGED';$pin.Position=0;return $pin}
    catch{$pin.Dispose();throw}
}
function Task-Matches($Task,[string]$Sid,[string]$HostPath,[string]$Arguments,[string]$WorkingDirectory){
    if($null -eq $Task){return $false}
    try{
        $observed=[string]$Task.Principal.UserId
        if(!$observed.StartsWith('S-1-')){$observed=([Security.Principal.NTAccount]::new($observed)).Translate([Security.Principal.SecurityIdentifier]).Value}
        return $observed -ceq $Sid -and [int]$Task.Principal.RunLevel -eq 0 -and
            [int]$Task.Principal.LogonType -eq 3 -and @($Task.Actions).Count -eq 1 -and
            [string]$Task.Actions[0].Execute -ceq $HostPath -and [string]$Task.Actions[0].Arguments -ceq $Arguments -and
            [string]$Task.Actions[0].WorkingDirectory -ceq $WorkingDirectory -and
            @($Task.Triggers | Where-Object {$null -ne $_}).Count -eq 0 -and
            $Task.Settings.Enabled -eq $true -and $Task.Settings.AllowDemandStart -eq $true -and
            [int]$Task.Settings.RestartCount -eq 0 -and
            [int]$Task.Settings.MultipleInstances -eq 2 -and
            [Xml.XmlConvert]::ToTimeSpan([string]$Task.Settings.ExecutionTimeLimit).TotalSeconds -eq 180
    }catch{return $false}
}
function Get-ExactOwnerTask([string]$Name){
    # Do not mistake a denied or failed named lookup for proof of absence.
    $tasks=@(Get-ScheduledTask -TaskPath '\' -ErrorAction Stop | Where-Object {$_.TaskName -ieq $Name})
    Need ($tasks.Count -le 1) 'OWNER_TASK_IDENTITY_AMBIGUOUS'
    if($tasks.Count -eq 1){return $tasks[0]}
    return $null
}
function Get-OwnerErrorCode($Record){
    $code=$Record.Exception.GetBaseException().Message
    if($code -cnotmatch '\A(?:OWNER_|SECURE_MCP_RECONNECT_|REPLACEMENT_)[A-Z0-9_]{1,100}\z'){$code='OWNER_OPERATION_UNPROVEN_NO_RETRY'}
    return $code
}
$pins=[Collections.Generic.List[IO.FileStream]]::new()
try{
    Need ([IO.Path]::IsPathRooted($PacketPath)) 'ABSOLUTE_OWNER_PACKET_REQUIRED'
    $packetPin=Open-PinnedOwnerFile $PacketPath $PacketSha256;$pins.Add($packetPin)
    $packet=[IO.File]::ReadAllText($PacketPath)|ConvertFrom-Json -ErrorAction Stop
    Need ($packet.purpose -ceq 'EXISTING_SAME_ALIAS_RECONNECT_ONCE' -and
        [DateTimeOffset]::UtcNow.ToUnixTimeSeconds() -lt [long]$packet.expiresUtc -and
        $packet.taskName -cmatch '\ACatDesk\.SecureMcp\.Once\.[a-f0-9]{16}\z') 'OWNER_PACKET_SCOPE_OR_EXPIRY_INVALID'
    $sid=[Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    Need ($sid -ceq $packet.expectedUserSid) 'OWNER_ACCOUNT_MISMATCH'
    $package=(Get-Item -LiteralPath (Split-Path -Parent $PacketPath) -Force).FullName
    $wrapper=Join-Path $package 'invoke-reviewed-secure-mcp-owner-once.ps1'
    Need ([IO.Path]::GetFullPath($PSCommandPath) -ceq $wrapper) 'FROZEN_OWNER_WRAPPER_REQUIRED'
    $pins.Add((Open-PinnedOwnerFile $wrapper $packet.wrapperSha256))
    $manifestPath=Join-Path $package 'manifest.private.json'
    $pins.Add((Open-PinnedOwnerFile $manifestPath $packet.controllerManifestSha256))
    $manifest=[IO.File]::ReadAllText($manifestPath)|ConvertFrom-Json -ErrorAction Stop
    Need ($manifest.scope -ceq 'INERT_EXACT_REVIEWED_CONTROLLER_PACKAGE_NOT_PRODUCTION_INSTALL' -and
        $manifest.sourceCommit -ceq $packet.controllerSourceCommit -and $manifest.files.Count -eq 4) 'REVIEWED_CONTROLLER_MANIFEST_REQUIRED'
    $required=@('scripts/setup-secure-mcp.ps1','scripts/start-catdesk-stack.ps1','scripts/catdesk-release-recovery.ps1','scripts/query-catdesk-windows-inventory.ps1')
    foreach($relative in $required){
        $entry=@($manifest.files|Where-Object{$_.path -ceq $relative})
        Need ($entry.Count -eq 1) 'REVIEWED_CONTROLLER_FILE_SET_INVALID'
        $pins.Add((Open-PinnedOwnerFile (Join-Path (Join-Path $package 'controller') $relative) $entry[0].sha256))
    }
    $parametersPath=Join-Path $package 'reconnect-parameters.private.json'
    $pins.Add((Open-PinnedOwnerFile $parametersPath $manifest.parametersSha256))
    $parameters=@{};([IO.File]::ReadAllText($parametersPath)|ConvertFrom-Json).PSObject.Properties|ForEach-Object{$parameters[$_.Name]=$_.Value}
    Need ($parameters.Mode -ceq 'reconnect' -and $parameters.ForwardLocalMcpBearer -is [bool] -and
        $parameters.ForwardLocalMcpBearer -and !$parameters.ContainsKey('ExecuteReconnect')) 'OWNER_PARAMETERS_SCOPE_INVALID'
    Need ([IO.Directory]::Exists($packet.nativeStateDirectory)) 'EXISTING_NATIVE_NAMESPACE_REQUIRED'
    $pins.Add((Open-PinnedOwnerFile $packet.hostPath $packet.hostSha256))
    $setup=Join-Path $package 'controller/scripts/setup-secure-mcp.ps1'
    $engine=Join-Path $package 'controller/scripts/start-catdesk-stack.ps1'
    . (Join-Path $package 'controller/scripts/catdesk-release-recovery.ps1')
    $t=$null;$e=$null;$setupAst=[Management.Automation.Language.Parser]::ParseFile($setup,[ref]$t,[ref]$e)
    Need ($e.Count -eq 0) 'FROZEN_CONTROLLER_PARSE_FAILED'
    foreach($name in @('ConvertTo-NativeCommandLineArgument','Get-SecureMcpReconnectIdentityDigest','Initialize-SecureMcpRetainedOwnerType')){
        $node=$setupAst.Find({param($n)$n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -ceq $name}.GetNewClosure(),$true)
        Need ($null -ne $node) 'REVIEWED_OWNER_HELPER_MISSING';. ([scriptblock]::Create($node.Extent.Text))
    }
    $ownerDirectory=Join-Path $package 'owner-attempt'
    $ownerResult=Join-Path $ownerDirectory 'owner-result.private.json'
    if($Mode -ceq 'preflight'){
        [pscustomobject]@{state='REVIEWED_OWNER_PACKET_VALIDATED_NO_TASK';sourceCommit=$manifest.sourceCommit;taskCreated=$false;productionActions=0;persistentExecutorQualified=$false}|ConvertTo-Json -Compress
        return
    }
    if($Mode -ceq 'owner'){
        Need ([Diagnostics.Process]::GetCurrentProcess().MainModule.FileName -ceq $packet.hostPath) 'OWNER_HOST_PATH_CHANGED'
        Need ([IO.Directory]::Exists($ownerDirectory)) 'OWNER_ATTEMPT_REQUIRED'
        $entry=[ordered]@{observedUtc=[DateTimeOffset]::UtcNow.ToString('o');pid=$PID;createdUtc=(Get-Process -Id $PID).StartTime.ToUniversalTime().ToString('o');scope='EXACT_FROZEN_OWNER_TASK';packetSha256=$PacketSha256}
        Write-CatDeskDurableBytes (Join-Path $ownerDirectory 'owner-entry.private.json') ([Text.Encoding]::UTF8.GetBytes(($entry|ConvertTo-Json -Compress)))
        $saved=@{};$controllerEntered=$false
        try{
            $bootstrap=New-Module -ArgumentList $engine,$parameters.ReconnectWorkspace,$parameters.ConfigPath -ScriptBlock {
                param($path,$root,$config);. $path -Workspace $root -ConfigPath $config
                Export-ModuleMember -Function Test-IndependentBackendHandoffHost
            }
            Need (& $bootstrap.ExportedCommands['Test-IndependentBackendHandoffHost']) 'SECURE_MCP_RECONNECT_INDEPENDENT_HOST_REQUIRED'
            # Reuse only existing user credentials when no explicit process value
            # exists. Nothing is stored, printed, rotated or sent as an argument.
            foreach($name in @('CONTROL_PLANE_API_KEY','CATDESK_MCP_AUTH_TOKEN')){
                $processEnvironment=[Environment]::GetEnvironmentVariables('Process')
                if(!$processEnvironment.Contains($name)){
                    $saved[$name]=$null;$value=[Environment]::GetEnvironmentVariable($name,'User')
                    if($null -ne $value){[Environment]::SetEnvironmentVariable($name,$value,'Process')}
                }
            }
            $existing=[Environment]::GetEnvironmentVariable('TUNNEL_CLIENT_STATE_DIR','Process')
            Need ([string]::IsNullOrEmpty($existing) -or $existing -ceq $packet.nativeStateDirectory) 'OWNER_NATIVE_NAMESPACE_CONFLICT'
            $saved['TUNNEL_CLIENT_STATE_DIR']=$existing
            [Environment]::SetEnvironmentVariable('TUNNEL_CLIENT_STATE_DIR',$packet.nativeStateDirectory,'Process')
            $parameters['ExecuteReconnect']=$true;$controllerEntered=$true
            $raw=@(& $setup @parameters)
            $result=([string]::Join([Environment]::NewLine,[string[]]$raw))|ConvertFrom-Json -ErrorAction Stop
        }catch{
            $code=$_.Exception.GetBaseException().Message
            if($code -cnotmatch '\A(?:OWNER_|SECURE_MCP_RECONNECT_)[A-Z0-9_]{1,100}\z'){$code='OWNER_CONTROLLER_REFUSED_NO_RETRY'}
            $effects=if($controllerEntered){$null}else{$false}
            $result=[pscustomobject]@{state=$code;controllerEntered=$controllerEntered;stopInvoked=$effects;connectInvoked=$effects;replayAllowed=$false;webDiscoveryVerified=$false}
        }finally{foreach($name in $saved.Keys){[Environment]::SetEnvironmentVariable($name,$saved[$name],'Process')}}
        Write-CatDeskDurableBytes $ownerResult ([Text.Encoding]::UTF8.GetBytes(($result|ConvertTo-Json -Depth 6 -Compress)))
        return
    }
    Need (!(Test-Path -LiteralPath $ownerDirectory)) 'OWNER_ATTEMPT_EXISTS_NO_RETRY'
    Need ($null -eq (Get-ExactOwnerTask $packet.taskName)) 'OWNER_TASK_ALREADY_EXISTS'
    [void][IO.Directory]::CreateDirectory($ownerDirectory)
    Write-CatDeskDurableBytes (Join-Path $ownerDirectory 'intent.private.json') ([Text.Encoding]::UTF8.GetBytes((@{packetSha256=$PacketSha256;createdUtc=[DateTimeOffset]::UtcNow.ToString('o');replayAllowed=$false}|ConvertTo-Json -Compress)))
    $arguments=@('-NoLogo','-NoProfile','-NonInteractive','-WindowStyle','Hidden','-File',$wrapper,'-Mode','owner','-PacketPath',$PacketPath,'-PacketSha256',$PacketSha256)
    $argumentLine=($arguments|ForEach-Object{ConvertTo-NativeCommandLineArgument $_}) -join ' '
    $taskOwned=$false;$taskStartRequested=$false;$instance=$null;$process=$null;$result=$null;$cleanup='NOT_CREATED'
    try{
        $action=New-ScheduledTaskAction -Execute $packet.hostPath -Argument $argumentLine -WorkingDirectory $package
        $principal=New-ScheduledTaskPrincipal -UserId $sid -LogonType Interactive -RunLevel Limited
        $settings=New-ScheduledTaskSettingsSet -ExecutionTimeLimit (New-TimeSpan -Seconds 180) -MultipleInstances IgnoreNew -Hidden -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
        Register-ScheduledTask -TaskPath '\' -TaskName $packet.taskName -Action $action -Principal $principal -Settings $settings | Out-Null
        $task=Get-ExactOwnerTask $packet.taskName
        Need (Task-Matches $task $sid $packet.hostPath $argumentLine $package) 'OWNER_TASK_DEFINITION_UNPROVEN'
        $taskOwned=$true
        Write-CatDeskDurableBytes (Join-Path $ownerDirectory 'start-requested.private.json') ([Text.Encoding]::UTF8.GetBytes((@{observedUtc=[DateTimeOffset]::UtcNow.ToString('o');startInvocations=1;replayAllowed=$false}|ConvertTo-Json -Compress)))
        $taskStartRequested=$true
        Start-ScheduledTask -InputObject $task -ErrorAction Stop
        $clock=[Diagnostics.Stopwatch]::StartNew()
        do{
            Start-Sleep -Milliseconds 500
            $task=Get-ExactOwnerTask $packet.taskName
            Need (Task-Matches $task $sid $packet.hostPath $argumentLine $package) 'OWNER_TASK_CHANGED_NO_RETRY'
            if((Test-Path -LiteralPath $ownerResult) -and [string]$task.State -ceq 'Ready'){break}
        }while($clock.Elapsed.TotalSeconds -lt 210)
        Need ([string]$task.State -ceq 'Ready' -and (Test-Path -LiteralPath $ownerResult)) 'OWNER_TASK_OUTCOME_UNPROVEN_NO_RETRY'
        $info=Get-ScheduledTaskInfo -InputObject $task -ErrorAction Stop
        Need ([long]$info.LastTaskResult -eq 0) 'OWNER_TASK_EXIT_UNPROVEN_NO_RETRY'
        $entry=[IO.File]::ReadAllText((Join-Path $ownerDirectory 'owner-entry.private.json'))|ConvertFrom-Json -ErrorAction Stop
        Need ($entry.packetSha256 -ceq $PacketSha256 -and $entry.scope -ceq 'EXACT_FROZEN_OWNER_TASK') 'OWNER_ENTRY_IDENTITY_UNPROVEN'
        $result=[IO.File]::ReadAllText($ownerResult)|ConvertFrom-Json -ErrorAction Stop
        Need ($result.replayAllowed -is [bool] -and !$result.replayAllowed -and
            $result.state -cmatch '\A(?:OWNER_|SECURE_MCP_RECONNECT_)[A-Z0-9_]{1,100}\z') 'OWNER_RESULT_UNPROVEN_NO_RETRY'
        if($result.state -ceq 'SECURE_MCP_RECONNECT_REPLACEMENT_READY'){
            $digest=Get-SecureMcpReconnectIdentityDigest $parameters.RuntimeAlias $parameters.TunnelId $parameters.ExpectedRuntimeOwnerPid $parameters.ExpectedRuntimeOwnerCreatedUtc
            $receiptPath=Join-Path $parameters.ReconnectWorkspace ('.catdesk/recovery-evidence/secure-mcp-reconnect-'+$digest+'.result.json')
            $receipt=[IO.File]::ReadAllText($receiptPath)|ConvertFrom-Json -ErrorAction Stop
            Need ($receipt.state -ceq $result.state -and $receipt.identityDigest -ceq $digest -and $receipt.originalOwnerExitVerified -is [bool] -and $receipt.originalOwnerExitVerified -and $receipt.replayAllowed -is [bool] -and !$receipt.replayAllowed) 'OWNER_CONTROLLER_RECEIPT_UNPROVEN_NO_RETRY'
            $process=Get-Process -Id $receipt.replacementOwner.pid -ErrorAction Stop
            $created=[DateTimeOffset]::Parse($receipt.replacementOwner.createdUtc).UtcDateTime
            Initialize-SecureMcpRetainedOwnerType
            $instance=[CatDesk.SecureMcp.RetainedOwnerV1]::Pin($process,$process.Id,$created.Ticks,$parameters.TunnelClientPath)
            Need (!$instance.VerifyExit()) 'REPLACEMENT_EXITED_AFTER_TASK_NO_RETRY'
        }
    }catch{
        $result=[pscustomobject]@{state=(Get-OwnerErrorCode $_);taskStartRequested=$taskStartRequested;stopInvoked=$null;connectInvoked=$null;replayAllowed=$false;webDiscoveryVerified=$false}
    }finally{
        # Never force-stop a running/unknown action or unregister a foreign task.
        if($taskOwned){
            try{
                $current=Get-ExactOwnerTask $packet.taskName
                if((Task-Matches $current $sid $packet.hostPath $argumentLine $package) -and [string]$current.State -ceq 'Ready'){
                    Unregister-ScheduledTask -InputObject $current -Confirm:$false -ErrorAction Stop
                    Need ($null -eq (Get-ExactOwnerTask $packet.taskName)) 'OWNER_TASK_REMOVAL_UNPROVEN'
                    $cleanup='EXACT_READY_TASK_REMOVED'
                }else{$cleanup='TASK_PRESERVED_STATE_OR_IDENTITY_UNPROVEN'}
            }catch{$cleanup='TASK_CLEANUP_UNPROVEN_NO_RETRY'}
        }
        Write-CatDeskDurableBytes (Join-Path $ownerDirectory 'cleanup.private.json') ([Text.Encoding]::UTF8.GetBytes((@{observedUtc=[DateTimeOffset]::UtcNow.ToString('o');state=$cleanup;stopScheduledTaskCalls=0;replayAllowed=$false}|ConvertTo-Json -Compress)))
    }
    try{
        if($null -ne $instance){
            Need ($cleanup -ceq 'EXACT_READY_TASK_REMOVED') 'OWNER_TASK_CLEANUP_REQUIRED_NO_RETRY'
            Start-Sleep -Milliseconds 500
            Need (!$instance.VerifyExit()) 'REPLACEMENT_EXITED_AFTER_TASK_REMOVAL_NO_RETRY'
            $result|Add-Member -NotePropertyName launcherTaskCompletionAndRemovalVerified -NotePropertyValue $true
            $result|Add-Member -NotePropertyName replacementObservedAliveAfterTaskRemoval -NotePropertyValue $true
        }
    }catch{
        $result=[pscustomobject]@{state=(Get-OwnerErrorCode $_);taskStartRequested=$taskStartRequested;stopInvoked=$null;connectInvoked=$null;replayAllowed=$false;webDiscoveryVerified=$false}
    }finally{
        if($null -ne $instance){$instance.Dispose()}
        if($null -ne $process){$process.Dispose()}
    }
    $result|Add-Member -NotePropertyName launcherCleanupState -NotePropertyValue $cleanup
    Write-CatDeskDurableBytes (Join-Path $ownerDirectory 'final.private.json') ([Text.Encoding]::UTF8.GetBytes(($result|ConvertTo-Json -Depth 6 -Compress)))
    $result|ConvertTo-Json -Depth 6 -Compress
}finally{foreach($pin in $pins){$pin.Dispose()}}
