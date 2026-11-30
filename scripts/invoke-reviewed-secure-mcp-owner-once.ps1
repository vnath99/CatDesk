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
function Read-OwnerEvidence([string]$Path){
    Need ([IO.File]::Exists($Path)) 'OWNER_DEMAND_RECORDS_REQUIRED'
    $item=Get-Item -LiteralPath $Path -Force
    Need (!($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) 'OWNER_DEMAND_RECORD_IDENTITY_UNPROVEN'
    $pin=[IO.File]::Open($Path,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::Read)
    $pins.Add($pin)
    $hash=(Get-FileHash -InputStream $pin).Hash.ToLowerInvariant();$pin.Position=0
    $reader=[IO.StreamReader]::new($pin,[Text.Encoding]::UTF8,$true,4096,$true)
    try{$value=ConvertFrom-CatDeskLiteralJson ($reader.ReadToEnd())}finally{$reader.Dispose()}
    [pscustomobject]@{value=$value;sha256=$hash}
}
function Get-OwnerDefinitionDigest([string]$Name,[string]$Sid,[string]$HostPath,[string]$Arguments,[string]$Directory){
    $bytes=[Text.Encoding]::UTF8.GetBytes(([ordered]@{taskName=$Name;sid=$Sid;host=$HostPath;arguments=$Arguments;directory=$Directory;runLevel=0;logonType=3;triggers=0;maximumSeconds=180;multipleInstances=2}|ConvertTo-Json -Compress))
    [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes)).ToLowerInvariant()
}
function Assert-OwnerDemandRecords([string]$Directory,[string]$PacketHash,[string]$TaskName,[string]$DefinitionDigest){
    $intent=Read-OwnerEvidence (Join-Path $Directory 'intent.private.json')
    $start=Read-OwnerEvidence (Join-Path $Directory 'start-requested.private.json')
    Need ($intent.value.scope -ceq 'EXACT_ONE_DEMAND_OWNER_INTENT' -and
        $intent.value.packetSha256 -ceq $PacketHash -and $intent.value.taskName -ceq $TaskName -and
        $intent.value.taskDefinitionSha256 -ceq $DefinitionDigest -and
        $intent.value.replayAllowed -is [bool] -and !$intent.value.replayAllowed -and
        ($intent.value.coordinatorPid -is [long] -or $intent.value.coordinatorPid -is [int])) 'OWNER_PARENT_INTENT_UNPROVEN'
    # Keep numeric type and all identity predicates separate from -or precedence.
    Need ([long]$intent.value.coordinatorPid -gt 0 -and
        $start.value.packetSha256 -ceq $PacketHash -and $start.value.taskName -ceq $TaskName -and
        $start.value.taskDefinitionSha256 -ceq $DefinitionDigest -and $start.value.intentSha256 -ceq $intent.sha256 -and
        ($start.value.startInvocations -is [long] -or $start.value.startInvocations -is [int])) 'OWNER_DEMAND_START_UNPROVEN'
    Need ([long]$start.value.startInvocations -eq 1 -and $start.value.replayAllowed -is [bool] -and !$start.value.replayAllowed) 'OWNER_DEMAND_START_UNPROVEN'
    [pscustomobject]@{intent=$intent;start=$start}
}
function Get-OwnerEngineRelationship([int]$Engine,[int]$Owner,[int]$Parent){
    Need ($Engine -gt 0 -and $Owner -gt 0 -and $Parent -gt 0 -and $Owner -ne $Parent) 'OWNER_TASK_ENGINE_IDENTITY_UNPROVEN'
    if($Engine -eq $Owner){return 'OWNER_PROCESS'}
    if($Engine -eq $Parent){return 'DIRECT_PARENT'}
    throw 'OWNER_TASK_ENGINE_IDENTITY_UNPROVEN'
}
function Find-ExactOwnerRunningTask($Candidates,[string]$Name,[string]$Path){
    $matches=@($Candidates|Where-Object{$null -ne $_ -and $_.Name -ceq $Name -and $_.Path -ceq $Path})
    Need ($matches.Count -eq 1) 'OWNER_TASK_INSTANCE_COUNT_UNPROVEN'
    return $matches[0]
}
function Get-OwnerCurrentJobObservation {
    if(-not ('CatDesk.SecureMcp.OwnerJobReadOnlyV1' -as [type])){
        Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
namespace CatDesk.SecureMcp {
 public static class OwnerJobReadOnlyV1 {
  [StructLayout(LayoutKind.Sequential)] struct Basic { public long processTime,jobTime;public uint flags;public UIntPtr min,max;public uint active;public UIntPtr affinity;public uint priority,scheduling; }
  [StructLayout(LayoutKind.Sequential)] struct Io { public ulong readOps,writeOps,otherOps,readBytes,writeBytes,otherBytes; }
  [StructLayout(LayoutKind.Sequential)] struct Extended { public Basic basic;public Io io;public UIntPtr processMemory,jobMemory,peakProcessMemory,peakJobMemory; }
  [DllImport("kernel32.dll")] static extern IntPtr GetCurrentProcess();
  [DllImport("kernel32.dll",SetLastError=true)] static extern bool IsProcessInJob(IntPtr process,IntPtr job,out bool contained);
  [DllImport("kernel32.dll",SetLastError=true)] static extern bool QueryInformationJobObject(IntPtr job,int kind,IntPtr data,uint length,out uint returned);
  public static object Read() {
   bool contained;bool membership=IsProcessInJob(GetCurrentProcess(),IntPtr.Zero,out contained);
   int memberError=membership?0:Marshal.GetLastWin32Error();
   int size=Marshal.SizeOf(typeof(Extended));IntPtr buffer=Marshal.AllocHGlobal(size);
   try {
    uint returned;bool limits=membership&&contained&&QueryInformationJobObject(IntPtr.Zero,9,buffer,(uint)size,out returned);
    int limitError=limits?0:Marshal.GetLastWin32Error();uint flags=limits?((Extended)Marshal.PtrToStructure(buffer,typeof(Extended))).basic.flags:0;
    uint uiReturned;bool ui=membership&&contained&&QueryInformationJobObject(IntPtr.Zero,4,buffer,4,out uiReturned);int uiError=ui?0:Marshal.GetLastWin32Error();uint uiFlags=ui?(uint)Marshal.ReadInt32(buffer):0;
    return new { scope="CURRENT_PROCESS_IMMEDIATE_JOB_ONLY_OUTER_CHAIN_NOT_PROVEN",membershipQuerySucceeded=membership,membershipWin32Error=memberError,inJob=contained,limitsQuerySucceeded=limits,limitsWin32Error=limitError,structureBytes=size,limitFlags=flags,killOnJobClose=limits&&(flags&0x2000)!=0,breakawayAllowed=limits&&(flags&0x800)!=0,silentBreakawayAllowed=limits&&(flags&0x1000)!=0,uiQuerySucceeded=ui,uiWin32Error=uiError,uiRestrictions=uiFlags,processOrJobActions=0 };
   } finally { Marshal.FreeHGlobal(buffer); }
  }
 }
}
"@
    }
    [CatDesk.SecureMcp.OwnerJobReadOnlyV1]::Read()
}
function Assert-OwnerControllerFacts($Result){
    $allowed=@('state','controllerEntered','executionAttempted','independentHostVerified','stopInvoked','connectInvoked','replayAllowed','webDiscoveryVerified')
    Need (@($Result.PSObject.Properties).Count -eq $allowed.Count -and
        @($Result.PSObject.Properties.Name|Where-Object{$_ -cnotin $allowed}).Count -eq 0) 'OWNER_CONTROLLER_RESULT_SCHEMA_INVALID'
    Need ($Result.state -cmatch '\A(?:OWNER_|SECURE_MCP_RECONNECT_)[A-Z0-9_]{1,100}\z' -and
        $Result.controllerEntered -is [bool] -and $Result.replayAllowed -is [bool] -and !$Result.replayAllowed -and
        $Result.webDiscoveryVerified -is [bool] -and !$Result.webDiscoveryVerified) 'OWNER_CONTROLLER_RESULT_INVALID'
    foreach($name in @('executionAttempted','independentHostVerified','stopInvoked','connectInvoked')){
        Need ($null -eq $Result.$name -or $Result.$name -is [bool]) 'OWNER_CONTROLLER_EFFECT_TYPE_INVALID'
    }
    if($Result.state -ceq 'OWNER_INDEPENDENT_HOST_QUALIFIED'){
        Need (!$Result.controllerEntered -and $Result.executionAttempted -is [bool] -and !$Result.executionAttempted -and
            $Result.independentHostVerified -is [bool] -and $Result.independentHostVerified -and
            $Result.stopInvoked -is [bool] -and !$Result.stopInvoked -and
            $Result.connectInvoked -is [bool] -and !$Result.connectInvoked) 'OWNER_INERT_QUALIFICATION_FACTS_INVALID'
    }
    if($Result.state -cin @('SECURE_MCP_RECONNECT_REPLACEMENT_READY','SECURE_MCP_RECONNECT_EXISTING_RUNTIME_READY','SECURE_MCP_RECONNECT_RECOVERED_RUNTIME_READY')){
        Need ($Result.controllerEntered -and $Result.executionAttempted -is [bool] -and $Result.executionAttempted -and
            $Result.independentHostVerified -is [bool] -and $Result.independentHostVerified -and
            $Result.stopInvoked -is [bool] -and $Result.connectInvoked -is [bool]) 'OWNER_CONTROLLER_READY_FACTS_UNPROVEN'
        $replacement=$Result.state -ceq 'SECURE_MCP_RECONNECT_REPLACEMENT_READY'
        Need ($Result.stopInvoked -eq $replacement -and $Result.connectInvoked -eq ($Result.state -cne 'SECURE_MCP_RECONNECT_EXISTING_RUNTIME_READY')) 'OWNER_CONTROLLER_READY_FACTS_UNPROVEN'
    }
}
function Get-OwnerFinalState($Facts,[string]$Cleanup,[string]$Failure){
    if($Cleanup -cne 'EXACT_READY_TASK_REMOVED'){return 'OWNER_ADAPTER_SETTLEMENT_UNPROVEN_NO_RETRY'}
    if(![string]::IsNullOrEmpty($Failure)){return $Failure}
    if($null -eq $Facts){return 'OWNER_ADAPTER_RESULT_UNPROVEN_NO_RETRY'}
    Assert-OwnerControllerFacts $Facts
    if($Facts.state -ceq 'OWNER_INDEPENDENT_HOST_QUALIFIED'){return 'OWNER_ADAPTER_QUALIFICATION_COMPLETE'}
    if($Facts.state -cin @('SECURE_MCP_RECONNECT_REPLACEMENT_READY','SECURE_MCP_RECONNECT_EXISTING_RUNTIME_READY','SECURE_MCP_RECONNECT_RECOVERED_RUNTIME_READY')){return 'OWNER_ADAPTER_COMPLETE'}
    return 'OWNER_ADAPTER_CONTROLLER_REFUSED_NO_RETRY'
}
$pins=[Collections.Generic.List[IO.FileStream]]::new()
$instance=$null;$process=$null
try{
    Need ([IO.Path]::IsPathRooted($PacketPath)) 'ABSOLUTE_OWNER_PACKET_REQUIRED'
    $packetPin=Open-PinnedOwnerFile $PacketPath $PacketSha256;$pins.Add($packetPin)
    $packet=[IO.File]::ReadAllText($PacketPath)|ConvertFrom-Json -DateKind String -ErrorAction Stop
    Need ($packet.purpose -cin @('EXISTING_SAME_ALIAS_RECONNECT_ONCE','QUALIFY_INDEPENDENT_OWNER_ONCE') -and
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
    $manifest=[IO.File]::ReadAllText($manifestPath)|ConvertFrom-Json -DateKind String -ErrorAction Stop
    Need (($manifest.scope -ceq 'INERT_EXACT_REVIEWED_CONTROLLER_PACKAGE_NOT_PRODUCTION_INSTALL' -or
         ($packet.purpose -ceq 'QUALIFY_INDEPENDENT_OWNER_ONCE' -and $manifest.scope -ceq 'INERT_QUALIFICATION_CONTROLLER_PACKAGE_NOT_PRODUCTION_INSTALL')) -and
        $manifest.sourceCommit -ceq $packet.controllerSourceCommit -and $manifest.files.Count -eq 4) 'REVIEWED_CONTROLLER_MANIFEST_REQUIRED'
    $required=@('scripts/setup-secure-mcp.ps1','scripts/start-catdesk-stack.ps1','scripts/catdesk-release-recovery.ps1','scripts/query-catdesk-windows-inventory.ps1')
    foreach($relative in $required){
        $entry=@($manifest.files|Where-Object{$_.path -ceq $relative})
        Need ($entry.Count -eq 1) 'REVIEWED_CONTROLLER_FILE_SET_INVALID'
        $pins.Add((Open-PinnedOwnerFile (Join-Path (Join-Path $package 'controller') $relative) $entry[0].sha256))
    }
    $parametersPath=Join-Path $package 'reconnect-parameters.private.json'
    $pins.Add((Open-PinnedOwnerFile $parametersPath $manifest.parametersSha256))
    $parameters=@{};([IO.File]::ReadAllText($parametersPath)|ConvertFrom-Json -DateKind String).PSObject.Properties|ForEach-Object{$parameters[$_.Name]=$_.Value}
    Need ($parameters.Mode -ceq 'reconnect' -and $parameters.ForwardLocalMcpBearer -is [bool] -and
        $parameters.ForwardLocalMcpBearer -and !$parameters.ContainsKey('ExecuteReconnect')) 'OWNER_PARAMETERS_SCOPE_INVALID'
    Need ([IO.Directory]::Exists($packet.nativeStateDirectory)) 'EXISTING_NATIVE_NAMESPACE_REQUIRED'
    $pins.Add((Open-PinnedOwnerFile $packet.hostPath $packet.hostSha256))
    $setup=Join-Path $package 'controller/scripts/setup-secure-mcp.ps1'
    $engine=Join-Path $package 'controller/scripts/start-catdesk-stack.ps1'
    . (Join-Path $package 'controller/scripts/catdesk-release-recovery.ps1')
    $t=$null;$e=$null;$setupAst=[Management.Automation.Language.Parser]::ParseFile($setup,[ref]$t,[ref]$e)
    Need ($e.Count -eq 0) 'FROZEN_CONTROLLER_PARSE_FAILED'
    foreach($name in @('ConvertTo-NativeCommandLineArgument','Get-SecureMcpReconnectIdentityDigest','Initialize-SecureMcpRetainedOwnerType','Assert-SecureMcpFrozenReconnectInvocation','Assert-SecureMcpOwnerInvocationEntry','Test-SecureMcpQualifiedScheduledHost')){
        $node=$setupAst.Find({param($n)$n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -ceq $name}.GetNewClosure(),$true)
        Need ($null -ne $node) 'REVIEWED_OWNER_HELPER_MISSING';. ([scriptblock]::Create($node.Extent.Text))
    }
    $ownerDirectory=Join-Path $package 'owner-attempt'
    $ownerResult=Join-Path $ownerDirectory 'owner-result.private.json'
    if($Mode -ceq 'preflight'){
        [pscustomobject]@{state='REVIEWED_OWNER_PACKET_VALIDATED_NO_TASK';sourceCommit=$manifest.sourceCommit;taskCreated=$false;productionActions=0;persistentExecutorQualified=$false}|ConvertTo-Json -Compress
        return
    }
    $arguments=@('-NoLogo','-NoProfile','-NonInteractive','-WindowStyle','Hidden','-File',$wrapper,'-Mode','owner','-PacketPath',$PacketPath,'-PacketSha256',$PacketSha256)
    $argumentLine=($arguments|ForEach-Object{ConvertTo-NativeCommandLineArgument $_}) -join ' '
    $definitionDigest=Get-OwnerDefinitionDigest $packet.taskName $sid $packet.hostPath $argumentLine $package
    if($Mode -ceq 'owner'){
      try{
        Need ([Diagnostics.Process]::GetCurrentProcess().MainModule.FileName -ceq $packet.hostPath) 'OWNER_HOST_PATH_CHANGED'
        Need ([IO.Directory]::Exists($ownerDirectory)) 'OWNER_ATTEMPT_REQUIRED'
        $demand=Assert-OwnerDemandRecords $ownerDirectory $PacketSha256 $packet.taskName $definitionDigest
        $coordinator=Get-Process -Id ([int]$demand.intent.value.coordinatorPid) -ErrorAction Stop
        try{
            Need ($coordinator.Id -ne $PID -and !$coordinator.HasExited -and
                $coordinator.StartTime.ToUniversalTime().Ticks -eq [DateTimeOffset]::Parse($demand.intent.value.coordinatorCreatedUtc).UtcDateTime.Ticks -and
                $coordinator.MainModule.FileName -ceq $packet.hostPath) 'OWNER_COORDINATOR_IDENTITY_UNPROVEN'
        }finally{$coordinator.Dispose()}
        $task=Get-ExactOwnerTask $packet.taskName
        Need ((Task-Matches $task $sid $packet.hostPath $argumentLine $package) -and [string]$task.State -ceq 'Running') 'OWNER_DEMAND_TASK_NOT_RUNNING'
        $com=@();$instanceGuid=$null;$enginePid=0
        try{
            $service=New-Object -ComObject 'Schedule.Service';$com+=,$service;$service.Connect()
            $folder=$service.GetFolder('\');$com+=,$folder
            $registered=$folder.GetTask($packet.taskName);$com+=,$registered
            # GetRunningTasks(1) explicitly includes the hidden demand task.
            # Read only; project exact name/path before retaining any witness.
            $running=$service.GetRunningTasks(1);$com+=,$running
            Need ($running.Count -le 256) 'OWNER_TASK_INVENTORY_BOUND_EXCEEDED'
            $candidates=@()
            for($index=1;$index -le $running.Count;$index++){
                $candidate=$running.Item($index);$com+=,$candidate;$candidates+=,$candidate
            }
            $matched=@($candidates|Where-Object{$_.Name -ceq $registered.Name -and $_.Path -ceq $registered.Path})
            $observation=[ordered]@{scope='EXACT_HIDDEN_TASK_READONLY_ADMISSION';observedUtc=[DateTimeOffset]::UtcNow.ToString('o');totalRunningCount=[int]$running.Count;exactMatchCount=$matched.Count;registeredNameMatchesPacket=($registered.Name -ceq $packet.taskName);state=$null;engineRelationship=$null}
            if($matched.Count -eq 1){
                $matched[0].Refresh();$observation.state=[int]$matched[0].State
            }
            Write-CatDeskDurableBytes (Join-Path $ownerDirectory 'scheduler-observation.private.json') ([Text.Encoding]::UTF8.GetBytes(($observation|ConvertTo-Json -Compress)))
            Need ($registered.Name -ceq $packet.taskName) 'OWNER_REGISTERED_TASK_NAME_UNPROVEN'
            $active=Find-ExactOwnerRunningTask $candidates $registered.Name $registered.Path
            Need ([int]$active.State -eq 4) 'OWNER_TASK_INSTANCE_STATE_UNPROVEN'
            $instanceGuid=([Guid]::Parse([string]$active.InstanceGuid)).ToString('D');$enginePid=[int]$active.EnginePID
            $own=Get-CimInstance -ClassName Win32_Process -Filter ('ProcessId='+$PID) -ErrorAction Stop
            $engineRelationship=Get-OwnerEngineRelationship $enginePid $PID ([int]$own.ParentProcessId)
        }finally{for($i=$com.Count-1;$i -ge 0;$i--){if([Runtime.InteropServices.Marshal]::IsComObject($com[$i])){[void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($com[$i])}}}
        $entry=[ordered]@{observedUtc=[DateTimeOffset]::UtcNow.ToString('o');pid=$PID;createdUtc=(Get-Process -Id $PID).StartTime.ToUniversalTime().ToString('o');scope='EXACT_FROZEN_OWNER_TASK';packetSha256=$PacketSha256;intentSha256=$demand.intent.sha256;startRequestSha256=$demand.start.sha256;taskDefinitionSha256=$definitionDigest;taskInstanceGuid=$instanceGuid;taskEngineIdentityVerified=$true;engineRelationship=$engineRelationship;enginePid=$enginePid}
        Write-CatDeskDurableBytes (Join-Path $ownerDirectory 'owner-entry.private.json') ([Text.Encoding]::UTF8.GetBytes(($entry|ConvertTo-Json -Compress)))
      }catch{
        $code=Get-OwnerErrorCode $_
        if([IO.Directory]::Exists($ownerDirectory)){
            $diagnostic=[ordered]@{state=$code;packetSha256=$PacketSha256;scope='THIS_OWNER_ADMISSION_ONLY_NOT_PRIOR_ATTEMPTS';controllerEntered=$false;stopInvoked=$false;connectInvoked=$false;replayAllowed=$false}
            Write-CatDeskDurableBytes (Join-Path $ownerDirectory 'admission-refusal.private.json') ([Text.Encoding]::UTF8.GetBytes(($diagnostic|ConvertTo-Json -Compress)))
        }
        throw $code
      }
        $saved=@{};$controllerEntered=$false;$hostVerified=$false
        try{
            $bootstrap=New-Module -ArgumentList $engine,$parameters.ReconnectWorkspace,$parameters.ConfigPath -ScriptBlock {
                param($path,$root,$config);. $path -Workspace $root -ConfigPath $config
                Export-ModuleMember -Function Test-IndependentBackendHandoffHost
            }
            $independent=& $bootstrap.ExportedCommands['Test-IndependentBackendHandoffHost']
            if(!$independent -and $packet.purpose -ceq 'QUALIFY_INDEPENDENT_OWNER_ONCE'){
                $job=Get-OwnerCurrentJobObservation
                Write-CatDeskDurableBytes (Join-Path $ownerDirectory 'job-observation.private.json') ([Text.Encoding]::UTF8.GetBytes(($job|ConvertTo-Json -Compress)))
            }
            if(!$independent -and $packet.PSObject.Properties.Name -ccontains 'ownedTaskLifetimeReceiptSha256'){
                $purpose=if($packet.purpose -ceq 'QUALIFY_INDEPENDENT_OWNER_ONCE'){'Qualification'}else{'Reconnect'}
                $invocation=$parameters.Clone()
                $invocation['ExecuteReconnect']=$true;$invocation['ScheduledOwnerPacketPath']=$PacketPath;$invocation['ScheduledOwnerPacketSha256']=$PacketSha256
                if(!$invocation.ContainsKey('RuntimeCommandTimeoutSeconds')){$invocation['RuntimeCommandTimeoutSeconds']=15}
                if(!$invocation.ContainsKey('LegacyDirectManaged')){$invocation['LegacyDirectManaged']=$false}
                $scheduled=Test-SecureMcpQualifiedScheduledHost -PacketPath $PacketPath -PacketSha256 $PacketSha256 -ControllerPath $setup -RequiredPurpose $purpose -ActualInvocation $invocation
                Write-CatDeskDurableBytes (Join-Path $ownerDirectory 'scheduled-host-proof.private.json') ([Text.Encoding]::UTF8.GetBytes(($scheduled|ConvertTo-Json -Compress)))
                $independent=$scheduled.Verified -is [bool] -and $scheduled.Verified
                if($purpose -ceq 'Reconnect'){$independent=$independent -and $scheduled.ReconnectEligible -is [bool] -and $scheduled.ReconnectEligible}
            }
            Need $independent 'SECURE_MCP_RECONNECT_INDEPENDENT_HOST_REQUIRED'
            $hostVerified=$true
            if($packet.purpose -ceq 'QUALIFY_INDEPENDENT_OWNER_ONCE'){
                # Actual task/host/cleanup qualification only. Do not read user
                # credentials, run the controller, stop or connect any runtime.
                $result=[pscustomobject]@{state='OWNER_INDEPENDENT_HOST_QUALIFIED';controllerEntered=$false;executionAttempted=$false;independentHostVerified=$true;stopInvoked=$false;connectInvoked=$false;replayAllowed=$false;webDiscoveryVerified=$false}
            }else{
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
            $parameters['ScheduledOwnerPacketPath']=$PacketPath;$parameters['ScheduledOwnerPacketSha256']=$PacketSha256
            $parameters['ExecuteReconnect']=$true;$controllerEntered=$true
            $raw=@(& $setup @parameters)
            $captured=[Text.Encoding]::UTF8.GetBytes([string]::Join([Environment]::NewLine,[string[]]$raw))
            Need ($captured.Length -le 1048576) 'OWNER_CONTROLLER_OUTPUT_LIMIT_NO_RETRY'
            Write-CatDeskDurableBytes (Join-Path $ownerDirectory 'controller-output.private.json') $captured
            $original=ConvertFrom-CatDeskLiteralJson ([Text.Encoding]::UTF8.GetString($captured))
            $names=@('mode','state','scope','executionAttempted','independentHostVerified','stopInvoked','connectInvoked','replayAllowed','webDiscoveryVerified')
            Need (@($original.PSObject.Properties).Count -eq $names.Count -and
                @($original.PSObject.Properties.Name|Where-Object{$_ -cnotin $names}).Count -eq 0 -and
                $original.mode -ceq 'reconnect' -and $original.scope -ceq 'GUARDED_SAME_ALIAS_EXECUTION') 'OWNER_CONTROLLER_RESULT_SCHEMA_INVALID'
            $result=[pscustomobject]@{state=$original.state;controllerEntered=$true;executionAttempted=$original.executionAttempted;independentHostVerified=$original.independentHostVerified;stopInvoked=$original.stopInvoked;connectInvoked=$original.connectInvoked;replayAllowed=$original.replayAllowed;webDiscoveryVerified=$original.webDiscoveryVerified}
            Assert-OwnerControllerFacts $result
            }
        }catch{
            $code=$_.Exception.GetBaseException().Message
            if($code -cnotmatch '\A(?:OWNER_|SECURE_MCP_RECONNECT_)[A-Z0-9_]{1,100}\z'){$code='OWNER_CONTROLLER_REFUSED_NO_RETRY'}
            $effects=if($controllerEntered){$null}else{$false}
            $result=[pscustomobject]@{state=$code;controllerEntered=$controllerEntered;executionAttempted=$effects;independentHostVerified=$hostVerified;stopInvoked=$effects;connectInvoked=$effects;replayAllowed=$false;webDiscoveryVerified=$false}
        }finally{foreach($name in $saved.Keys){[Environment]::SetEnvironmentVariable($name,$saved[$name],'Process')}}
        Assert-OwnerControllerFacts $result
        $entryHash=(Get-FileHash -LiteralPath (Join-Path $ownerDirectory 'owner-entry.private.json')).Hash.ToLowerInvariant()
        $envelope=[ordered]@{schemaVersion=1;packetSha256=$PacketSha256;intentSha256=$demand.intent.sha256;startRequestSha256=$demand.start.sha256;taskDefinitionSha256=$definitionDigest;ownerEntrySha256=$entryHash;controllerResult=$result;replayAllowed=$false;webDiscoveryVerified=$false}
        Write-CatDeskDurableBytes $ownerResult ([Text.Encoding]::UTF8.GetBytes(($envelope|ConvertTo-Json -Depth 6 -Compress)))
        return
    }
    Need (!(Test-Path -LiteralPath $ownerDirectory)) 'OWNER_ATTEMPT_EXISTS_NO_RETRY'
    Need ($null -eq (Get-ExactOwnerTask $packet.taskName)) 'OWNER_TASK_ALREADY_EXISTS'
    [void][IO.Directory]::CreateDirectory($ownerDirectory)
    $intent=[ordered]@{scope='EXACT_ONE_DEMAND_OWNER_INTENT';packetSha256=$PacketSha256;taskName=$packet.taskName;taskDefinitionSha256=$definitionDigest;coordinatorPid=$PID;coordinatorCreatedUtc=(Get-Process -Id $PID).StartTime.ToUniversalTime().ToString('o');createdUtc=[DateTimeOffset]::UtcNow.ToString('o');replayAllowed=$false}
    $intentPath=Join-Path $ownerDirectory 'intent.private.json'
    Write-CatDeskDurableBytes $intentPath ([Text.Encoding]::UTF8.GetBytes(($intent|ConvertTo-Json -Compress)))
    $intentHash=(Get-FileHash -LiteralPath $intentPath).Hash.ToLowerInvariant()
    $taskOwned=$false;$taskStartRequested=$false;$instance=$null;$process=$null;$result=$null;$cleanup='NOT_CREATED';$failure=$null;$taskComplete=$false;$replacementObserved=$false
    try{
        $action=New-ScheduledTaskAction -Execute $packet.hostPath -Argument $argumentLine -WorkingDirectory $package
        $principal=New-ScheduledTaskPrincipal -UserId $sid -LogonType Interactive -RunLevel Limited
        $settings=New-ScheduledTaskSettingsSet -ExecutionTimeLimit (New-TimeSpan -Seconds 180) -MultipleInstances IgnoreNew -Hidden -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
        Register-ScheduledTask -TaskPath '\' -TaskName $packet.taskName -Action $action -Principal $principal -Settings $settings | Out-Null
        $task=Get-ExactOwnerTask $packet.taskName
        Need (Task-Matches $task $sid $packet.hostPath $argumentLine $package) 'OWNER_TASK_DEFINITION_UNPROVEN'
        $taskOwned=$true
        $requestedUtc=[DateTime]::UtcNow
        Write-CatDeskDurableBytes (Join-Path $ownerDirectory 'start-requested.private.json') ([Text.Encoding]::UTF8.GetBytes((@{observedUtc=[DateTimeOffset]::UtcNow.ToString('o');packetSha256=$PacketSha256;taskName=$packet.taskName;taskDefinitionSha256=$definitionDigest;intentSha256=$intentHash;startInvocations=1;replayAllowed=$false}|ConvertTo-Json -Compress)))
        $taskStartRequested=$true
        Start-ScheduledTask -InputObject $task -ErrorAction Stop
        $clock=[Diagnostics.Stopwatch]::StartNew()
        do{
            Start-Sleep -Milliseconds 500
            $task=Get-ExactOwnerTask $packet.taskName
            Need (Task-Matches $task $sid $packet.hostPath $argumentLine $package) 'OWNER_TASK_CHANGED_NO_RETRY'
            if([string]$task.State -ceq 'Ready'){
                if(Test-Path -LiteralPath $ownerResult){break}
                $info=Get-ScheduledTaskInfo -InputObject $task -ErrorAction Stop
                if($info.LastRunTime.ToUniversalTime() -ge $requestedUtc.AddSeconds(-1) -and [long]$info.LastTaskResult -ne 0){
                    Write-CatDeskDurableBytes (Join-Path $ownerDirectory 'task-exit.private.json') ([Text.Encoding]::UTF8.GetBytes((@{lastTaskResult=[long]$info.LastTaskResult;lastRunUtc=$info.LastRunTime.ToUniversalTime().ToString('o');replayAllowed=$false}|ConvertTo-Json -Compress)))
                    $refusalPath=Join-Path $ownerDirectory 'admission-refusal.private.json'
                    if(Test-Path -LiteralPath $refusalPath){
                        $refusal=Read-OwnerEvidence $refusalPath
                        Need ($refusal.value.packetSha256 -ceq $PacketSha256 -and $refusal.value.scope -ceq 'THIS_OWNER_ADMISSION_ONLY_NOT_PRIOR_ATTEMPTS' -and
                            $refusal.value.controllerEntered -is [bool] -and !$refusal.value.controllerEntered -and
                            $refusal.value.stopInvoked -is [bool] -and !$refusal.value.stopInvoked -and
                            $refusal.value.connectInvoked -is [bool] -and !$refusal.value.connectInvoked -and
                            $refusal.value.replayAllowed -is [bool] -and !$refusal.value.replayAllowed -and
                            $refusal.value.state -cmatch '\AOWNER_[A-Z0-9_]{1,100}\z') 'OWNER_ADMISSION_DIAGNOSTIC_UNPROVEN'
                        throw $refusal.value.state
                    }
                    throw 'OWNER_TASK_EXIT_WITHOUT_RECEIPT_NO_RETRY'
                }
            }
        }while($clock.Elapsed.TotalSeconds -lt 210)
        Need ([string]$task.State -ceq 'Ready' -and (Test-Path -LiteralPath $ownerResult)) 'OWNER_TASK_OUTCOME_UNPROVEN_NO_RETRY'
        $info=Get-ScheduledTaskInfo -InputObject $task -ErrorAction Stop
        Need ([long]$info.LastTaskResult -eq 0) 'OWNER_TASK_EXIT_UNPROVEN_NO_RETRY'
        $taskComplete=$true
        $demand=Assert-OwnerDemandRecords $ownerDirectory $PacketSha256 $packet.taskName $definitionDigest
        $entry=Read-OwnerEvidence (Join-Path $ownerDirectory 'owner-entry.private.json')
        $envelope=Read-OwnerEvidence $ownerResult
        $names=@('schemaVersion','packetSha256','intentSha256','startRequestSha256','taskDefinitionSha256','ownerEntrySha256','controllerResult','replayAllowed','webDiscoveryVerified')
        Need (@($envelope.value.PSObject.Properties).Count -eq $names.Count -and
            @($envelope.value.PSObject.Properties.Name|Where-Object{$_ -cnotin $names}).Count -eq 0 -and
            $envelope.value.schemaVersion -eq 1 -and $envelope.value.packetSha256 -ceq $PacketSha256 -and
            $envelope.value.intentSha256 -ceq $demand.intent.sha256 -and $envelope.value.startRequestSha256 -ceq $demand.start.sha256 -and
            $envelope.value.taskDefinitionSha256 -ceq $definitionDigest -and $envelope.value.ownerEntrySha256 -ceq $entry.sha256 -and
            $envelope.value.replayAllowed -is [bool] -and !$envelope.value.replayAllowed -and
            $envelope.value.webDiscoveryVerified -is [bool] -and !$envelope.value.webDiscoveryVerified) 'OWNER_RESULT_ATTRIBUTION_UNPROVEN'
        Need ($entry.value.packetSha256 -ceq $PacketSha256 -and $entry.value.scope -ceq 'EXACT_FROZEN_OWNER_TASK' -and
            $entry.value.intentSha256 -ceq $demand.intent.sha256 -and $entry.value.startRequestSha256 -ceq $demand.start.sha256 -and
            $entry.value.taskDefinitionSha256 -ceq $definitionDigest -and
            $entry.value.taskEngineIdentityVerified -is [bool] -and $entry.value.taskEngineIdentityVerified -and
            $entry.value.engineRelationship -cin @('OWNER_PROCESS','DIRECT_PARENT') -and
            [Guid]::Parse($entry.value.taskInstanceGuid) -ne [Guid]::Empty) 'OWNER_ENTRY_IDENTITY_UNPROVEN'
        $result=$envelope.value.controllerResult
        Assert-OwnerControllerFacts $result
        if($result.state -cin @('SECURE_MCP_RECONNECT_REPLACEMENT_READY','SECURE_MCP_RECONNECT_RECOVERED_RUNTIME_READY')){
            $digest=Get-SecureMcpReconnectIdentityDigest $parameters.RuntimeAlias $parameters.TunnelId $parameters.ExpectedRuntimeOwnerPid $parameters.ExpectedRuntimeOwnerCreatedUtc
            $recovering=$parameters.ContainsKey('RecoverStoppedSameAlias') -and $parameters['RecoverStoppedSameAlias'] -is [bool] -and $parameters['RecoverStoppedSameAlias']
            Need (($result.state -ceq 'SECURE_MCP_RECONNECT_RECOVERED_RUNTIME_READY') -eq $recovering) 'OWNER_RECOVERY_SCOPE_UNPROVEN'
            $receiptSuffix=if($recovering){'.recovery.result.json'}else{'.result.json'}
            $receiptPath=Join-Path $parameters.ReconnectWorkspace ('.catdesk/recovery-evidence/secure-mcp-reconnect-'+$digest+$receiptSuffix)
            $receipt=ConvertFrom-CatDeskLiteralJson ([IO.File]::ReadAllText($receiptPath))
            Need ($receipt.state -ceq $result.state -and $receipt.identityDigest -ceq $digest -and $receipt.connectInvoked -is [bool] -and $receipt.connectInvoked -and $receipt.webDiscoveryVerified -is [bool] -and !$receipt.webDiscoveryVerified -and $receipt.originalOwnerExitVerified -is [bool] -and $receipt.originalOwnerExitVerified -and $receipt.replayAllowed -is [bool] -and !$receipt.replayAllowed) 'OWNER_CONTROLLER_RECEIPT_UNPROVEN_NO_RETRY'
            if($recovering){
                Need ($receipt.priorResultSha256 -ceq $parameters.ExpectedReconnectResultSha256 -and
                    $receipt.originalOutcomePreserved -is [bool] -and $receipt.originalOutcomePreserved -and
                    $receipt.stopInvoked -is [bool] -and !$receipt.stopInvoked) 'OWNER_RECOVERY_RECEIPT_UNPROVEN'
            }
            $process=Get-Process -Id $receipt.replacementOwner.pid -ErrorAction Stop
            $created=[DateTimeOffset]::Parse($receipt.replacementOwner.createdUtc).UtcDateTime
            Initialize-SecureMcpRetainedOwnerType
            $instance=[CatDesk.SecureMcp.RetainedOwnerV1]::Pin($process,$process.Id,$created.Ticks,$parameters.TunnelClientPath)
            Need (!$instance.VerifyExit()) 'REPLACEMENT_EXITED_AFTER_TASK_NO_RETRY'
        }
    }catch{
        $failure=Get-OwnerErrorCode $_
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
            $replacementObserved=$true
        }
    }catch{
        $failure=Get-OwnerErrorCode $_
    }
    $final=[ordered]@{state=(Get-OwnerFinalState $result $cleanup $failure);controllerResult=$result;taskStartRequested=$taskStartRequested;scheduledTaskCompletionVerified=$taskComplete;replacementObservedAliveAfterTaskRemoval=$replacementObserved;launcherCleanupState=$cleanup;replayAllowed=$false;webDiscoveryVerified=$false;persistentServingQualified=$false}
    Write-CatDeskDurableBytes (Join-Path $ownerDirectory 'final.private.json') ([Text.Encoding]::UTF8.GetBytes(($final|ConvertTo-Json -Depth 6 -Compress)))
    $final|ConvertTo-Json -Depth 6 -Compress
}finally{
    # Covers task cleanup and every evidence/final publication failure.
    try{if($null -ne $instance){$instance.Dispose()}}
    finally{
        try{if($null -ne $process){$process.Dispose()}}
        finally{foreach($pin in $pins){$pin.Dispose()}}
    }
}
