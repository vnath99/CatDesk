#Requires -Version 7.5
[CmdletBinding()]
param([switch]$PacketWindowOnly)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$source=Join-Path $PSScriptRoot 'continue-reviewed-wake-first-selection.ps1'
$tokens=$null;$errors=$null
$ast=[Management.Automation.Language.Parser]::ParseFile($source,[ref]$tokens,[ref]$errors)
if($errors.Count){throw 'CONTINUATION_PARSE_FAILED'}
foreach($name in @('Need','Need-ExplicitMode','Assert-SelectionPacketWindow','Assert-FreshReviewedProposal','Invoke-Native','Invoke-MaintenanceSubmission','Assert-MaintenancePreflight','Pin','Read-PinnedText','Assert-UnsignedSigningPreflight','Assert-SelectionSubmission')){
    $nodes=@($ast.FindAll({param($n)$n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -ceq $name},$true))
    if($nodes.Count -ne 1){throw 'CONTINUATION_HELPER_IDENTITY_INVALID'}
    . ([scriptblock]::Create($nodes[0].Extent.Text))
}
function Refuses([scriptblock]$action,[string]$code){
    try{& $action;throw 'EXPECTED_REFUSAL_MISSING'}catch{if($_.Exception.Message -cne $code){throw ('WRONG_REFUSAL expected='+$code+' actual='+$_.Exception.Message)}}
}
function Clone($value){($value|ConvertTo-Json -Depth 50 -Compress)|ConvertFrom-Json -AsHashtable -DateKind String}
$checks=0
$now=[long]1800000000
Assert-SelectionPacketWindow @{expiresUtcSeconds=$now+301} $now;$checks++
Assert-SelectionPacketWindow @{expiresUtcSeconds=[int]1800000400} $now;$checks++
foreach($expires in @(($now-1),$now)) {
    Refuses {Assert-SelectionPacketWindow @{expiresUtcSeconds=$expires} $now} 'V3_PACKET_EXPIRED_NO_SIGN';$checks++
}
foreach($expires in @(($now+1),($now+299),($now+300))) {
    Refuses {Assert-SelectionPacketWindow @{expiresUtcSeconds=$expires} $now} 'V3_VALIDITY_TOO_SHORT';$checks++
}
foreach($expires in @($null,$false,'1800000400',1800000400.5,0,-1)) {
    Refuses {Assert-SelectionPacketWindow @{expiresUtcSeconds=$expires} $now} 'WAKE_PACKET_EXPIRY_INVALID';$checks++
}
Refuses {Assert-SelectionPacketWindow @{} $now} 'WAKE_PACKET_EXPIRY_INVALID';$checks++
# Verify the guard's real call site precedes input/native/operator effects.
$topCommands=@($ast.FindAll({param($node)
    if($node -isnot [Management.Automation.Language.CommandAst]){return $false}
    $parent=$node.Parent
    while($null -ne $parent){
        if($parent -is [Management.Automation.Language.FunctionDefinitionAst]){return $false}
        $parent=$parent.Parent
    }
    return $true
},$true))
$window=@($topCommands|Where-Object {$_.GetCommandName() -ceq 'Assert-SelectionPacketWindow'})
Need ($window.Count -eq 1) 'EARLY_PACKET_WINDOW_GUARD_MISSING';$checks++
foreach($name in @('Pin','Invoke-Native','Read-Service','Read-Host','New-Item')) {
    $effects=@($topCommands|Where-Object {$_.GetCommandName() -ceq $name})
    Need ($effects.Count -gt 0 -and @($effects|Where-Object {$_.Extent.StartOffset -le $window[0].Extent.StartOffset}).Count -eq 0) 'PACKET_WINDOW_GUARD_AFTER_EFFECT'
    $checks++
}
if($PacketWindowOnly){
    @{state='PASS';checks=$checks;scope='PACKET_WINDOW_AND_REAL_CALL_ORDER_ONLY';nativeChildren=0;profileReads=0;privateKeyReads=0;signatures=0;brokerStarts=0;submissions=0;protectedWrites=0}|ConvertTo-Json -Compress
    return
}
$original=[ordered]@{approvalId='old-approval';expiresUtcSeconds=100;issuedUtcSeconds=1;installGeneration=1
    operation='SELECT_SAME_STATE_RELEASE';policySha256=('a'*64)
    candidate=[ordered]@{sourceCommit=('b'*40);manifest=[ordered]@{packageId='candidate'};independentReview=[ordered]@{receiptSha256=('c'*64)}}
    rollbackAuthority=[ordered]@{mode='REVIEWED_SOURCE_RECONSTRUCTION';release=[ordered]@{sourceCommit=('d'*40)}}
    stateSnapshot=[ordered]@{root=[ordered]@{volumeSerial=17;fileIdHex=('a'*32)};current=[ordered]@{sha256=('e'*64);identity='old-current'};config=[ordered]@{sha256=('f'*64)};control=[ordered]@{sha256=('0'*64)};desired='STOPPED'}
    plannedSelectionSha256=('1'*64)}
$payload=Clone $original
$payload.approvalId='fresh-approval';$payload.issuedUtcSeconds=200;$payload.expiresUtcSeconds=300
$payload.stateSnapshot.control.sha256='2'*64;$payload.stateSnapshot.config.sha256='3'*64
$plan=@{approvalId=$payload.approvalId;expiresUtcSeconds=$payload.expiresUtcSeconds}
Assert-FreshReviewedProposal $payload $original $plan;$checks++
$missingDesired=Clone $payload;$missingDesired.stateSnapshot.Remove('desired')
Refuses {Assert-FreshReviewedProposal $missingDesired $original $plan} 'V3_STATE_SNAPSHOT_SCHEMA_INVALID';$checks++

foreach($mutate in @(
    {param($v)$v.installGeneration=2},
    {param($v)$v.approvalId='old-approval'},
    {param($v)$v.operation='ROLLBACK_SAME_STATE_RELEASE'},
    {param($v)$v.rollbackAuthority.mode='VERIFIED_WORKING_PREVIOUS'}
)){
    $bad=Clone $payload;& $mutate $bad
    Refuses {Assert-FreshReviewedProposal $bad $original $plan} 'V3_FRESH_PURPOSE_REQUIRED';$checks++
}
foreach($mutate in @(
    {param($v)$v.candidate.sourceCommit='4'*40},
    {param($v)$v.candidate.independentReview.receiptSha256='5'*64},
    {param($v)$v.rollbackAuthority.release.sourceCommit='6'*40},
    {param($v)$v.policySha256='7'*64},
    {param($v)$v.plannedSelectionSha256='8'*64}
)){
    $bad=Clone $payload;& $mutate $bad
    Refuses {Assert-FreshReviewedProposal $bad $original $plan} 'V3_REVIEWED_RELEASE_FIELDS_CHANGED';$checks++
}
foreach($mutate in @(
    {param($v)$v.stateSnapshot.root.fileIdHex='9'*32},
    {param($v)$v.stateSnapshot.current.sha256='a'*64}
)){
    $bad=Clone $payload;& $mutate $bad
    Refuses {Assert-FreshReviewedProposal $bad $original $plan} 'V3_REVIEWED_ROOT_OR_LEGACY_ESCROW_CHANGED';$checks++
}
Need-ExplicitMode 'Inspect' $true $false
Need-ExplicitMode 'Select' $false $true
Refuses {Need-ExplicitMode 'Inspect' $false $false} 'V3_EXPLICIT_TRUE_MODE_REQUIRED'
Refuses {Need-ExplicitMode 'Inspect' $true $true} 'V3_EXPLICIT_TRUE_MODE_REQUIRED'
$checks+=4
$schemaReply=[ordered]@{schemaVersion=1;state='WAKE_UNSIGNED_SIGNING_INPUT_VERIFIED_ONLY';payloadSchemaVersion=3;payloadSha256=('a'*64);signingPreimageSha256=('b'*64);readOnly=$true;signatureVerified=$false;stateStoreOpened=$false;serviceStarted=$false;ledgerAdmissionPerformed=$false;resourceQualificationPerformed=$false;installationAuthorized=$false}
$capture=[ordered]@{timedOut=$false;childExited=$true;exitCode=0;stdout=($schemaReply|ConvertTo-Json -Compress)}
Assert-UnsignedSigningPreflight $capture ('a'*64) ('b'*64);$checks++
$refusal=[ordered]@{timedOut=$false;childExited=$true;exitCode=1;stdout='{"error":"WAKE_SIGNING_INPUT_SCHEMA_INVALID"}'}
Refuses {Assert-UnsignedSigningPreflight $refusal ('a'*64) ('b'*64)} 'WAKE_SIGNING_INPUT_SCHEMA_INVALID';$checks++
foreach($field in @('signatureVerified','serviceStarted','installationAuthorized','readOnly')) {
    $bad=Clone $schemaReply;$bad[$field]=!$bad[$field]
    $capture.stdout=$bad|ConvertTo-Json -Compress
    Refuses {Assert-UnsignedSigningPreflight $capture ('a'*64) ('b'*64)} 'V3_UNSIGNED_NATIVE_PREFLIGHT_UNPROVEN_NO_SIGN';$checks++
}
$capture.stdout=$schemaReply|ConvertTo-Json -Compress
Refuses {Assert-UnsignedSigningPreflight $capture ('c'*64) ('b'*64)} 'V3_UNSIGNED_NATIVE_PREFLIGHT_UNPROVEN_NO_SIGN';$checks++
$maintenanceReply=[ordered]@{action='wake_broker_maintenance_preflight';contract='CATDESK_WAKE_BROKER_MAINTENANCE_V1';signedSelectionSubmissionSupported=$true
    broker=@{serviceImageSha256='9535a7185341b8683a01a4920eb5c3823f10c9bbcdaaf715e28554692bc46d3c'};policy=@{policySha256=('a'*64)}
    sameState=@{operatorServiceStartAuthorized=$true;reviewedReconstructionEnabled=$true;reviewerConfigured=$true;sameStateOperationConfigured=$true;installationAuthorized=$false;resourceQualificationPerformed=$false;operation='SELECT_SAME_STATE_RELEASE'}
    approvalSubmitted=$false;installationAttempted=$false;serviceStarted=$false;stateStoreOpened=$false}
$maintenanceCapture=@{timedOut=$false;childExited=$true;exitCode=0;stdout=($maintenanceReply|ConvertTo-Json -Depth 5 -Compress)}
Assert-MaintenancePreflight $maintenanceCapture ('a'*64);$checks++
foreach($mutate in @(
    {param($v)$v.contract='OLD_HOST_OR_UNSUPPORTED_CONTROLLER'},
    {param($v)$v.signedSelectionSubmissionSupported=$false},
    {param($v)$v.signedSelectionSubmissionSupported='true'},
    {param($v)$v.approvalSubmitted=$true},
    {param($v)$v.serviceStarted='false'},
    {param($v)$v.installationAttempted=$true},
    {param($v)$v.stateStoreOpened=$true},
    {param($v)$v.policy.policySha256='b'*64},
    {param($v)$v.broker.serviceImageSha256='c'*64},
    {param($v)$v.sameState.reviewedReconstructionEnabled=$false},
    {param($v)$v.sameState.resourceQualificationPerformed=$true},
    {param($v)$v.sameState.Remove('operatorServiceStartAuthorized')},
    {param($v)$v.Remove('contract')}
)) {
    $bad=Clone $maintenanceReply;& $mutate $bad
    $maintenanceCapture.stdout=$bad|ConvertTo-Json -Depth 5 -Compress
    Refuses {Assert-MaintenancePreflight $maintenanceCapture ('a'*64)} 'V3_MAINTENANCE_PREFLIGHT_UNPROVEN_NO_SIGN';$checks++
}
$maintenanceCapture.stdout='{"status":"attention"}'
Refuses {Assert-MaintenancePreflight $maintenanceCapture ('a'*64)} 'V3_MAINTENANCE_PREFLIGHT_UNPROVEN_NO_SIGN';$checks++
$maintenanceCapture.stdout=$maintenanceReply|ConvertTo-Json -Depth 5 -Compress
$maintenanceCapture.exitCode=2
Refuses {Assert-MaintenancePreflight $maintenanceCapture ('a'*64)} 'V3_MAINTENANCE_PREFLIGHT_UNPROVEN_NO_SIGN';$checks++
$maintenanceTop=@($topCommands|Where-Object {$_.GetCommandName() -ceq 'Assert-MaintenancePreflight'})
$promptTop=@($topCommands|Where-Object {$_.GetCommandName() -ceq 'Read-Host'})
Need ($maintenanceTop.Count -eq 1 -and $maintenanceTop[0].Extent.StartOffset -lt ($promptTop.Extent.StartOffset|Measure-Object -Minimum).Minimum) 'MAINTENANCE_CAPABILITY_NOT_PROVED_BEFORE_OPERATOR_PROMPT';$checks++
$nativeDefinition=@($ast.FindAll({param($n)$n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -ceq 'Invoke-Native'},$true))[0]
try {
    $maintenanceImage='C:\qualified\catdesk.exe';$script:SubmissionShimCalls=0
    function Invoke-Native([string[]]$argv,[int]$milliseconds,[string]$image) {
        $script:SubmissionShimCalls++
        Need ($image -ceq 'C:\qualified\catdesk.exe' -and $milliseconds -eq 200000) 'SUBMISSION_WRONG_IMAGE_OR_DEADLINE'
        Need (($argv -join '|') -ceq ('operator|wake-broker|submit-signed-selection|--approval-file|C:\fixture\an envelope.json|--expected-approval-sha256|'+('d'*64))) 'SUBMISSION_ARGS_OR_EXACT_DIGEST_CHANGED'
        return @{timedOut=$false;childExited=$true;exitCode=1;stdout='{"error":"WAKE_SAME_STATE_RESULT_UNKNOWN_NO_RETRY"}'}
    }
    $once=Invoke-MaintenanceSubmission 'C:\fixture\an envelope.json' ('d'*64)
    Need ($script:SubmissionShimCalls -eq 1) 'MAINTENANCE_CLIENT_RETRIED';$checks++
    Refuses {Assert-SelectionSubmission $once} 'WAKE_SAME_STATE_RESULT_UNKNOWN_NO_RETRY';$checks++
}finally{. ([scriptblock]::Create($nativeDefinition.Extent.Text))}
$nativeFailure=[ordered]@{timedOut=$false;childExited=$true;exitCode=1;stdout='{"error":"WAKE_SAME_STATE_RESULT_UNKNOWN_NO_RETRY"}'}
Refuses {Assert-SelectionSubmission $nativeFailure} 'WAKE_SAME_STATE_RESULT_UNKNOWN_NO_RETRY';$checks++
$nativeFailure.stdout='{"error":"HOST_INSTALL_ACCESS_DENIED"}'
Refuses {Assert-SelectionSubmission $nativeFailure} 'HOST_INSTALL_ACCESS_DENIED';$checks++
foreach($wire in @(
    '{"error":"private fixture path"}',
    '{"error":"HOST_INSTALL_ACCESS_DENIED","error":"HOST_INSTALL_ACCESS_DENIED"}',
    '{"error":"HOST_INSTALL_ACCESS_DENIED","extra":"private fixture body"}',
    '{"ERROR":"HOST_INSTALL_ACCESS_DENIED"}',
    'not-json'
)) {
    $nativeFailure.stdout=$wire
    Refuses {Assert-SelectionSubmission $nativeFailure} 'V3_SUBMISSION_UNPROVEN_NO_RETRY';$checks++
}
$nativeFailure.stdout='{"error":"HOST_INSTALL_ACCESS_DENIED"}'
$nativeFailure.timedOut=$true
Refuses {Assert-SelectionSubmission $nativeFailure} 'V3_SUBMISSION_UNPROVEN_NO_RETRY';$checks++
$nativeFailure.timedOut=$false;$nativeFailure.childExited=$false
Refuses {Assert-SelectionSubmission $nativeFailure} 'V3_SUBMISSION_UNPROVEN_NO_RETRY';$checks++
$nativeFailure.childExited=$true;$nativeFailure.exitCode=$null
Refuses {Assert-SelectionSubmission $nativeFailure} 'V3_SUBMISSION_UNPROVEN_NO_RETRY';$checks++
Refuses {Assert-SelectionSubmission ([ordered]@{exitCode=1;stdout='{}'})} 'V3_SUBMISSION_UNPROVEN_NO_RETRY';$checks++
foreach($invalidExit in @('1',$false,([long][int]::MaxValue+1))) {
    $nativeFailure.exitCode=$invalidExit
    Refuses {Assert-SelectionSubmission $nativeFailure} 'V3_SUBMISSION_UNPROVEN_NO_RETRY';$checks++
}
$nativeFailure.exitCode=1;$nativeFailure.stdout='x'*65537
Refuses {Assert-SelectionSubmission $nativeFailure} 'V3_SUBMISSION_UNPROVEN_NO_RETRY';$checks++
$nativeFailure.exitCode=0;$nativeFailure.stdout='{}'
Assert-SelectionSubmission $nativeFailure;$checks++
# Exit zero only retains the original caller's separate bound COMPLETE checks.
$fixture=Join-Path ([IO.Path]::GetTempPath()) ('catdesk-first-selection-'+[Guid]::NewGuid().ToString('N'))
$null=[IO.Directory]::CreateDirectory($fixture)
try{
    $file=Join-Path $fixture 'packet.json'
    $packet=[ordered]@{schemaVersion=1;purpose='FRESH_REVIEWED_FIRST_SELECTION_REUSE_EXACT_INTAKE';retainedInputDirectory=$fixture
        readOnlyPreflightImage=(Join-Path $fixture 'no-image.exe');readOnlyPreflightSha256=('a'*64)
        readOnlyPreflightSourceCommit='2e4e3645d316380e6578c68c3aaa048b091d6e91'
        maintenanceSubmitImage=(Join-Path $fixture 'catdesk.exe');maintenanceSubmitSha256=('e'*64)
        maintenanceSubmitSourceCommit='78eef2a7837a53192172ac2e3d4014fba0441b0d'
        payloadSha256=('b'*64);preimageSha256=('c'*64);signerSha256=('d'*64)
        approvalId='wake-first-selection-recovery-nov29-1795968000';expiresUtcSeconds=1796054400}
    function Save-Packet($value){[IO.File]::WriteAllText($file,($value|ConvertTo-Json -Compress),[Text.UTF8Encoding]::new($false));(Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant()}
    $hash=Save-Packet $packet
    Refuses {& $source -PacketPath $file -PacketSha256 ('0'*64) -VerifyInputsOnly} 'WAKE_PACKET_HASH_CHANGED';$checks++
    $bad=Clone $packet;$bad.purpose='INSTALL_WITHOUT_REVIEW';$hash=Save-Packet $bad
    Refuses {& $source -PacketPath $file -PacketSha256 $hash -VerifyInputsOnly} 'WAKE_PACKET_SCOPE_INVALID';$checks++
    $bad=Clone $packet;$bad.extra='unexpected';$hash=Save-Packet $bad
    Refuses {& $source -PacketPath $file -PacketSha256 $hash -VerifyInputsOnly} 'WAKE_PACKET_SCOPE_INVALID';$checks++
    $bad=Clone $packet;$bad.payloadSha256='invalid';$hash=Save-Packet $bad
    Refuses {& $source -PacketPath $file -PacketSha256 $hash -VerifyInputsOnly} 'WAKE_PACKET_HASH_INVALID';$checks++
    $bad=Clone $packet;$bad.maintenanceSubmitSourceCommit='0'*40;$hash=Save-Packet $bad
    Refuses {& $source -PacketPath $file -PacketSha256 $hash -VerifyInputsOnly} 'WAKE_PACKET_SCOPE_INVALID';$checks++
    $bad=Clone $packet;$bad.maintenanceSubmitImage=Join-Path $fixture 'CatDeskWakeHost.exe';$hash=Save-Packet $bad
    Refuses {& $source -PacketPath $file -PacketSha256 $hash -VerifyInputsOnly} 'WAKE_MAINTENANCE_CONTROLLER_ROLE_REQUIRED';$checks++
    Need (@(Get-ChildItem -LiteralPath $fixture -Force).Count -eq 1) 'INERT_REFUSAL_CREATED_ATTEMPT'
    # Actual Windows file/ancestor retention, not a mocked hash check.
    $metadata=Join-Path $PSScriptRoot 'catdesk-dev-local-target-native.ps1'
    $mt=$null;$me=$null
    $ma=[Management.Automation.Language.Parser]::ParseFile($metadata,[ref]$mt,[ref]$me)
    Need ($me.Count -eq 0) 'TEST_METADATA_PARSE_FAILED'
    $md=@($ma.FindAll({param($n)$n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -ceq 'Initialize-DevLocalTargetMetadata'},$true))
    Need ($md.Count -eq 1) 'TEST_METADATA_DEFINITION_INVALID'
    . ([scriptblock]::Create($md[0].Extent.Text))
    Initialize-DevLocalTargetMetadata
    $parent=Join-Path $fixture 'consumed-parent';$moved=Join-Path $fixture 'consumed-parent-moved'
    foreach($path in @($parent,$moved)) {
        Need ([IO.Path]::GetFullPath($path).StartsWith([IO.Path]::GetFullPath($fixture)+[IO.Path]::DirectorySeparatorChar,[StringComparison]::OrdinalIgnoreCase)) 'TEST_MOVE_OUTSIDE_FIXTURE'
    }
    $null=[IO.Directory]::CreateDirectory($parent)
    $consumed=Join-Path $parent 'held.txt';[IO.File]::WriteAllText($consumed,'frozen-input')
    $script:ConsumedInputPins=@{}
    $script:ConsumptionScope=[CatDesk.DevLocalTarget.ReadOnlyScope]::new()
    Pin $consumed (Get-FileHash -LiteralPath $consumed -Algorithm SHA256).Hash.ToLowerInvariant()
    Need ((Read-PinnedText $consumed) -ceq 'frozen-input') 'PINNED_BYTES_NOT_CONSUMED';$checks++
    $blocked=$false
    try{[IO.File]::WriteAllText($consumed,'replacement')}catch{$blocked=$true}
    Need $blocked 'HELD_INPUT_WRITE_NOT_DENIED';$checks++
    $blocked=$false
    try{[IO.File]::Move($consumed,(Join-Path $parent 'other.txt'))}catch{$blocked=$true}
    Need $blocked 'HELD_INPUT_RENAME_NOT_DENIED';$checks++
    $blocked=$false
    try{[IO.Directory]::Move($parent,$moved)}catch{$blocked=$true}
    Need $blocked 'HELD_INPUT_PARENT_RENAME_NOT_DENIED';$checks++
    $script:ConsumptionScope.Dispose();$script:ConsumptionScope=$null
    foreach($entry in $script:ConsumedInputPins.Values){$entry.Stream.Dispose()}
    $script:ConsumedInputPins=@{}
    [IO.File]::WriteAllText($consumed,'permitted-after-release')
    Need ([IO.File]::ReadAllText($consumed) -ceq 'permitted-after-release') 'RELEASED_INPUT_STILL_BLOCKED';$checks++
    [IO.File]::Delete($consumed);[IO.Directory]::Delete($parent)
    $hostImage=(Get-Process -Id $PID).Path
    $reply=Invoke-Native -argv @('-NoProfile','-NonInteractive','-Command','[Console]::Out.Write("fixture-refusal");[Console]::Error.Write("fixture-stderr");exit 27') -milliseconds 10000 -image $hostImage
    Need (!$reply.timedOut -and $reply.childExited -and $reply.exitCode -eq 27 -and $reply.stdout -ceq 'fixture-refusal' -and $reply.stderr -ceq 'fixture-stderr' -and $reply.processId -gt 0 -and $reply.processCreatedUtc) 'NATIVE_REFUSAL_EVIDENCE_LOST';$checks++
    $reply=Invoke-Native -argv @('-NoProfile','-NonInteractive','-Command','Start-Sleep -Seconds 10') -milliseconds 100 -image $hostImage
    Need ($reply.timedOut -and $reply.childExited -and $null -eq $reply.exitCode -and $reply.processId -gt 0) 'OWNED_TIMEOUT_NOT_PROVED';$checks++
    Need (@(Get-ChildItem -LiteralPath $fixture -Force).Count -eq 1) 'FIXTURE_UNEXPECTED_WRITES'
    @{state='PASS';checks=$checks;actualOwnedWindowsChildren=2;cleanupVerified=$true;operatorProfileReads=0;privateKeyReads=0;signatures=0;brokerStarts=0;submissions=0;protectedWrites=0}|ConvertTo-Json -Compress
}finally{
    if(Get-Variable -Name ConsumptionScope -Scope Script -ErrorAction SilentlyContinue){if($null -ne $script:ConsumptionScope){$script:ConsumptionScope.Dispose()}}
    if(Get-Variable -Name ConsumedInputPins -Scope Script -ErrorAction SilentlyContinue){foreach($entry in $script:ConsumedInputPins.Values){$entry.Stream.Dispose()}}
    foreach($leaf in @('consumed-parent','consumed-parent-moved')){
        $owned=Join-Path $fixture $leaf
        foreach($fileName in @('held.txt','other.txt')){$ownedFile=Join-Path $owned $fileName;if(Test-Path -LiteralPath $ownedFile){[IO.File]::Delete($ownedFile)}}
        if(Test-Path -LiteralPath $owned){[IO.Directory]::Delete($owned)}
    }
    if(Test-Path -LiteralPath (Join-Path $fixture 'packet.json')){[IO.File]::Delete((Join-Path $fixture 'packet.json'))}
    [IO.Directory]::Delete($fixture)
}
