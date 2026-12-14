# Additive passive diagnostic library for catdesk.ps1. No startup, repair,
# authentication command, MCP POST, browser inspection or report-file writer.

function Get-DoctorProperty($Value, [string]$Name, $Default = $null) {
    if ($null -eq $Value) { return $Default }
    if ($Value -is [Collections.IDictionary]) {
        if ($Value.Contains($Name)) { return $Value[$Name] }
    } elseif ($Value.PSObject.Properties[$Name]) { return $Value.$Name }
    return $Default
}

function Assert-DoctorLocalPath([string]$Path) {
    if($Path -notmatch '\A[A-Za-z]:[\\/]' -or $Path.Length -gt 4096){throw 'DOCTOR_LOCAL_PATH_REQUIRED'}
    $full=[IO.Path]::GetFullPath($Path);$volume=[IO.Path]::GetPathRoot($full)
    if($full.Substring($volume.Length).Contains(':') -or ([IO.DriveInfo]::new($volume)).DriveType -notin @([IO.DriveType]::Fixed,[IO.DriveType]::Removable)){throw 'DOCTOR_LOCAL_PATH_REQUIRED'}
    # Check ancestors before touching descendants so a junction cannot turn a
    # local metadata read into a remote share/authentication request.
    $cursor=$volume
    foreach($component in ($full.Substring($volume.Length) -split '[\\/]')){
        if(-not $component){continue};$cursor=Join-Path $cursor $component
        try{$entry=Get-Item -LiteralPath $cursor -Force -ErrorAction Stop}
        catch [System.Management.Automation.ItemNotFoundException]{break}
        if(($entry.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0){throw 'DOCTOR_LOCAL_PATH_REQUIRED'}
    }
}

function Test-DoctorWorkspaceSpelling($Path) {
    # Rust canonicalize persists local Windows workspaces with a verbatim drive
    # prefix. Inspect spelling only: do not open another project's directory or
    # interpret a registry row as current filesystem/ownership authority.
    if($Path -isnot [string] -or $Path.Length -gt 4096){return $false}
    $ordinary=$Path
    if($ordinary.StartsWith('\\?\',[StringComparison]::Ordinal)){$ordinary=$ordinary.Substring(4)}
    if($ordinary -notmatch '\A[A-Za-z]:[\\/]' -or $ordinary -match '(?:\A|[\\/])\.\.?(?:[\\/]|\z)'){return $false}
    if($ordinary.IndexOfAny([IO.Path]::GetInvalidPathChars()) -ge 0 -or $ordinary.Substring(2).Contains(':')){return $false}
    try{return [string]::Equals([IO.Path]::GetFullPath($ordinary),$ordinary.Replace('/','\'),[StringComparison]::OrdinalIgnoreCase)}catch{return $false}
}

function Read-DoctorJson([string]$Path, [int]$MaximumBytes = 1048576) {
    Assert-DoctorLocalPath $Path
    $item = Get-Item -LiteralPath $Path -Force -ErrorAction Stop
    if ($item -isnot [IO.FileInfo] -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0 -or $item.Length -gt $MaximumBytes) { throw 'DOCTOR_METADATA_UNAVAILABLE' }
    $stream=[IO.File]::Open($item.FullName,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::ReadWrite)
    try{
        $bytes=New-Object byte[] ($MaximumBytes+1);$count=0
        while($count -le $MaximumBytes){$read=$stream.Read($bytes,$count,$bytes.Length-$count);if($read -eq 0){break};$count+=$read}
        if($count -gt $MaximumBytes){throw 'DOCTOR_METADATA_UNAVAILABLE'}
        $text=[Text.UTF8Encoding]::new($false,$true).GetString($bytes,0,$count).TrimStart([char]0xfeff)
    }finally{$stream.Dispose()}
    return (ConvertFrom-CatDeskLiteralJson $text)
}

function Get-DoctorDefinitions {
    @(
        @('PROCESS_OWNER','CURRENT_OPERATOR','CURRENT_PROCESS','RUN_SUPPORTED_OWNER_DIAGNOSTIC',@('OWNER_NOT_QUALIFIED','OWNER_QUALIFIED')),
        @('RELEASE_PAIR','CANONICAL_RELEASE','target/release/catdesk.exe.sha256','catdesk.ps1 diagnose',@('RELEASE_PAIR_VERIFIED','CANONICAL_BINARY_MISSING','CANONICAL_FINGERPRINT_MISSING','CANONICAL_FINGERPRINT_INVALID','CANONICAL_HASH_MISMATCH','CANONICAL_WORKSPACE_RESOLVE','CANONICAL_IDENTITY_INTERNAL','CANONICAL_IDENTITY')),
        @('RECOVERY_AUTHORITY','RELEASE_MANAGER','.catdesk/release-recovery/current.json','catdesk.ps1 diagnose',@('RECOVERY_AUTHORITY_AVAILABLE','LKG_AUTHORITY_MISSING','LKG_AUTHORITY_AMBIGUOUS_OR_DAMAGED','RECOVERY_RELEASE_AUTHORITY_REQUIRED','RECOVERY_AUTHORITY_UNVERIFIED','RELEASE_LIFECYCLE_BUSY')),
        @('LOCAL_CONFIG','LOCAL_OPERATOR','CONFIGURED_LOCAL_MCP','catdesk.ps1 diagnose',@('LOCAL_CONFIG_READABLE','LOCAL_CONFIG_UNAVAILABLE')),
        @('LOCAL_DAEMON','CANONICAL_DAEMON','BOUNDED_WINDOWS_LISTENER_INVENTORY','catdesk.ps1 diagnose',@('CANONICAL_LISTENER_PRESENT','LOCAL_MCP_LISTENER_MISSING','LOCAL_MCP_LISTENER_IDENTITY_MISMATCH','LOCAL_OWNER_UNVERIFIED')),
        @('LOCAL_HEALTH','CANONICAL_DAEMON','LOCAL_HEALTH_ENDPOINTS','RUN_BOUNDED_LOCAL_HEALTH_TEST',@('LOCAL_HEALTH_NOT_PROBED','LOCAL_HEALTH_READY','LOCAL_HEALTH_FAILED')),
        @('LOCAL_MCP','CANONICAL_DAEMON','LOCAL_MCP_INITIALIZE_AND_CATALOG','catdesk.ps1 diagnose',@('LOCAL_MCP_NOT_PROBED','LOCAL_MCP_READY','LOCAL_MCP_AUTH_REJECTED','LOCAL_MCP_PROTOCOL_UNREADY')),
        @('MCP_AUTH_CONFIGURATION','LOCAL_OPERATOR','STANDARD_MCP_BEARER_ENVIRONMENT','VERIFY_AUTHENTICATED_CATALOG_WITH_EXISTING_OWNER',@('MCP_BEARER_NOT_CONFIGURED','MCP_BEARER_PROCESS_CONFIGURED','MCP_BEARER_USER_PRESENT_PROCESS_UNSET','MCP_BEARER_ENV_CONFLICT','MCP_BEARER_INVALID','MCP_BEARER_CONFIG_UNAVAILABLE')),
        @('PERSISTENT_SUPERVISOR','EXISTING_LIFECYCLE_OWNER','OWNED_AUTOSTART_REGISTRATION_AND_MONITOR_SIGNAL','QUALIFY_EXISTING_SUPERVISOR_RESTART_WITHOUT_STARTING_WAKE',@('SUPERVISOR_POLICY_UNVERIFIED','SUPERVISOR_NOT_REGISTERED','SUPERVISOR_UNREGISTERED_MONITOR_ACTIVE','SUPERVISOR_REGISTERED_MONITOR_STOPPED','SUPERVISOR_MONITOR_SIGNAL_PRESENT','SUPERVISOR_REGISTRATION_CONFLICT','SUPERVISOR_OBSERVER_SCOPE_MISMATCH')),
        @('OFFICIAL_RUNTIME','EXISTING_OFFICIAL_OWNER','CONFIGURED_NATIVE_RUNTIME_PROFILE','RUN_EXISTING_OWNER_READONLY_STATUS',@('RUNTIME_CLIENT_UNAVAILABLE','RUNTIME_OWNER_UNVERIFIED','RUNTIME_OWNER_ABSENT','RUNTIME_PROFILE_ROUTE_MISMATCH','RUNTIME_LOCAL_READY')),
        @('UPSTREAM_CONTROL_PLANE','EXTERNAL_SERVICE','OFFICIAL_OWNER_POLL_OBSERVATION','WAIT_FOR_CHANGED_UPSTREAM_EVIDENCE',@('UPSTREAM_NOT_PROBED','UPSTREAM_RATE_OR_CONNECTOR_UNAVAILABLE','UPSTREAM_READY','UPSTREAM_UNAVAILABLE')),
        @('CONNECTOR','CHATGPT_CONNECTOR','CONNECTOR_RESPONSE_OBSERVATION','WAIT_FOR_CHANGED_CONNECTOR_EVIDENCE',@('CONNECTOR_NOT_PROBED','UPSTREAM_RATE_OR_CONNECTOR_UNAVAILABLE','CONNECTOR_TRANSPORT_NO_HTTP_STATUS','CONNECTOR_TARGET_HTTP_401','CONNECTOR_RESPONSE_VERIFIED','CONNECTOR_TOOL_DISCOVERY_UNVERIFIED','CONNECTOR_TASK_CALL_REPORTED_BLOCKED')),
        @('BROWSER','EXISTING_BROWSER_OWNER','APPROVED_PROFILE_READINESS_OBSERVATION','operator web status',@('BROWSER_NOT_INSPECTED','HOME_EDITOR_MISSING','BROWSER_DRAFT_UNKNOWN','BROWSER_TARGET_MISSING','BROWSER_EXACT_READY','BROWSER_RESPONSE_LOAD_ERROR','BROWSER_AUTH_REQUIRED','BROWSER_OWNER_CLEANUP_UNVERIFIED')),
        @('PROJECT_REGISTRY','PROJECT_REGISTRY','.catdesk/projects/projects.json','operator web status',@('REGISTRY_METADATA_PAIRED','PROJECT_WAKE_TARGET_MISMATCH','PROJECT_WEB_TARGET_UNBOUND','REGISTRY_UNAVAILABLE','REGISTRY_INVALID','WAKE_CONFIG_INVALID')),
        @('WAKE_QUEUE','EXISTING_WAKE_OWNER','WAKE_CONFIG_CONTROL_AND_DELIVERIES','operator web status',@('WAKE_METADATA_OBSERVED','WAKE_METADATA_UNAVAILABLE','WAKE_METADATA_PARTIAL','WAKE_UNKNOWN_OUTCOME')),
        @('CODEX_CLI','CURRENT_USER_CODEX','TRUSTED_CODEX_COMMAND_DISCOVERY','operator codex diagnose --project-id <registered-project>',@('CODEX_PRESENT_AUTH_UNVERIFIED','CODEX_CLI_UNAVAILABLE')),
        @('NATIVE_SESSION','EXISTING_NATIVE_PROJECT_OWNER','PROJECT_OWNER_LEASE_OBSERVATION','operator codex diagnose --project-id <registered-project>',@('WORKER_OWNER_NOT_PROBED','WORKER_GONE','WORKER_OWNER_VERIFIED')),
        @('LOCAL_PROVIDER','LOCAL_MODEL_OWNER','LOCAL_OLLAMA_EXECUTABLE_DISCOVERY','RUN_BOUNDED_LOCAL_PROVIDER_STATUS',@('LOCAL_PROVIDER_NOT_PROBED','LOCAL_PROVIDER_UNAVAILABLE','LOCAL_PROVIDER_READY')),
        @('OBSERVATIONS','CALLER','IMPORTED_ADVISORY_DOCUMENT','SUPPLY_VALID_REDACTED_OBSERVATIONS',@('OBSERVATIONS_NOT_SUPPLIED','OBSERVATIONS_IMPORTED_ADVISORY','OBSERVATIONS_INVALID'))
    )
}

function Test-DoctorIntegerEqual($Value,[long]$Expected) {
    return ($Value -is [int] -or $Value -is [long]) -and $Value -eq $Expected
}

# Reproduce delegated/journal.rs safe_run_segment only for an already checked
# ASCII task ID. Resolve one exact journal, never search old task directories.
function Get-DoctorTaskRunSegment([string]$TaskId) {
    if($TaskId -cnotmatch '\A[A-Za-z0-9_-]{1,128}\z'){throw 'INVALID_TASK_ID'}
    $hash=[bigint]::Parse('14695981039346656037')
    $mask=[bigint]::Parse('18446744073709551615')
    foreach($byte in [Text.Encoding]::ASCII.GetBytes('"'+$TaskId+'"')){
        $hash=(($hash -bxor [bigint]$byte) * [bigint]1099511628211) -band $mask
    }
    return $TaskId.Substring(0,[Math]::Min(48,$TaskId.Length))+'-'+([uint64]$hash).ToString('x16')
}

# The summary is a locator only. No assignment/grant bytes, browser reads or
# inference of task closure. Read a single bounded journal and one distinct
# intent. Aliases of the same intent cannot trigger multiple observations.
function Get-DoctorManualWakeEvidence($TaskRoot,$WakeRoot,$ProjectId,$Record,$Target) {
    $taskId=$Record.taskAssignment.taskId
    $run=Get-DoctorTaskRunSegment $taskId
    $path=Join-Path $TaskRoot ('journal/'+$run+'/tool_calls.json')
    Assert-DoctorLocalPath $path
    try{$null=Get-Item -LiteralPath $path -Force -ErrorAction Stop}
    catch [System.Management.Automation.ItemNotFoundException]{return 'NO_JOURNAL_OBSERVED'}
    $calls=Read-DoctorJson $path 65536
    if($calls -isnot [pscustomobject] -or @($calls.PSObject.Properties).Count -gt 128){return 'JOURNAL_UNVERIFIED'}
    $id=$null
    foreach($entry in $calls.PSObject.Properties){
        $call=$entry.Value
        if(-not (Test-DoctorIntegerEqual $call.schemaVersion 1) -or $call.runId -isnot [string] -or
            $call.runId -cne $taskId -or $call.toolCallId -isnot [string] -or $call.toolCallId -cne $entry.Name -or
            $call.toolName -isnot [string]){return 'JOURNAL_UNVERIFIED'}
        if($call.toolName -cne 'wake.manual_end_turn'){continue}
        if($call.status -isnot [string] -or $call.status -cne 'COMPLETED' -or $call.outcomeSummary -isnot [string] -or
            $call.outcomeSummary -cnotmatch '\Amanual Wake intent (wake-intent-[a-f0-9]{64}) recorded; delivery unverified\z'){
            return 'MANUAL_CALL_UNRESOLVED'
        }
        if($id -and $id -cne $Matches[1]){return 'MULTIPLE_MANUAL_INTENTS'}
        $id=$Matches[1]
    }
    if(-not $id){return 'NO_MANUAL_INTENT_OBSERVED'}
    $deliveryPath=Join-Path $WakeRoot ('deliveries/'+$id+'.json')
    Assert-DoctorLocalPath $deliveryPath
    try{$null=Get-Item -LiteralPath $deliveryPath -Force -ErrorAction Stop}
    catch [System.Management.Automation.ItemNotFoundException]{return 'INTENT_WITHOUT_DELIVERY'}
    $delivery=Read-DoctorJson $deliveryPath 65536
    $event=$delivery.event
    $refs=$event.auditReferences
    $prefix='catdesk.wake.v1:'
    $now=[DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
    if($refs -isnot [array] -or $refs.Count -ne 5 -or @($refs|Where-Object{$_ -isnot [string]}).Count -ne 0 -or
        $refs[0] -cne ($prefix+'purpose:MANUAL_END_TURN') -or $refs[1] -cne ($prefix+'source-event:'+$Record.eventId) -or
        $refs[2] -cnotmatch '\Acatdesk\.wake\.v1:source-turn:([A-Za-z0-9_-]{1,200})\z'){return 'MANUAL_SCOPE_MISMATCH'}
    $turn=$Matches[1]
    $identity='["'+$ProjectId+'","'+$Record.eventId+'","'+$turn+'","MANUAL_END_TURN"]'
    $created=$event.createdUtc
    if($created -isnot [int] -and $created -isnot [long] -or $created -le 0 -or $created -gt $now -or
        $refs[3] -cnotmatch '\Acatdesk\.wake\.v1:priority:(0|[1-9][0-9]{0,2})\z' -or [int]$Matches[1] -gt 255 -or
        $refs[4] -cnotmatch '\Acatdesk\.wake\.v1:expires-utc:([1-9][0-9]{0,11})\z' -or
        [long]$Matches[1] -le $created -or [long]$Matches[1] -gt $created+86400){return 'MANUAL_SCOPE_MISMATCH'}
    $expires=[long]$Matches[1]
    $message="CatDesk manual continuation. Project: $ProjectId Request: $($Record.requestId) Task: $taskId Source event: $($Record.eventId) Source turn: $turn Continue this project's unfinished authorized task using its existing handoff and current grants. Preserve task ownership and reconcile unknown outcomes before further execution."
    if($id -cne ('wake-intent-'+(Get-LifecycleSha256Hex $identity)) -or
        -not (Test-DoctorIntegerEqual $delivery.schemaVersion 1) -or -not (Test-DoctorIntegerEqual $event.schemaVersion 1) -or
        $event.eventId -isnot [string] -or $event.eventId -cne $id -or $event.projectId -isnot [string] -or $event.projectId -cne $ProjectId -or
        $event.eventType -isnot [string] -or $event.eventType -cne 'engineering_attention' -or
        $event.message -isnot [string] -or $event.message -cne $message -or
        $delivery.messageDigest -isnot [string] -or $delivery.messageDigest -cne (Get-LifecycleSha256Hex $message) -or
        -not (Test-DoctorIntegerEqual $event.targetGeneration $Target.generation) -or
        -not (Test-DoctorIntegerEqual $delivery.target.generation $Target.generation) -or
        $delivery.target.url -isnot [string] -or $delivery.target.url -cne $Target.url -or
        $delivery.target.digest -isnot [string] -or $delivery.target.digest -cne $Target.digest -or
        $delivery.phase -isnot [string]){return 'MANUAL_SCOPE_MISMATCH'}
    if($delivery.phase -ceq 'SUBMITTING'){return 'MANUAL_SUBMISSION_UNKNOWN'}
    if($delivery.phase -cne 'SENT'){
        if($delivery.phase -ceq 'ATTENTION' -and $delivery.reason -is [string] -and $delivery.reason -ceq 'QUEUE_EVENT_EXPIRED' -and
            $null -eq $delivery.receipt -and $expires -le $now){return 'MANUAL_EXPIRY_RECORDED'}
        return 'MANUAL_DELIVERY_UNRESOLVED'
    }
    $receipt=$delivery.receipt
    if($null -ne $delivery.reason -or -not (Test-DoctorIntegerEqual $receipt.schemaVersion 1) -or
        $receipt.evidence -isnot [string] -or $receipt.evidence -cne 'EXACT_USER_MESSAGE_APPENDED' -or
        $receipt.messageDigest -isnot [string] -or $receipt.messageDigest -cne $delivery.messageDigest -or
        $receipt.eventId -isnot [string] -or $receipt.eventId -cne $id -or
        -not (Test-DoctorIntegerEqual $receipt.targetGeneration $Target.generation) -or
        $receipt.targetDigest -isnot [string] -or $receipt.targetDigest -cne $Target.digest -or
        ($receipt.sentUtc -isnot [int] -and $receipt.sentUtc -isnot [long]) -or
        $receipt.sentUtc -lt $created -or $receipt.sentUtc -gt $now){return 'MANUAL_RECEIPT_UNVERIFIED'}
    try{
        $timer=Read-DoctorJson (Join-Path $WakeRoot ('turns/'+$id+'.json')) 4096
        if(-not (Test-DoctorIntegerEqual $timer.schemaVersion 1) -or
            $timer.eventId -isnot [string] -or $timer.eventId -cne $id -or $timer.projectId -isnot [string] -or $timer.projectId -cne $ProjectId -or
            -not (Test-DoctorIntegerEqual $timer.targetGeneration $Target.generation) -or
            $timer.targetDigest -isnot [string] -or $timer.targetDigest -cne $Target.digest -or
            ($timer.startedUtc -isnot [int] -and $timer.startedUtc -isnot [long]) -or
            $timer.startedUtc -lt $created -or $timer.startedUtc -gt $receipt.sentUtc -or $timer.responseState -isnot [string]){return 'SENT_TIMER_UNVERIFIED'}
        # Recovery may commit the receipt later than the accepted turn. Keep
        # that earlier clock only with the same immutable submission witness.
        if($timer.startedUtc -lt $receipt.sentUtc){
            $start=Read-DoctorJson (Join-Path $WakeRoot ('logs/submission-start-'+$id+'.json')) 4096
            if(-not (Test-DoctorIntegerEqual $start.schemaVersion 1) -or $start.eventId -isnot [string] -or $start.eventId -cne $id -or
                -not (Test-DoctorIntegerEqual $start.targetGeneration $Target.generation) -or
                $start.targetDigest -isnot [string] -or $start.targetDigest -cne $Target.digest -or
                ($start.startedUtc -isnot [int] -and $start.startedUtc -isnot [long]) -or
                $start.startedUtc -lt $created -or $start.startedUtc -gt $timer.startedUtc){return 'SENT_TIMER_UNVERIFIED'}
        }
        if($timer.responseState -ceq 'COMPLETE'){
            if(($timer.completedUtc -is [int] -or $timer.completedUtc -is [long]) -and
                $timer.completedUtc -ge $timer.startedUtc -and $timer.completedUtc -le $now){return 'SENT_TIMER_COMPLETE_METADATA'}
            return 'SENT_TIMER_UNVERIFIED'
        }
        if($null -ne $timer.completedUtc){return 'SENT_TIMER_UNVERIFIED'}
        if($timer.responseState -ceq 'OBSERVING'){
            if($now-$timer.startedUtc -gt 5400){return 'SENT_OBSERVATION_WINDOW_ELAPSED'}
            return 'SENT_RESPONSE_OBSERVING'
        }
        if($timer.responseState -cin @('ATTENTION','RETRYING')){return 'SENT_RESPONSE_UNRESOLVED'}
    }catch{}
    return 'SENT_TIMER_UNVERIFIED'
}

function Get-DoctorProjectWorkReadiness([string]$ProjectWorkspace,[string]$WakeRoot,[string]$ProjectId,$Target,[bool]$Bound,[bool]$Paired) {
    # Observe one existing ledger only. Never create a grant, import a receipt,
    # select another root, or turn metadata absence into resend permission.
    $row=[ordered]@{projectId=$ProjectId;routing=if(-not $Bound){'UNBOUND'}elseif($Paired){'PAIRED_METADATA'}else{'TARGET_PAIR_MISMATCH'};
        workState='NOT_CHECKED';manualWakeEvidence='NOT_CHECKED';openRequests=0;sourceEvidence='NOT_CHECKED';executionGrant='NOT_CHECKED';
        taskPreflightCandidate=$false;executionAuthorized=$false;retryAuthorized=$false;
        nextDiagnostic='RECONCILE_EXACT_PROJECT_TARGET_WITHOUT_REBIND_OR_REPLAY'}
    if(-not $Paired){return [pscustomobject]$row}
    try {
        $ledgerPath=Join-Path $ProjectWorkspace ('.catdesk/web-work/'+$ProjectId+'.json')
        Assert-DoctorLocalPath $ledgerPath
        try{$null=Get-Item -LiteralPath $ledgerPath -Force -ErrorAction Stop}
        catch [System.Management.Automation.ItemNotFoundException] {
            $row.workState='NO_WORK_LEDGER';$row.nextDiagnostic='PREPARE_NEW_SCOPED_ASSIGNMENT_WITH_EXISTING_LOCAL_PREFLIGHT';return [pscustomobject]$row
        }
        $ledger=Read-DoctorJson $ledgerPath
        if(-not (Test-DoctorIntegerEqual (Get-DoctorProperty $ledger 'schemaVersion') 1)){
            $row.workState='LEDGER_SCHEMA_UNSUPPORTED';return [pscustomobject]$row
        }
        if((Get-DoctorProperty $ledger 'projectId') -cne $ProjectId -or
            -not $ledger.PSObject.Properties['records'] -or $ledger.records -isnot [array]){throw 'WORK_METADATA_INVALID'}
        if($ledger.records.Count -gt 256){$row.workState='LEDGER_OBSERVATION_LIMIT';return [pscustomobject]$row}
        foreach($record in $ledger.records){
            if((Get-DoctorProperty $record 'phase') -cnotin @('OPEN','CLOSED')){throw 'WORK_METADATA_INVALID'}
        }
        $open=@($ledger.records|Where-Object{$_.phase -ceq 'OPEN'});$row.openRequests=$open.Count
        $row.workState=if($open.Count -eq 0){'NO_OPEN_REQUEST'}elseif($open.Count -eq 1){'OPEN_REQUEST'}else{'MULTIPLE_OPEN_REQUESTS'}
        $row.nextDiagnostic=if($open.Count -eq 0){'PREPARE_NEW_SCOPED_ASSIGNMENT_WITH_EXISTING_LOCAL_PREFLIGHT'}else{'RECONCILE_ORIGINAL_TASK_WITHOUT_REPLAY'}
        if($open.Count -ne 1){return [pscustomobject]$row}
        $record=$open[0];$requestId=Get-DoctorProperty $record 'requestId';$eventId=Get-DoctorProperty $record 'eventId';$message=Get-DoctorProperty $record 'messageSha256'
        $targetDigest=Get-DoctorProperty $Target 'digest';$generation=Get-DoctorProperty $Target 'generation'
        $recordTarget=Get-DoctorProperty $record 'target'
        if($requestId -isnot [string] -or $requestId -cnotmatch '\A[A-Za-z0-9_-]{1,128}\z' -or
            $eventId -isnot [string] -or $eventId -cnotmatch '\Aweb-work-[a-f0-9]{64}\z' -or
            $eventId -cne ('web-work-'+(Get-LifecycleSha256Hex ($ProjectId+[char]0+$requestId))) -or
            $message -isnot [string] -or $message -cnotmatch '\A[a-f0-9]{64}\z' -or
            -not (Test-DoctorIntegerEqual (Get-DoctorProperty $recordTarget 'generation') $generation) -or
            (Get-DoctorProperty $recordTarget 'digest') -cne $targetDigest -or
            (Get-DoctorProperty $recordTarget 'url') -cne (Get-DoctorProperty $Target 'url')){throw 'WORK_METADATA_INVALID'}
        $deliveryPath=Join-Path $WakeRoot ('deliveries/'+$eventId+'.json')
        Assert-DoctorLocalPath $deliveryPath
        try{$null=Get-Item -LiteralPath $deliveryPath -Force -ErrorAction Stop}
        catch [System.Management.Automation.ItemNotFoundException] {
            $row.sourceEvidence='MISSING_DELIVERY';return [pscustomobject]$row
        }
        $delivery=Read-DoctorJson $deliveryPath 65536;$event=Get-DoctorProperty $delivery 'event';$receipt=Get-DoctorProperty $delivery 'receipt'
        $deliveryTarget=Get-DoctorProperty $delivery 'target'
        $eventMessage=Get-DoctorProperty $event 'message'
        if(-not (Test-DoctorIntegerEqual (Get-DoctorProperty $delivery 'schemaVersion') 1) -or
            (Get-DoctorProperty $event 'projectId') -cne $ProjectId -or (Get-DoctorProperty $event 'eventId') -cne $eventId -or
            (Get-DoctorProperty $event 'eventType') -cne 'engineering_attention' -or
            -not (Test-DoctorIntegerEqual (Get-DoctorProperty $event 'targetGeneration') $generation) -or
            $eventMessage -isnot [string] -or (Get-LifecycleSha256Hex $eventMessage) -cne $message -or
            (Get-DoctorProperty $delivery 'messageDigest') -cne $message -or
            -not (Test-DoctorIntegerEqual (Get-DoctorProperty $deliveryTarget 'generation') $generation) -or
            (Get-DoctorProperty $deliveryTarget 'digest') -cne $targetDigest -or
            (Get-DoctorProperty $deliveryTarget 'url') -cne (Get-DoctorProperty $Target 'url')){
            $row.sourceEvidence='SCOPE_MISMATCH';return [pscustomobject]$row
        }
        switch -CaseSensitive (Get-DoctorProperty $delivery 'phase') {
            'SUBMITTING' {$row.sourceEvidence='SUBMITTING_UNKNOWN';return [pscustomobject]$row}
            'ATTENTION' {$row.sourceEvidence='ATTENTION_UNRESOLVED';return [pscustomobject]$row}
            'SENT' {
                if(-not (Test-DoctorIntegerEqual (Get-DoctorProperty $receipt 'schemaVersion') 1) -or
                    (Get-DoctorProperty $receipt 'evidence') -cne 'EXACT_USER_MESSAGE_APPENDED' -or
                    (Get-DoctorProperty $receipt 'eventId') -cne $eventId -or
                    (Get-DoctorProperty $receipt 'messageDigest') -cne $message -or
                    -not (Test-DoctorIntegerEqual (Get-DoctorProperty $receipt 'targetGeneration') $generation) -or
                    (Get-DoctorProperty $receipt 'targetDigest') -cne $targetDigest){
                    $row.sourceEvidence='SCOPE_MISMATCH';return [pscustomobject]$row
                }
            }
            default {$row.sourceEvidence='UNRESOLVED_DELIVERY';return [pscustomobject]$row}
        }
        $row.sourceEvidence='SENT_METADATA_MATCHED'
        $taskId=Get-DoctorProperty (Get-DoctorProperty $record 'taskAssignment') 'taskId'
        if($taskId -isnot [string] -or $taskId -cnotmatch '\A[A-Za-z0-9_-]{1,128}\z'){
            $row.executionGrant='ASSIGNMENT_NOT_ESTABLISHED';$row.nextDiagnostic='ASSOCIATE_AUTHORIZED_ASSIGNMENT_WITH_ORIGINAL_REQUEST';return [pscustomobject]$row
        }
        $grantPath=Join-Path $ProjectWorkspace ('.catdesk/project-mcp-tasks/'+$ProjectId+'/'+$taskId+'/execution-grant.json')
        Assert-DoctorLocalPath $grantPath
        try{
            $grant=Get-Item -LiteralPath $grantPath -Force -ErrorAction Stop
            if($grant -isnot [IO.FileInfo]){throw 'WORK_METADATA_INVALID'}
            # Do not read/export the grant or its key digest. Presence cannot
            # authenticate a conversation, validate a contract or grant a call.
            $row.executionGrant='PRESENT_UNVERIFIED'
        }catch [System.Management.Automation.ItemNotFoundException]{$row.executionGrant='ABSENT'}
        try{
            $row.manualWakeEvidence=Get-DoctorManualWakeEvidence ([IO.Path]::GetDirectoryName($grantPath)) $WakeRoot $ProjectId $record $Target
        }catch{$row.manualWakeEvidence='MANUAL_METADATA_UNVERIFIED'}
        if($row.manualWakeEvidence -cnotin @('NO_JOURNAL_OBSERVED','NO_MANUAL_INTENT_OBSERVED')){
            $row.nextDiagnostic=switch -CaseSensitive ($row.manualWakeEvidence) {
                'SENT_TIMER_COMPLETE_METADATA' {'VERIFY_EXACT_NEXT_TURN_AND_TASK_CLOSURE_WITHOUT_REPLAY'}
                'SENT_RESPONSE_OBSERVING' {'WAIT_FOR_BOUND_RESPONSE_WITHOUT_REPLAY'}
                'SENT_OBSERVATION_WINDOW_ELAPSED' {'RECONCILE_EXACT_RESPONSE_WITHOUT_RESET_OR_REPLAY'}
                'MANUAL_EXPIRY_RECORDED' {'VERIFY_ORIGINAL_SUBMISSION_FENCE_WITHOUT_REPLAY'}
                default {'RECONCILE_ORIGINAL_TASK_WITHOUT_REPLAY'}
            }
            return [pscustomobject]$row
        }
        # This names local scope validation, not a native model invocation.
        # Optional Codex discovery cannot admit or block a direct Web task.
        $row.taskPreflightCandidate=$true;$row.nextDiagnostic='VERIFY_ORIGINAL_ASSIGNMENT_GRANT_AND_OWNER_WITH_EXISTING_LOCAL_PREFLIGHT'
    }catch{$row.workState='METADATA_UNAVAILABLE_OR_INVALID';$row.taskPreflightCandidate=$false;$row.nextDiagnostic='RECONCILE_ORIGINAL_TASK_WITHOUT_REPLAY'}
    return [pscustomobject]$row
}

function Test-DoctorFacadeWorkspaceScope([string]$FacadeRoot,[string]$ReleaseWorkspace) {
    # Get-AutostartDefinition intentionally pins the executing facade's own
    # supervisor. A source facade inspecting another release must not classify
    # that release's legitimate registration as a foreign registration.
    try {
        $facade=[IO.Path]::GetFullPath($FacadeRoot).TrimEnd('\','/')
        $release=[IO.Path]::GetFullPath($ReleaseWorkspace).TrimEnd('\','/')
        return [string]::Equals($facade,$release,[StringComparison]::OrdinalIgnoreCase)
    } catch { return $false }
}

function Get-DoctorBearerConfiguration([string]$ProcessToken,[string]$UserToken) {
    $processPresent=-not [string]::IsNullOrEmpty($ProcessToken)
    $userPresent=-not [string]::IsNullOrEmpty($UserToken)
    if(($processPresent -and $ProcessToken -cnotmatch '\A[\x21-\x7E]{24,}\z') -or ($userPresent -and $UserToken -cnotmatch '\A[\x21-\x7E]{24,}\z')){return 'MCP_BEARER_INVALID'}
    if($processPresent -and $userPresent -and $ProcessToken -cne $UserToken){return 'MCP_BEARER_ENV_CONFLICT'}
    if($processPresent){return 'MCP_BEARER_PROCESS_CONFIGURED'}
    if($userPresent){return 'MCP_BEARER_USER_PRESENT_PROCESS_UNSET'}
    return 'MCP_BEARER_NOT_CONFIGURED'
}

function Invoke-CatDeskDoctor([string]$ObservationFile = '', [string]$ProjectWorkspace = '', [string]$WakeRoot = '', [switch]$Human) {
    if (-not $ProjectWorkspace) { $ProjectWorkspace = $Workspace }
    if (-not $WakeRoot) { $WakeRoot = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'CatDeskWake' }
    foreach($localPath in @($Workspace,$ProjectWorkspace,$WakeRoot,$ConfigPath,$BuildFingerprintPath)){Assert-DoctorLocalPath $localPath}
    $observedUtc = [DateTimeOffset]::UtcNow.ToString('o')
    $definitions = Get-DoctorDefinitions
    $layers = [ordered]@{}
    foreach ($definition in $definitions) {
        $layers[$definition[0]] = [pscustomobject][ordered]@{
            layer=$definition[0]; status='NOT_RUN'; code=$definition[4][0]; observedUtc=$observedUtc;
            provenance='NOT_RUN'; owner=$definition[1]; evidenceRef=$definition[2]; nextDiagnostic=$definition[3]; facts=[ordered]@{}; retained=@()
        }
    }
    function Set-DoctorLayer([string]$Id,[string]$State,[string]$Code,$Facts = $null) {
        $definition = @($definitions | Where-Object { $_[0] -ceq $Id })[0]
        if ($State -cnotin @('PASS','FAIL','UNVERIFIED','NOT_RUN') -or $Code -cnotin $definition[4]) { throw 'DOCTOR_CODE_INVALID' }
        $layers[$Id].status=$State; $layers[$Id].code=$Code
        $layers[$Id].provenance=if($State -ceq 'NOT_RUN'){'NOT_RUN'}else{'CURRENT_PASSIVE_METADATA'}
        if ($null -ne $Facts) { $layers[$Id].facts=$Facts }
    }
    Set-DoctorLayer 'PROCESS_OWNER' 'UNVERIFIED' 'OWNER_NOT_QUALIFIED'
    Set-DoctorLayer 'LOCAL_HEALTH' 'NOT_RUN' 'LOCAL_HEALTH_NOT_PROBED'
    Set-DoctorLayer 'LOCAL_MCP' 'NOT_RUN' 'LOCAL_MCP_NOT_PROBED'
    Set-DoctorLayer 'UPSTREAM_CONTROL_PLANE' 'NOT_RUN' 'UPSTREAM_NOT_PROBED'
    Set-DoctorLayer 'CONNECTOR' 'NOT_RUN' 'CONNECTOR_NOT_PROBED'
    Set-DoctorLayer 'BROWSER' 'NOT_RUN' 'BROWSER_NOT_INSPECTED'
    Set-DoctorLayer 'NATIVE_SESSION' 'NOT_RUN' 'WORKER_OWNER_NOT_PROBED'
    $identity=$null;$local=$null
    try {
        $identity=Get-LifecycleCanonicalIdentity
        if ((Get-DoctorProperty $identity 'Path') -isnot [string] -or (Get-DoctorProperty $identity 'Sha256') -cnotmatch '\A[a-fA-F0-9]{64}\z') { throw 'CATDESK_CANONICAL_IDENTITY_INTERNAL' }
        Set-DoctorLayer 'RELEASE_PAIR' 'PASS' 'RELEASE_PAIR_VERIFIED'
    }
    catch { $identity=$null; Set-DoctorLayer 'RELEASE_PAIR' 'FAIL' (Get-LifecycleCanonicalFailureGate $_.Exception.Message) }
    try {
        $authority=Invoke-LifecycleSeam -Name 'DoctorAuthority' -Arguments @($Workspace,$ExpectedBuildSha256,$BuildFingerprintPath) -Default {
            param($root,$hash,$fingerprint)
            Get-CanonicalReleaseRecoveryAssessment -Root $root -ExpectedHash $hash -FingerprintPath $fingerprint
        }
        $code=[string](Get-DoctorProperty $authority 'State')
        if($code -ceq 'RECOVERY_READY'){Set-DoctorLayer 'RECOVERY_AUTHORITY' 'PASS' 'RECOVERY_AUTHORITY_AVAILABLE'}
        elseif($code -cin @('LKG_AUTHORITY_MISSING','LKG_AUTHORITY_AMBIGUOUS_OR_DAMAGED','RECOVERY_RELEASE_AUTHORITY_REQUIRED')){Set-DoctorLayer 'RECOVERY_AUTHORITY' 'FAIL' $code}
        elseif($code -ceq 'RELEASE_LIFECYCLE_BUSY'){Set-DoctorLayer 'RECOVERY_AUTHORITY' 'UNVERIFIED' $code}
        else{Set-DoctorLayer 'RECOVERY_AUTHORITY' 'UNVERIFIED' 'RECOVERY_AUTHORITY_UNVERIFIED'}
    } catch { Set-DoctorLayer 'RECOVERY_AUTHORITY' 'UNVERIFIED' 'RECOVERY_AUTHORITY_UNVERIFIED' }
    try { $local=Get-LifecycleLocalMcp; Set-DoctorLayer 'LOCAL_CONFIG' 'PASS' 'LOCAL_CONFIG_READABLE' }
    catch { Set-DoctorLayer 'LOCAL_CONFIG' 'FAIL' 'LOCAL_CONFIG_UNAVAILABLE' }
    try {
        # Read only the existing environment interface. Never output a value,
        # length or digest, import it into this process, or infer the running
        # daemon's authentication from the doctor's inherited environment.
        $auth=Invoke-LifecycleSeam -Name 'DoctorAuthConfiguration' -Arguments @() -Default {
            $processToken=[Environment]::GetEnvironmentVariable('CATDESK_MCP_AUTH_TOKEN','Process')
            $userToken=[Environment]::GetEnvironmentVariable('CATDESK_MCP_AUTH_TOKEN','User')
            Get-DoctorBearerConfiguration -ProcessToken $processToken -UserToken $userToken
        }
        if($auth -isnot [string] -or $auth -cnotin @('MCP_BEARER_NOT_CONFIGURED','MCP_BEARER_PROCESS_CONFIGURED','MCP_BEARER_USER_PRESENT_PROCESS_UNSET','MCP_BEARER_ENV_CONFLICT','MCP_BEARER_INVALID')){throw 'AUTH_METADATA_INVALID'}
        $state=if($auth -cin @('MCP_BEARER_NOT_CONFIGURED','MCP_BEARER_ENV_CONFLICT','MCP_BEARER_INVALID')){'FAIL'}else{'UNVERIFIED'}
        Set-DoctorLayer 'MCP_AUTH_CONFIGURATION' $state $auth @{runningDaemonAuthVerified=$false;clientCatalogVerified=$false;projectTaskGrantVerified=$false;environmentChanged=$false}
    }catch{Set-DoctorLayer 'MCP_AUTH_CONFIGURATION' 'UNVERIFIED' 'MCP_BEARER_CONFIG_UNAVAILABLE'}
    try {
        $policy=Invoke-LifecycleSeam -Name 'DoctorSupervisorPolicy' -Arguments @() -Default {
            if(-not (Test-DoctorFacadeWorkspaceScope (Join-Path $PSScriptRoot '..') $Workspace)){return 'SUPERVISOR_OBSERVER_SCOPE_MISMATCH'}
            $registration=Get-AutostartRegistration
            if($registration.Conflict){return 'SUPERVISOR_REGISTRATION_CONFLICT'}
            if(-not $registration.TaskOwned -and -not $registration.RunOwned){
                if(Test-AutostartSupervisorRunning -Definition $registration.Definition){return 'SUPERVISOR_UNREGISTERED_MONITOR_ACTIVE'}
                return 'SUPERVISOR_NOT_REGISTERED'
            }
            if(Test-AutostartSupervisorRunning -Definition $registration.Definition){return 'SUPERVISOR_MONITOR_SIGNAL_PRESENT'}
            return 'SUPERVISOR_REGISTERED_MONITOR_STOPPED'
        }
        if($policy -isnot [string] -or $policy -cnotin @('SUPERVISOR_NOT_REGISTERED','SUPERVISOR_UNREGISTERED_MONITOR_ACTIVE','SUPERVISOR_REGISTERED_MONITOR_STOPPED','SUPERVISOR_MONITOR_SIGNAL_PRESENT','SUPERVISOR_REGISTRATION_CONFLICT','SUPERVISOR_OBSERVER_SCOPE_MISMATCH')){throw 'SUPERVISOR_METADATA_INVALID'}
        $state=if($policy -cin @('SUPERVISOR_MONITOR_SIGNAL_PRESENT','SUPERVISOR_OBSERVER_SCOPE_MISMATCH')){'UNVERIFIED'}else{'FAIL'}
        Set-DoctorLayer 'PERSISTENT_SUPERVISOR' $state $policy @{metadataOnly=$true;processLivenessVerified=$false;rebootRecoveryVerified=$false;externalOwnerRecoveryVerified=$false}
        if($policy -ceq 'SUPERVISOR_OBSERVER_SCOPE_MISMATCH'){
            $layers['PERSISTENT_SUPERVISOR'].nextDiagnostic='RUN_CANONICAL_FACADE_DOCTOR'
        }elseif($policy -ceq 'SUPERVISOR_UNREGISTERED_MONITOR_ACTIVE'){
            $layers['PERSISTENT_SUPERVISOR'].nextDiagnostic='RECONCILE_EXISTING_MONITOR_OWNER_BEFORE_MIGRATION_OR_SCOPE_CHANGE'
        }
    }catch{Set-DoctorLayer 'PERSISTENT_SUPERVISOR' 'UNVERIFIED' 'SUPERVISOR_POLICY_UNVERIFIED'}
    if($identity -and $local){
        try {
            $listener=Get-LifecycleListener -LocalMcp $local -Canonical $identity
            if($null -eq $listener){Set-DoctorLayer 'LOCAL_DAEMON' 'FAIL' 'LOCAL_MCP_LISTENER_MISSING'}
            elseif((Get-DoctorProperty $listener 'MatchesCanonical') -is [bool] -and (Get-DoctorProperty $listener 'MatchesCanonical')){Set-DoctorLayer 'LOCAL_DAEMON' 'PASS' 'CANONICAL_LISTENER_PRESENT'}
            else{Set-DoctorLayer 'LOCAL_DAEMON' 'FAIL' 'LOCAL_MCP_LISTENER_IDENTITY_MISMATCH'}
        }catch{Set-DoctorLayer 'LOCAL_DAEMON' 'UNVERIFIED' 'LOCAL_OWNER_UNVERIFIED'}
    }else{Set-DoctorLayer 'LOCAL_DAEMON' 'NOT_RUN' 'LOCAL_OWNER_UNVERIFIED'}
    try {
        $client=Invoke-LifecycleSeam -Name 'DoctorRuntimeClient' -Arguments @() -Default {Find-TunnelClient -ExplicitPath ''}
        if($client){Set-DoctorLayer 'OFFICIAL_RUNTIME' 'UNVERIFIED' 'RUNTIME_OWNER_UNVERIFIED'}
        else{Set-DoctorLayer 'OFFICIAL_RUNTIME' 'FAIL' 'RUNTIME_CLIENT_UNAVAILABLE'}
    }catch{Set-DoctorLayer 'OFFICIAL_RUNTIME' 'UNVERIFIED' 'RUNTIME_OWNER_UNVERIFIED'}
    try{
        $registry=Read-DoctorJson (Join-Path $ProjectWorkspace '.catdesk/projects/projects.json')
        $version=Get-DoctorProperty $registry 'schemaVersion'
        if(($version -isnot [int] -and $version -isnot [long]) -or $version -notin @(1,2)){throw 'REGISTRY_INVALID'}
        if(-not $registry.PSObject.Properties['projects'] -or $registry.projects -isnot [array]){throw 'REGISTRY_INVALID'}
        $projects=$registry.projects;$seen=@{};$web=0;$paired=0;$native=0;$workReadiness=@()
        $wake=$null;$invalidWake=$false
        try{
            $wake=Read-DoctorJson (Join-Path $WakeRoot 'config.json');$wakeVersion=Get-DoctorProperty $wake 'schemaVersion'
            $retired=Get-DoctorProperty $wake 'retiredTargets';$retiredCount=0
            if($null -ne $retired){
                if($retired -isnot [pscustomobject]){throw 'WAKE_CONFIG_INVALID'}
                $retiredCount=@($retired.PSObject.Properties).Count
            }
            if(($wakeVersion -isnot [int] -and $wakeVersion -isnot [long]) -or $wakeVersion -notin @(1,2) -or
                ($wakeVersion -eq 1 -and $retiredCount -ne 0) -or ($wakeVersion -eq 2 -and $retiredCount -eq 0) -or $retiredCount -gt 256){$wake=$null;$invalidWake=$true}
        }catch{if($_.Exception.Message -ceq 'WAKE_CONFIG_INVALID'){$wake=$null;$invalidWake=$true}}
        foreach($project in $projects){
            $id=Get-DoctorProperty $project 'projectId'
            if($id -isnot [string] -or $id -cnotmatch '\A[A-Za-z0-9_-]{1,200}\z' -or $seen.ContainsKey($id)){throw 'REGISTRY_INVALID'}
            $projectPath=Get-DoctorProperty $project 'workspace'
            if(-not (Test-DoctorWorkspaceSpelling $projectPath)){throw 'REGISTRY_INVALID'}
            $seen[$id]=$true
            if(Get-DoctorProperty $project 'codexThreadId'){$native++}
            $url=Get-DoctorProperty $project 'chatgptTargetUrl'
            if(-not $url){
                if($workReadiness.Count -lt 32){$workReadiness+=Get-DoctorProjectWorkReadiness $ProjectWorkspace $WakeRoot $id $null $false $false}
                continue
            };$web++
            $digest=Get-DoctorProperty $project 'chatgptTargetSha256'
            $target=Get-DoctorProperty (Get-DoctorProperty $wake 'targets') $id
            $generation=Get-DoctorProperty $target 'generation' 0
            $projectPaired=$false
            if($url -is [string] -and $url.Length -le 512 -and $url -cmatch '\Ahttps://(?:chatgpt\.com|chat\.openai\.com)/(?:c/(?:WEB:)?[A-Za-z0-9_-]{1,200}|g/[A-Za-z0-9_-]{1,200}/c/(?:WEB:)?[A-Za-z0-9_-]{1,200})\z' -and
                $digest -is [string] -and $digest -cmatch '\A[a-f0-9]{64}\z' -and $digest -ceq (Get-LifecycleSha256Hex $url) -and
                (Get-DoctorProperty $target 'url') -ceq $url -and (Get-DoctorProperty $target 'digest') -ceq $digest -and ($generation -is [int] -or $generation -is [long]) -and $generation -gt 0){$paired++;$projectPaired=$true}
            if($workReadiness.Count -lt 32){$workReadiness+=Get-DoctorProjectWorkReadiness $ProjectWorkspace $WakeRoot $id $target $true $projectPaired}
        }
        $facts=@{registeredProjects=$projects.Count;webBindings=$web;unboundProjects=($projects.Count-$web);pairedWakeTargets=$paired;unpairedWebBindings=($web-$paired);nativeOwnerRegistrations=$native;metadataOnly=$true;nativeOwnerLivenessVerified=$false;
            workReadiness=$workReadiness;workReadinessCapped=($projects.Count -gt 32);observedRootIsNotServingOwnerProof=$true;independentProjectPreflightsNotGloballyBlocked=$true}
        if($invalidWake -and $web -gt 0){Set-DoctorLayer 'PROJECT_REGISTRY' 'FAIL' 'WAKE_CONFIG_INVALID' $facts}
        elseif($paired -eq $web -and $web -lt $projects.Count){Set-DoctorLayer 'PROJECT_REGISTRY' 'UNVERIFIED' 'PROJECT_WEB_TARGET_UNBOUND' $facts}
        elseif($paired -eq $web){Set-DoctorLayer 'PROJECT_REGISTRY' 'PASS' 'REGISTRY_METADATA_PAIRED' $facts}
        else{Set-DoctorLayer 'PROJECT_REGISTRY' 'FAIL' 'PROJECT_WAKE_TARGET_MISMATCH' $facts}
    }catch{
        if($_.Exception.Message -ceq 'REGISTRY_INVALID'){Set-DoctorLayer 'PROJECT_REGISTRY' 'FAIL' 'REGISTRY_INVALID'}
        else{Set-DoctorLayer 'PROJECT_REGISTRY' 'UNVERIFIED' 'REGISTRY_UNAVAILABLE'}
    }
    try{
        $control=Read-DoctorJson (Join-Path $WakeRoot 'control.json') 4096
        $desired=Get-DoctorProperty $control 'desired';if($desired -cnotin @('RUNNING','STOPPED','PAUSED')){throw 'WAKE_INVALID'}
        $queued=0;$unknown=0;$sampled=0
        $queue=Join-Path $WakeRoot 'queue';if(Test-Path -LiteralPath $queue){foreach($file in [IO.Directory]::EnumerateFiles($queue,'*.json')){$queued++;if($queued -ge 4096){break}}}
        $deliveries=Join-Path $WakeRoot 'deliveries';if(Test-Path -LiteralPath $deliveries){foreach($file in [IO.Directory]::EnumerateFiles($deliveries,'*.json')){
            if($sampled -ge 64){break};$sampled++;$delivery=Read-DoctorJson $file 65536
            if((Get-DoctorProperty $delivery 'phase') -ceq 'SUBMITTING'){$unknown++}
        }}
        $facts=@{desired=$desired;queuedObserved=$queued;queueCountCapped=($queued -ge 4096);deliverySamples=$sampled;submittingSamples=$unknown;recordedOwnerIsNotLivenessProof=$true}
        $code=if($unknown){'WAKE_UNKNOWN_OUTCOME'}elseif($sampled -ge 64 -or $queued -ge 4096){'WAKE_METADATA_PARTIAL'}else{'WAKE_METADATA_OBSERVED'}
        Set-DoctorLayer 'WAKE_QUEUE' 'UNVERIFIED' $code $facts
    }catch{Set-DoctorLayer 'WAKE_QUEUE' 'UNVERIFIED' 'WAKE_METADATA_UNAVAILABLE'}
    try{
        $codex=Invoke-LifecycleSeam -Name 'DoctorCodexCommand' -Arguments @() -Default {Resolve-TrustedCurrentUserCodexCommand}
        if($codex){Set-DoctorLayer 'CODEX_CLI' 'UNVERIFIED' 'CODEX_PRESENT_AUTH_UNVERIFIED'}else{Set-DoctorLayer 'CODEX_CLI' 'FAIL' 'CODEX_CLI_UNAVAILABLE'}
    }catch{Set-DoctorLayer 'CODEX_CLI' 'FAIL' 'CODEX_CLI_UNAVAILABLE'}
    $ollama=Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'Programs/Ollama/ollama.exe'
    if(Test-Path -LiteralPath $ollama -PathType Leaf){Set-DoctorLayer 'LOCAL_PROVIDER' 'UNVERIFIED' 'LOCAL_PROVIDER_NOT_PROBED'}else{Set-DoctorLayer 'LOCAL_PROVIDER' 'UNVERIFIED' 'LOCAL_PROVIDER_UNAVAILABLE'}
    if($ObservationFile){
        try{
            $document=Read-DoctorJson $ObservationFile 16384
            $names=@($document.PSObject.Properties.Name|Sort-Object)
            if(($names -join ',') -cne 'observations,observedUtc,schemaVersion,source' -or ($document.schemaVersion -isnot [int] -and $document.schemaVersion -isnot [long]) -or $document.schemaVersion -ne 1 -or $document.source -cnotin @('OPERATOR_REPORTED','RETAINED_REPORT')){throw 'INVALID_OBSERVATION'}
            $stamp=$document.observedUtc;$instant=[DateTimeOffset]::MinValue
            if($stamp -isnot [string] -or $stamp.Length -gt 40 -or $stamp -cnotmatch '\A\d{4}-\d{2}-\d{2}(?:T[0-9:.]+(?:Z|[+-][0-9:]+))?\z' -or
                -not [DateTimeOffset]::TryParse($stamp,[Globalization.CultureInfo]::InvariantCulture,[Globalization.DateTimeStyles]::AssumeUniversal,[ref]$instant) -or $instant -gt [DateTimeOffset]::UtcNow.AddMinutes(5)){throw 'INVALID_OBSERVATION'}
            if($document.observations -isnot [array]){throw 'INVALID_OBSERVATION'}
            $observations=$document.observations;if($observations.Count -gt 32){throw 'INVALID_OBSERVATION'};$imported=@{};$pending=@()
            foreach($observation in $observations){
                if((@($observation.PSObject.Properties.Name|Sort-Object) -join ',') -cne 'code,layer'){throw 'INVALID_OBSERVATION'}
                $id=$observation.layer;$code=$observation.code
                if($id -isnot [string] -or $code -isnot [string] -or -not $layers.Contains($id) -or $id -ceq 'OBSERVATIONS' -or $imported.ContainsKey($id)){throw 'INVALID_OBSERVATION'}
                $definition=@($definitions|Where-Object{$_[0] -ceq $id})[0];if($code -cnotin $definition[4]){throw 'INVALID_OBSERVATION'}
                $imported[$id]=$true;$pending+=@{layer=$id;code=$code}
            }
            # Validate the whole document before importing any item. Retained
            # evidence can explain an unprobed layer, never supersede live facts.
            foreach($observation in $pending){
                $layer=$layers[$observation.layer];$layer.retained=@([pscustomobject]@{code=$observation.code;observedUtc=$stamp;source=$document.source})
                if($layer.provenance -ceq 'NOT_RUN'){$layer.status='UNVERIFIED';$layer.code=$observation.code;$layer.observedUtc=$stamp;$layer.provenance='IMPORTED_ADVISORY'}
            }
            Set-DoctorLayer 'OBSERVATIONS' 'UNVERIFIED' 'OBSERVATIONS_IMPORTED_ADVISORY'
        }catch{Set-DoctorLayer 'OBSERVATIONS' 'FAIL' 'OBSERVATIONS_INVALID'}
    }else{Set-DoctorLayer 'OBSERVATIONS' 'NOT_RUN' 'OBSERVATIONS_NOT_SUPPLIED'}
    # Coarse historical refusals cannot prove authentication or justify asking
    # for a screenshot/login. Reconcile the owner and qualify the content-free
    # observer before any new bounded inspection; this advice performs no action.
    if($layers['BROWSER'].code -cin @('HOME_EDITOR_MISSING','BROWSER_TARGET_MISSING','BROWSER_DRAFT_UNKNOWN')){
        $layers['BROWSER'].nextDiagnostic='QUALIFIED_READONLY_PROFILE_OBSERVATION_AFTER_OWNER_RECONCILIATION'
    }
    # Passive observations do not identify the current profile owner. Check
    # runtimeMode and pairing before choosing any owner-specific command.
    if($layers['BROWSER'].code -cin @('BROWSER_NOT_INSPECTED','BROWSER_AUTH_REQUIRED')){
        $verb=if($layers['BROWSER'].code -ceq 'BROWSER_AUTH_REQUIRED'){'login-preflight'}else{'inspect'}
        $layers['BROWSER'].facts=[ordered]@{
            afterOwnerAndTargetVerification=[ordered]@{
                INSTALLED_STORE="operator web browser $verb --project-id <registered-project>"
                DEVELOPMENT_UNPROTECTED='operator web-dev-runtime inspect-readiness --project-id <registered-project>'
            }
        }
    }
    if($layers['BROWSER'].code -ceq 'BROWSER_OWNER_CLEANUP_UNVERIFIED'){
        $layers['BROWSER'].nextDiagnostic='RECONCILE_EXISTING_BROWSER_OWNER_WITHOUT_MARKER_CLEAR_OR_RELAUNCH'
    }
    if($layers['BROWSER'].code -ceq 'BROWSER_RESPONSE_LOAD_ERROR'){
        $layers['BROWSER'].nextDiagnostic='ATTRIBUTE_EXACT_WAKE_RESPONSE_WITHOUT_USER_RESEND'
        $layers['BROWSER'].facts=[ordered]@{
            conversationReadiness='SEPARATE_FROM_RESPONSE_FAILURE'; exchange='UNATTRIBUTED';
            userResendAllowed=$false; genericLoadErrorRetryQualified=$false;
            independentProjectsMayContinue=$true
        }
    }
    if($layers['CONNECTOR'].code -ceq 'CONNECTOR_TARGET_HTTP_401'){
        # A target response identifies the authentication layer. It cannot
        # prove the runtime's header state or authority for a repair.
        $layers['CONNECTOR'].nextDiagnostic='VERIFY_CONFIGURED_LOCAL_BEARER_AND_EXISTING_TUNNEL_OWNER'
        $layers['CONNECTOR'].facts=[ordered]@{
            reportedTargetHttpStatus=401
            runtimeBearerForwarding='UNVERIFIED'
        }
    }
    if($layers['CONNECTOR'].code -ceq 'CONNECTOR_RESPONSE_VERIFIED'){
        # A retained transport response is neither current availability nor an
        # authenticated project grant. Do not suggest more connector polling
        # when the next distinct prerequisite is project-task authorization.
        $layers['CONNECTOR'].nextDiagnostic='VERIFY_AUTHENTICATED_PROJECT_TASK_SCOPE'
        $layers['CONNECTOR'].facts=[ordered]@{
            projectTaskAccess='UNVERIFIED'; providerConversationIdentity='UNVERIFIED';
            taskGrantRequired=$true; bearerAndExecutionModeRequired=$true
        }
    }
    if($layers['CONNECTOR'].code -cin @('CONNECTOR_TOOL_DISCOVERY_UNVERIFIED','CONNECTOR_TASK_CALL_REPORTED_BLOCKED')){
        # Other clients' tool inventories and assistant reports cannot prove
        # the affected Web caller's catalog, a platform decision or submission
        # outcome. An app's approval preference grants no local task authority
        # and never permits retrying an unknown operation through another tool.
        $layers['CONNECTOR'].nextDiagnostic=if($layers['CONNECTOR'].code -ceq 'CONNECTOR_TOOL_DISCOVERY_UNVERIFIED'){
            'COMPARE_AFFECTED_CALLER_TOOL_CATALOG_WITHOUT_TASK_REPLAY'
        }else{'OBTAIN_ATTRIBUTABLE_PLATFORM_OR_TASK_CALL_EVIDENCE_WITHOUT_REPLAY'}
        $layers['CONNECTOR'].facts=[ordered]@{
            reportBasis='ADVISORY_NOT_PLATFORM_REJECTION_RECEIPT'; projectTaskAccess='UNVERIFIED';
            affectedWebCallerCatalog='UNVERIFIED'; taskCallOutcome='UNESTABLISHED';
            appPermissionEstablishesTaskAuthority=$false; unknownCallReplayAllowed=$false;
            alternateTransportRetryAllowed=$false; independentProjectsMayContinue=$true
        }
    }
    $report=[pscustomobject][ordered]@{
        schemaVersion=1;command='doctor';readOnly=$true;observedUtc=$observedUtc;networkRequests=0;runtimeStarts=0;repairs=0;
        projectScope=if($ProjectWorkspace -ceq $Workspace){'RELEASE_WORKSPACE'}else{'EXPLICIT_OBSERVATION_WORKSPACE'};
        installedWebAcceptance='UNVERIFIED';layers=@($layers.Values)
    }
    if($Human){foreach($layer in $report.layers){
        $summary='{0}: {1} {2}; next={3}' -f $layer.layer,$layer.status,$layer.code,$layer.nextDiagnostic
        if($layer.layer -ceq 'PROJECT_REGISTRY' -and (Get-DoctorProperty $layer.facts 'workReadiness')){
            $summary+='; work='+(@($layer.facts.workReadiness|ForEach-Object{'{0}={1}/{2}/{3}/{4}' -f $_.projectId,$_.routing,$_.workState,$_.sourceEvidence,$_.manualWakeEvidence}) -join ',')
        }
        $summary
    }}
    else{$report|ConvertTo-Json -Depth 12 -Compress}
}
