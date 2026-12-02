#Requires -Version 7.5
[CmdletBinding(DefaultParameterSetName='Inspect')]
param(
    [Parameter(Mandatory)][string]$PacketPath,
    [Parameter(Mandatory)][ValidatePattern('^[a-f0-9]{64}$')][string]$PacketSha256,
    [Parameter(Mandatory,ParameterSetName='Inspect')][switch]$VerifyInputsOnly,
    [Parameter(Mandatory,ParameterSetName='Select')][switch]$Execute
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
# Continue the existing signed first-selection procedure using its retained
# exact protected intake. This is not a retry of the old envelope and never
# stages, removes, replaces, or edits protected intake files.
if (![IO.Path]::IsPathRooted($PacketPath)) { throw 'WAKE_PACKET_ABSOLUTE_PATH_REQUIRED' }
$packetFile = Get-Item -LiteralPath $PacketPath -Force -ErrorAction Stop
if ($packetFile -isnot [IO.FileInfo] -or ($packetFile.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    throw 'WAKE_PACKET_FILE_UNPROVEN'
}
$packetPin = [IO.File]::Open($packetFile.FullName,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::Read)
$script:ConsumedInputPins=@{}
$script:ConsumptionScope=$null
try {
if ((Get-FileHash -InputStream $packetPin -Algorithm SHA256).Hash.ToLowerInvariant() -cne $PacketSha256) {
    throw 'WAKE_PACKET_HASH_CHANGED'
}
$packetPin.Position=0
$reader=[IO.StreamReader]::new($packetPin,[Text.Encoding]::UTF8,$true,4096,$true)
try { $packetText=$reader.ReadToEnd() } finally { $reader.Dispose() }
if ($packetText.Length -gt 16384) { throw 'WAKE_PACKET_TOO_LARGE' }
$plan=$packetText | ConvertFrom-Json -AsHashtable -DateKind String
$fields=@('approvalId','expiresUtcSeconds','maintenanceSubmitImage','maintenanceSubmitSha256','maintenanceSubmitSourceCommit','payloadSha256','preimageSha256','purpose','readOnlyPreflightImage','readOnlyPreflightSha256','readOnlyPreflightSourceCommit','retainedInputDirectory','schemaVersion','signerSha256')
if ((($plan.Keys|Sort-Object) -join '|') -cne (($fields|Sort-Object) -join '|') -or
    $plan.schemaVersion -ne 1 -or $plan.purpose -cne 'FRESH_REVIEWED_FIRST_SELECTION_REUSE_EXACT_INTAKE' -or
    $plan.readOnlyPreflightSourceCommit -cne '2e4e3645d316380e6578c68c3aaa048b091d6e91' -or
    $plan.maintenanceSubmitSourceCommit -cne '78eef2a7837a53192172ac2e3d4014fba0441b0d' -or
    $plan.approvalId -cnotmatch '^wake-first-selection-recovery-nov29-[0-9]{10}$') {
    throw 'WAKE_PACKET_SCOPE_INVALID'
}
foreach($name in @('payloadSha256','preimageSha256','readOnlyPreflightSha256','maintenanceSubmitSha256','signerSha256')) {
    if ($plan[$name] -isnot [string] -or $plan[$name] -cnotmatch '^[a-f0-9]{64}$') { throw 'WAKE_PACKET_HASH_INVALID' }
}
foreach($name in @('retainedInputDirectory','readOnlyPreflightImage','maintenanceSubmitImage')) {
    if ($plan[$name] -isnot [string] -or ![IO.Path]::IsPathRooted($plan[$name]) -or $plan[$name] -match '[\x00-\x1f]') {
        throw 'WAKE_PACKET_PATH_INVALID'
    }
}
if ([IO.Path]::GetFileName($plan.maintenanceSubmitImage) -ine 'catdesk.exe') { throw 'WAKE_MAINTENANCE_CONTROLLER_ROLE_REQUIRED' }
$packet=$packetFile.DirectoryName
$root=[IO.Path]::GetFullPath($plan.retainedInputDirectory)
$attempt=Join-Path $packet 'operator-selection-attempt'
$hostImage=Join-Path $root '../nov21-wake-bootstrap-fixed-host-review/CatDeskWakeHost.exe'
$hostHash='95c312ce9432afafae7bcda138e4282be7cf1ed63c1af5b555156318bdedb830'
$readOnlyImage=[IO.Path]::GetFullPath($plan.readOnlyPreflightImage)
$maintenanceImage=[IO.Path]::GetFullPath($plan.maintenanceSubmitImage)
$policyPath='C:\ProgramData\CatDesk\WakeProtectedInstallV1\broker-policy.json'
$fixed='C:\ProgramData\CatDesk\WakeSubmissionV1'
$broker='CatDeskWakeInstallBroker'
$payloadSha=$plan.payloadSha256
$preimageSha=$plan.preimageSha256
$policySha='6508ffc30ade16dddf0de652d56c9fbb6d9ff3d3cbef492c8caa733560517dc9'
$metadata=Join-Path $root '../../../CatDesk-wake-lifecycle-nov14/scripts/catdesk-dev-local-target-native.ps1'
$signer=Join-Path $packet 'sign-reviewed-selection-operator-only.py'
$python=Join-Path ([Environment]::GetFolderPath('UserProfile')) 'AppData\Local\Python\pythoncore-3.14-64\python.exe'
$review='972db6d20c5778fd26500cd406ca28322bd0edca3e8fcee5f1868e27a54fb1de'

function Need([bool]$condition,[string]$code) { if (!$condition) { throw $code } }
function Need-ExplicitMode([string]$parameterSet,[bool]$inspect,[bool]$select) {
    Need (($parameterSet -ceq 'Inspect' -and $inspect -and !$select) -or
        ($parameterSet -ceq 'Select' -and $select -and !$inspect)) 'V3_EXPLICIT_TRUE_MODE_REQUIRED'
}
function Assert-SelectionPacketWindow([Collections.IDictionary]$packet,[long]$nowUtcSeconds) {
    # Check the already hash-bound packet before inspecting any protected input
    # or launching the native schema reader. Payload equality is checked later.
    Need ($null -ne $packet -and $packet.Contains('expiresUtcSeconds')) 'WAKE_PACKET_EXPIRY_INVALID'
    $expires=$packet.expiresUtcSeconds
    Need (($expires -is [int] -or $expires -is [long]) -and $expires -gt 0) 'WAKE_PACKET_EXPIRY_INVALID'
    Need ($expires -gt $nowUtcSeconds) 'V3_PACKET_EXPIRED_NO_SIGN'
    Need (($expires - $nowUtcSeconds) -gt 300) 'V3_VALIDITY_TOO_SHORT'
}
function Hash([string]$path) { (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant() }
function Pin([string]$path,[string]$expected) {
    $full=[IO.Path]::GetFullPath($path)
    if($script:ConsumedInputPins.ContainsKey($full)) {
        Need ($script:ConsumedInputPins[$full].Sha256 -ceq $expected) 'V3_FROZEN_INPUT_CHANGED'
        return
    }
    $item=Get-Item -LiteralPath $full -Force -ErrorAction Stop
    Need ($item -is [IO.FileInfo] -and !($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) 'V3_FROZEN_INPUT_UNSAFE'
    $held=[IO.File]::Open($full,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::Read)
    try {
        $actual=(Get-FileHash -InputStream $held -Algorithm SHA256).Hash.ToLowerInvariant()
        Need ($actual -ceq $expected) 'V3_FROZEN_INPUT_CHANGED'
        if($null -ne $script:ConsumptionScope) {
            Need ($script:ConsumptionScope.File($full,268435456,$false).Sha256 -ceq $expected) 'V3_FROZEN_INPUT_CHANGED'
        }
        $held.Position=0
        $script:ConsumedInputPins[$full]=@{Stream=$held;Sha256=$actual}
        $held=$null
    } finally { if($null -ne $held){$held.Dispose()} }
}
function Read-PinnedText([string]$path) {
    $full=[IO.Path]::GetFullPath($path)
    Need ($script:ConsumedInputPins.ContainsKey($full)) 'V3_INPUT_NOT_RETAINED'
    $held=$script:ConsumedInputPins[$full].Stream
    $held.Position=0
    $reader=[IO.StreamReader]::new($held,[Text.Encoding]::UTF8,$true,4096,$true)
    try { return $reader.ReadToEnd() } finally { $reader.Dispose();$held.Position=0 }
}
function Read-Json([string]$path) {
    $full=[IO.Path]::GetFullPath($path)
    if($script:ConsumedInputPins.ContainsKey($full)){return (Read-PinnedText $full)|ConvertFrom-Json -AsHashtable -DateKind String}
    Get-Content -LiteralPath $full -Raw | ConvertFrom-Json -AsHashtable -DateKind String
}
function Write-Record([string]$name,$value,[string]$directory=$attempt) {
    $file = [IO.File]::Open((Join-Path $directory $name),[IO.FileMode]::CreateNew,[IO.FileAccess]::Write,[IO.FileShare]::Read)
    try { $file.Write([Text.Encoding]::UTF8.GetBytes(($value | ConvertTo-Json -Depth 7 -Compress))); $file.Flush($true) }
    finally { $file.Dispose() }
}
function Read-Service { Get-CimInstance Win32_Service -Filter "Name='$broker'" -OperationTimeoutSec 4 }
function Wait-NaturalBrokerStop([int]$seconds) {
    $clock=[Diagnostics.Stopwatch]::StartNew()
    do {
        $s = Read-Service
        if ($s.State -ceq 'Stopped' -and $s.ProcessId -eq 0) { return $s }
        Start-Sleep -Milliseconds 350
    } while ($clock.Elapsed.TotalSeconds -lt $seconds)
    return $s
}
function Need-CurrentState {
    Assert-SelectionPacketWindow $payload ([DateTimeOffset]::UtcNow.ToUnixTimeSeconds())
    Pin $policyPath $policySha
    $s = Read-Service
    Need ($s.State -ceq 'Stopped' -and $s.ProcessId -eq 0) 'V3_BROKER_OWNER_NOT_STOPPED'
    Need (@(Get-CimInstance Win32_Process -Filter "Name='CatDeskWakeHost.exe'" -OperationTimeoutSec 4).Count -eq 0) 'V3_WAKE_OWNER_PRESENT'
    $ledger = @(Get-ChildItem -LiteralPath (Split-Path -Parent $policyPath) -Force | Sort-Object Name | Select-Object -ExpandProperty Name)
    Need (($ledger -join '|') -ceq 'broker-policy.json|install-ledger.lock') 'V3_FIRST_GENERATION_NOT_PRISTINE'
    $scope = [CatDesk.DevLocalTarget.ReadOnlyScope]::new()
    try {
        $identity = $scope.Directory($policy.sameStateRoot.path,$false)
        Need ([Convert]::ToUInt64($identity.Volume,16) -eq $payload.stateSnapshot.root.volumeSerial -and
            $identity.Identity.Substring(16) -ceq $payload.stateSnapshot.root.fileIdHex) 'V3_PINNED_STATE_ROOT_CHANGED'
        foreach ($leaf in @('current','control','config')) {
            $actual = $scope.File((Join-Path $policy.sameStateRoot.path ($leaf+'.json')),65536,$false)
            $expected = $payload.stateSnapshot[$leaf]
            Need ($actual.Sha256 -ceq $expected.sha256 -and [Convert]::ToUInt64($actual.Volume,16) -eq $expected.identity.volumeSerial -and
                $actual.Identity.Substring(16) -ceq $expected.identity.fileIdHex) 'V3_PINNED_STATE_FILE_CHANGED'
        }
    } finally { $scope.Dispose() }
}
function Read-Inventory([string]$directory) {
    $items = Get-ChildItem -LiteralPath $directory -Force
    foreach ($item in $items) {
        Need (!$item.PSIsContainer -and !($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) 'V3_INTAKE_ENTRY_UNSAFE'
        $item.Name
    }
}
function Test-ExactIntake([string]$directory) {
    $expected = @('candidate','previous','receipts')
    if ($directory -ine $root) {
        $children = @(Get-ChildItem -LiteralPath $directory -Force | Sort-Object Name)
        Need (($children.Name -join '|') -ceq ($expected -join '|') -and
            @($children | Where-Object { !$_.PSIsContainer -or ($_.Attributes -band [IO.FileAttributes]::ReparsePoint) }).Count -eq 0) 'V3_STAGE_DIRECTORIES_CHANGED'
    }
    foreach ($role in $expected) {
        $actual = @(Read-Inventory (Join-Path $directory $role) | Sort-Object)
        Need (($actual -join '|') -ceq (@($intake[$role].Keys | Sort-Object) -join '|')) 'V3_STAGE_INVENTORY_CHANGED'
        foreach ($leaf in $intake[$role].Keys) { Pin (Join-Path $directory "$role/$leaf") $intake[$role][$leaf] }
    }
}
function Invoke-Native([string[]]$argv,[int]$milliseconds,[string]$image=$hostImage) {
    $info = [Diagnostics.ProcessStartInfo]::new([IO.Path]::GetFullPath($image))
    $info.UseShellExecute=$false; $info.CreateNoWindow=$true
    $info.RedirectStandardOutput=$true; $info.RedirectStandardError=$true
    foreach ($value in $argv) { $info.ArgumentList.Add($value) }
    $child = [Diagnostics.Process]::Start($info)
    $childId=$child.Id
    $childCreated=$child.StartTime.ToUniversalTime().ToString('o')
    try {
        $out = $child.StandardOutput.ReadToEndAsync()
        $err = $child.StandardError.ReadToEndAsync()
        if (!$child.WaitForExit($milliseconds)) {
            try { $child.Kill($true) } catch {}
            $exited = $child.WaitForExit(5000)
            return [ordered]@{outputModel='TRUSTED_FIXED_NATIVE_CLI';universalDescendantExitProved=$false;processId=$childId;processCreatedUtc=$childCreated;timedOut=$true;childExited=$exited;exitCode=$null;stdout=$null;stderr=$null}
        }
        Need ([Threading.Tasks.Task]::WaitAll([Threading.Tasks.Task[]]@($out,$err),3000)) 'V3_NATIVE_STREAMS_UNVERIFIED'
        $stdout=$out.GetAwaiter().GetResult(); $stderr=$err.GetAwaiter().GetResult()
        Need ($stdout.Length -le 65536 -and $stderr.Length -le 65536) 'V3_NATIVE_OUTPUT_BOUNDS'
        return [ordered]@{outputModel='TRUSTED_FIXED_NATIVE_CLI';universalDescendantExitProved=$false;processId=$childId;processCreatedUtc=$childCreated;timedOut=$false;childExited=$true;exitCode=$child.ExitCode;stdout=$stdout;stderr=$stderr}
    } finally { $child.Dispose() }
}
function Invoke-MaintenanceSubmission([string]$approval,[string]$expectedSha256) {
    # The legacy guard remains unchanged. A Host-named client would itself be
    # a live legacy actor while awaiting the result. Use the qualified existing
    # controller's in-process native client, once; never rename or exempt a Host.
    Invoke-Native -argv @('operator','wake-broker','submit-signed-selection','--approval-file',$approval,'--expected-approval-sha256',$expectedSha256) -milliseconds 200000 -image $maintenanceImage
}
function Assert-MaintenancePreflight([Collections.IDictionary]$check,[string]$policyDigest) {
    $code='V3_MAINTENANCE_PREFLIGHT_UNPROVEN_NO_SIGN'
    foreach($field in @('timedOut','childExited','exitCode','stdout')) { Need ($check.Contains($field)) $code }
    Need ($check.timedOut -is [bool] -and !$check.timedOut -and $check.childExited -is [bool] -and $check.childExited -and
        ($check.exitCode -is [int] -or $check.exitCode -is [long]) -and $check.exitCode -eq 0 -and
        $check.stdout -is [string] -and $check.stdout.Length -le 65536) $code
    $reply=$null
    try { $reply=$check.stdout|ConvertFrom-Json -AsHashtable -DateKind String -ErrorAction Stop } catch {}
    $keys=@('action','approvalSubmitted','broker','contract','installationAttempted','policy','sameState','serviceStarted','signedSelectionSubmissionSupported','stateStoreOpened')
    Need ($reply -is [Collections.IDictionary] -and (($reply.Keys|Sort-Object)-join '|') -ceq (($keys|Sort-Object)-join '|')) $code
    Need ($reply.action -ceq 'wake_broker_maintenance_preflight' -and $reply.contract -ceq 'CATDESK_WAKE_BROKER_MAINTENANCE_V1') $code
    foreach($field in @('approvalSubmitted','installationAttempted','serviceStarted','stateStoreOpened')) {
        Need ($reply[$field] -is [bool] -and !$reply[$field]) $code
    }
    Need ($reply.signedSelectionSubmissionSupported -is [bool] -and $reply.signedSelectionSubmissionSupported) $code
    Need ($reply.policy -is [Collections.IDictionary] -and $reply.policy.Contains('policySha256') -and $reply.policy.policySha256 -ceq $policyDigest -and
        $reply.broker -is [Collections.IDictionary] -and $reply.broker.Contains('serviceImageSha256') -and
        $reply.broker.serviceImageSha256 -ceq '9535a7185341b8683a01a4920eb5c3823f10c9bbcdaaf715e28554692bc46d3c') $code
    Need ($reply.sameState -is [Collections.IDictionary]) $code
    foreach($field in @('operatorServiceStartAuthorized','reviewedReconstructionEnabled','reviewerConfigured','sameStateOperationConfigured')) {
        Need ($reply.sameState.Contains($field) -and $reply.sameState[$field] -is [bool] -and $reply.sameState[$field]) $code
    }
    foreach($field in @('installationAuthorized','resourceQualificationPerformed')) {
        Need ($reply.sameState.Contains($field) -and $reply.sameState[$field] -is [bool] -and !$reply.sameState[$field]) $code
    }
    Need ($reply.sameState.Contains('operation') -and $reply.sameState.operation -ceq 'SELECT_SAME_STATE_RELEASE') $code
}
function Assert-UnsignedSigningPreflight([Collections.IDictionary]$check,[string]$payloadDigest,[string]$preimageDigest) {
    foreach($field in @('timedOut','childExited','exitCode','stdout')) {
        Need ($check.Contains($field)) 'V3_UNSIGNED_NATIVE_PREFLIGHT_UNPROVEN_NO_SIGN'
    }
    $reply=$null
    try { $reply=$check.stdout|ConvertFrom-Json -ErrorAction Stop } catch {}
    if($check.exitCode -ne 0 -and !$check.timedOut -and $check.childExited -and $null -ne $reply) {
        $errorField=$reply.PSObject.Properties['error']
        if($null -ne $errorField -and $errorField.Value -is [string] -and $errorField.Value -cmatch '^[A-Z_0-9]{3,96}$') {
            throw $errorField.Value
        }
    }
    Need (!$check.timedOut -and $check.childExited -and $check.exitCode -eq 0 -and $null -ne $reply) 'V3_UNSIGNED_NATIVE_PREFLIGHT_UNPROVEN_NO_SIGN'
    foreach($entry in @(@('schemaVersion',1),@('state','WAKE_UNSIGNED_SIGNING_INPUT_VERIFIED_ONLY'),@('payloadSchemaVersion',3),@('payloadSha256',$payloadDigest),@('signingPreimageSha256',$preimageDigest))) {
        $field=$reply.PSObject.Properties[$entry[0]]
        Need ($null -ne $field -and $field.Value -ceq $entry[1]) 'V3_UNSIGNED_NATIVE_PREFLIGHT_UNPROVEN_NO_SIGN'
    }
    foreach($name in @('readOnly','signatureVerified','stateStoreOpened','serviceStarted','ledgerAdmissionPerformed','resourceQualificationPerformed','installationAuthorized')) {
        $field=$reply.PSObject.Properties[$name]
        Need ($null -ne $field -and $field.Value -is [bool] -and $field.Value -eq ($name -ceq 'readOnly')) 'V3_UNSIGNED_NATIVE_PREFLIGHT_UNPROVEN_NO_SIGN'
    }
}
function Assert-SelectionSubmission([Collections.IDictionary]$result) {
    foreach($name in @('timedOut','childExited','exitCode','stdout')) {
        Need ($result.Contains($name)) 'V3_SUBMISSION_UNPROVEN_NO_RETRY'
    }
    Need ($result.timedOut -is [bool] -and !$result.timedOut -and
        $result.childExited -is [bool] -and $result.childExited -and
        ($result.exitCode -is [int] -or $result.exitCode -is [long]) -and
        $result.exitCode -ge [int]::MinValue -and $result.exitCode -le [int]::MaxValue -and
        $result.stdout -is [string] -and $result.stdout.Length -le 65536) 'V3_SUBMISSION_UNPROVEN_NO_RETRY'
    if ($result.exitCode -eq 0) { return }
    # Report only fixed native categories. This never authorizes resubmission,
    # changes a receipt, or exports arbitrary stdout/stderr.
    $allowed=@('WAKE_SAME_STATE_RESULT_UNKNOWN_NO_RETRY',
        'WAKE_SAME_STATE_CANDIDATE_INTAKE_UNAVAILABLE',
        'WAKE_SAME_STATE_REVIEW_INTAKE_UNAVAILABLE',
        'WAKE_SAME_STATE_REVIEW_INTAKE_UNTRUSTED',
        'WAKE_SAME_STATE_RECEIPT_MISMATCH',
        'WAKE_SAME_STATE_RECEIPT_SEMANTICS_INVALID',
        'HOST_INSTALL_ACCESS_DENIED','HOST_INSTALL_ALREADY_RUNNING',
        'HOST_INSTALL_LEASE_UNAVAILABLE')
    $code=$null;$document=$null
    try {
        if($result.stdout -is [string] -and $result.stdout.Length -le 65536) {
            $document=[System.Text.Json.JsonDocument]::Parse([string]$result.stdout)
            $element=$document.RootElement
            if($element.ValueKind -eq [System.Text.Json.JsonValueKind]::Object) {
                $fields=@($element.EnumerateObject())
                if($fields.Count -eq 1 -and $fields[0].Name -ceq 'error' -and
                    $fields[0].Value.ValueKind -eq [System.Text.Json.JsonValueKind]::String) {
                    $value=$fields[0].Value.GetString()
                    if($value -cin $allowed){$code=$value}
                }
            }
        }
    } catch {
        # Unparseable or ambiguous output remains unknown.
    } finally { if($null -ne $document){$document.Dispose()} }
    if($null -ne $code){throw $code}
    throw 'V3_SUBMISSION_UNPROVEN_NO_RETRY'
}
function Assert-PrivateStage([string]$path) {
    $acl = Get-Acl -LiteralPath $path
    $raw = [Security.AccessControl.RawSecurityDescriptor]::new($acl.GetSecurityDescriptorBinaryForm(),0)
    Need ($raw.Owner.Value -ceq 'S-1-5-32-544' -and $acl.AreAccessRulesProtected -and
        $raw.DiscretionaryAcl.Count -eq 2) 'V3_FIXED_INTAKE_SECURITY_UNPROVEN'
    $entries = @($raw.DiscretionaryAcl | ForEach-Object {
        Need ($_.AceType -eq [Security.AccessControl.AceType]::AccessAllowed -and
            [int]$_.AceFlags -eq 3 -and ($_.AccessMask -eq 0x1f01ff -or $_.AccessMask -eq 0x10000000)) 'V3_FIXED_INTAKE_SECURITY_UNPROVEN'
        $_.SecurityIdentifier.Value
    } | Sort-Object)
    Need (($entries -join '|') -ceq 'S-1-5-18|S-1-5-32-544') 'V3_FIXED_INTAKE_SECURITY_UNPROVEN'
}

function Assert-FreshReviewedProposal($payload,$original,$plan) {
Need ((($payload.stateSnapshot.Keys|Sort-Object) -join '|') -ceq (($original.stateSnapshot.Keys|Sort-Object) -join '|') -and
    $payload.stateSnapshot.Contains('desired') -and $payload.stateSnapshot.desired -ceq 'STOPPED') 'V3_STATE_SNAPSHOT_SCHEMA_INVALID'
Need ($payload.approvalId -ceq $plan.approvalId -and $payload.expiresUtcSeconds -eq $plan.expiresUtcSeconds -and
    $payload.approvalId -cne $original.approvalId -and $payload.installGeneration -eq 1 -and
    $payload.operation -ceq 'SELECT_SAME_STATE_RELEASE' -and $payload.rollbackAuthority.mode -ceq 'REVIEWED_SOURCE_RECONSTRUCTION') 'V3_FRESH_PURPOSE_REQUIRED'
$comparison = ($original|ConvertTo-Json -Depth 50 -Compress)|ConvertFrom-Json -AsHashtable -DateKind String
foreach($field in @('approvalId','issuedUtcSeconds','expiresUtcSeconds','stateSnapshot')) { $comparison[$field]=$payload[$field] }
Need (($comparison|ConvertTo-Json -Depth 50 -Compress) -ceq ($payload|ConvertTo-Json -Depth 50 -Compress)) 'V3_REVIEWED_RELEASE_FIELDS_CHANGED'
Need (($payload.stateSnapshot.root|ConvertTo-Json -Compress) -ceq ($original.stateSnapshot.root|ConvertTo-Json -Compress) -and
    $payload.stateSnapshot.current.sha256 -ceq $original.stateSnapshot.current.sha256) 'V3_REVIEWED_ROOT_OR_LEGACY_ESCROW_CHANGED'
}

Need-ExplicitMode $PSCmdlet.ParameterSetName ([bool]$VerifyInputsOnly) ([bool]$Execute)
Assert-SelectionPacketWindow $plan ([DateTimeOffset]::UtcNow.ToUnixTimeSeconds())
Pin $metadata 'a4d76f5c97df0e9b21b04ec7677a9912be8bb9044a22b3cbbdc385d918f416ed'
Pin $signer $plan.signerSha256
Pin $readOnlyImage $plan.readOnlyPreflightSha256
Pin $maintenanceImage $plan.maintenanceSubmitSha256
Pin $python 'fda7026477256845afab371e354c4d512896665f1761939cb5887d0a9dec257a'
Pin $hostImage $hostHash
Pin $policyPath $policySha
Pin (Join-Path $packet 'draft-payload.canonical.json') $payloadSha
Pin (Join-Path $packet 'draft-signing-preimage.bin') $preimageSha
Pin (Join-Path $root 'independent-wake-selection-review.private.md') $review
. ([scriptblock]::Create((Read-PinnedText $metadata)))
Initialize-DevLocalTargetMetadata
$script:ConsumptionScope=[CatDesk.DevLocalTarget.ReadOnlyScope]::new()
# Retain ancestor and file identities as well as data handles. Initialization
# consumes metadata from the already hash-verified open file, not its pathname.
foreach($entry in $script:ConsumedInputPins.GetEnumerator()) {
    Need ($script:ConsumptionScope.File($entry.Key,268435456,$false).Sha256 -ceq $entry.Value.Sha256) 'V3_FROZEN_INPUT_CHANGED'
}
Need (!(Test-Path -LiteralPath $attempt)) 'V3_PRIOR_ATTEMPT_PRESERVE'
Need (Test-Path -LiteralPath $fixed -PathType Container) 'V3_RETAINED_PROTECTED_INTAKE_REQUIRED'
$policy = Read-Json $policyPath
$payload = Read-Json (Join-Path $packet 'draft-payload.canonical.json')
$proof = Read-Json (Join-Path $root 'reviewed-intake.private.json')
Pin (Join-Path $root 'draft-payload.canonical.json') 'c771d764a1a4c0d8065a823ccb6dc488d67520b92b92b774e23e3f82b4ca6bb9'
$original = Read-Json (Join-Path $root 'draft-payload.canonical.json')
Assert-FreshReviewedProposal $payload $original $plan
$rollback = $payload.rollbackAuthority.release
$intake = [ordered]@{candidate=[ordered]@{};previous=[ordered]@{};receipts=[ordered]@{}}
foreach ($role in @('candidate','previous')) {
    $r = if ($role -ceq 'candidate') { $payload.candidate } else { $rollback }
    foreach ($artifact in $r.manifest.artifacts) { $intake[$role][$artifact.name] = $artifact.sha256 }
    $intake[$role]['manifest.json'] = $r.runtimeManifestSha256
    $intake.receipts["$role-local.json"] = $r.localQualification.receiptSha256
    $intake.receipts["$role-review.json"] = $r.independentReview.receiptSha256
}
$intake.receipts['previous-working.json'] = $rollback.workingEvidence.receiptSha256
$intake.receipts['reconstruction.json'] = $payload.rollbackAuthority.reconstructionReceiptSha256
Need ($proof.independentReportSha256 -ceq $review -and $proof.receiptHashes.Count -eq 6) 'V3_REVIEWED_INTAKE_UNPROVEN'
foreach ($name in $intake.receipts.Keys) {
    Need ($intake.receipts[$name] -ceq $proof.receiptHashes[$name]) 'V3_REVIEWED_RECEIPT_CHANGED'
}
# Validate actual native V3 schema and canonical signing bytes before any
# elevated intake observation, local confirmation or key path is requested.
$unsignedCheck=Invoke-Native -argv @('install-broker','preflight-signing-input','--payload-file',(Join-Path $packet 'draft-payload.canonical.json')) -milliseconds 15000 -image $readOnlyImage
Write-Record ('unsigned-schema-check-'+[Guid]::NewGuid().ToString('N')+'.json') ([ordered]@{observedUtc=[DateTimeOffset]::UtcNow.ToString('o');purpose='UNSIGNED_SCHEMA_OBSERVATION_NOT_APPROVAL';payloadSha256=$payloadSha;native=$unsignedCheck;privateKeyReads=0;signatures=0;serviceStarts=0;submissions=0}) $packet
Assert-UnsignedSigningPreflight $unsignedCheck $payloadSha $preimageSha
$maintenanceCheck=Invoke-Native -argv @('operator','wake-broker','preflight') -milliseconds 15000 -image $maintenanceImage
Write-Record ('maintenance-preflight-'+[Guid]::NewGuid().ToString('N')+'.json') ([ordered]@{observedUtc=[DateTimeOffset]::UtcNow.ToString('o');sourceCommit=$plan.maintenanceSubmitSourceCommit;imageSha256=$plan.maintenanceSubmitSha256;native=$maintenanceCheck;privateKeyReads=0;signatures=0;serviceStarts=0;submissions=0}) $packet
Assert-MaintenancePreflight $maintenanceCheck $policySha
$token = [Security.Principal.WindowsIdentity]::GetCurrent()
$admin = [Security.Principal.WindowsPrincipal]::new($token).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
$correctOperator = $token.User.Value -ceq $policy.operatorSid
Need ($admin -and $correctOperator) 'V3_ELEVATED_ENROLLED_INTAKE_VIEW_REQUIRED'
Test-ExactIntake $root
Assert-PrivateStage $fixed
Test-ExactIntake $fixed

Need-CurrentState
$signerCheck = @(& $python -I -B $signer --check)
Need ($LASTEXITCODE -eq 0 -and $signerCheck.Count -eq 1 -and
    ($signerCheck[0] | ConvertFrom-Json).state -ceq 'V3_UNSIGNED_INPUTS_VERIFIED') 'V3_OFFLINE_INPUTS_REFUSED'
if ($VerifyInputsOnly) {
    [ordered]@{state='V3_INPUTS_VERIFIED';receiptCount=6;payloadSha256=$payloadSha;preimageSha256=$preimageSha
        fixedIntakeReusedUnchanged=$true;serviceStopped=$true;correctOperator=$correctOperator;elevated=$admin;protectedWrites=0} | ConvertTo-Json -Compress
    return
}
Need ($admin -and $correctOperator) 'V3_ELEVATED_ENROLLED_OPERATOR_REQUIRED'
Write-Host "Fresh reviewed first Wake selection $($payload.approvalId). The old V3 attempt remains closed."
Write-Host "Expires UTC: $([DateTimeOffset]::FromUnixTimeSeconds($payload.expiresUtcSeconds).ToString('o')). Reuses the exact existing protected intake without replacing it."
Write-Host "Canonical preimage SHA-256 $preimageSha"
$confirm = Read-Host 'Type SIGN AND SELECT FRESH WAKE FIRST RELEASE to sign and submit this fresh purpose once using unchanged intake'
Need ($confirm -ceq 'SIGN AND SELECT FRESH WAKE FIRST RELEASE') 'V3_OPERATOR_PURPOSE_NOT_CONFIRMED'
$keyFile = Read-Host 'Absolute path to the existing product signing-key file, entered locally'
Need (![string]::IsNullOrWhiteSpace($keyFile)) 'V3_EXISTING_LOCAL_KEY_PATH_REQUIRED'
Need-CurrentState
Test-ExactIntake $root
$preflight = Invoke-Native @('install-broker','preflight') 15000
Need (!$preflight.timedOut -and $preflight.exitCode -eq 0) 'V3_NATIVE_IDENTITY_PREFLIGHT_REFUSED'
$p = $preflight.stdout | ConvertFrom-Json
Need ($null -ne $p -and $p.action -ceq 'install_broker_preflight' -and $p.policy.policySha256 -ceq $policySha -and
    $p.broker.serviceImageSha256 -ceq '9535a7185341b8683a01a4920eb5c3823f10c9bbcdaaf715e28554692bc46d3c' -and
    $p.sameState.operatorServiceStartAuthorized -and $p.sameState.reviewedReconstructionEnabled -and !$p.serviceStarted) 'V3_NATIVE_IDENTITY_PREFLIGHT_REFUSED'
Need (!(Test-Path -LiteralPath $attempt)) 'V3_PRIOR_ATTEMPT_PRESERVE'
$null = New-Item -ItemType Directory -Path $attempt -ErrorAction Stop
Write-Record 'native-preflight.json' $preflight
Write-Record 'signing-attempt.json' ([ordered]@{issuedUtc=[DateTimeOffset]::UtcNow.ToString('o');preimageSha256=$preimageSha;retryAllowed=$false})
$saved = [Environment]::GetEnvironmentVariable('CATDESK_V3_OPERATOR_OFFLINE_KEY_PATH','Process')
try {
    [Environment]::SetEnvironmentVariable('CATDESK_V3_OPERATOR_OFFLINE_KEY_PATH',$keyFile,'Process')
    $frame = @(& $python -I -B $signer --operator-sign)
    $code = $LASTEXITCODE
} finally {
    [Environment]::SetEnvironmentVariable('CATDESK_V3_OPERATOR_OFFLINE_KEY_PATH',$saved,'Process')
    $keyFile = $null
}
Write-Record 'signing-result.json' ([ordered]@{exitCode=$code;output=$frame})
Need ($code -eq 0 -and $frame.Count -eq 1) 'V3_SIGNING_RESULT_UNKNOWN_NO_RETRY'
$signed = $frame[0] | ConvertFrom-Json
$envelope = Join-Path $attempt 'selection-envelope.json'
Need ($signed.state -ceq 'V3_DETACHED_SIGNATURE_AND_ENVELOPE_VERIFIED' -and !$signed.privateKeyExported) 'V3_SIGNATURE_UNPROVEN'
Pin $envelope $signed.envelopeSha256
Pin (Join-Path $attempt 'selection-signature.bin') $signed.signatureSha256
Need-CurrentState
# Reuse only the already retained, protected, independently reviewed intake.
# No directory creation, copying, removal, rename, ACL or ownership mutation.
Assert-PrivateStage $fixed
Test-ExactIntake $fixed
Write-Record 'intake-reuse-readback.json' ([ordered]@{state='V3_EXACT_RETAINED_INTAKE_REUSED';protectedInventoryMatched=$true;protectedWrites=0})
Pin $readOnlyImage $plan.readOnlyPreflightSha256
$checked=Invoke-Native -argv @('install-broker','preflight-signed-selection','--approval-file',$envelope) -milliseconds 30000 -image $readOnlyImage
Write-Record 'signed-native-preflight.json' $checked
Need (!$checked.timedOut -and $checked.childExited -and $checked.exitCode -eq 0) 'V3_FRESH_SIGNED_PREFLIGHT_REFUSED_NO_START'
$readback=$checked.stdout | ConvertFrom-Json
Need ($readback.state -ceq 'WAKE_SIGNED_SELECTION_PREFLIGHT_ONLY' -and $readback.readOnly -and
    $readback.installGeneration -eq 1 -and $readback.requestSha256 -ceq $signed.envelopeSha256 -and
    !$readback.serviceStarted -and !$readback.ledgerAdmissionPerformed -and !$readback.installationAuthorized -and !$readback.replayAuthorized) 'V3_FRESH_SIGNED_PREFLIGHT_UNPROVEN_NO_START'

Need-CurrentState
Pin $envelope $signed.envelopeSha256
if (!('CatDeskV3PipeAvailability' -as [type])) {
    Add-Type -TypeDefinition @'
using System.Runtime.InteropServices;
public static class CatDeskV3PipeAvailability {
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    public static extern bool WaitNamedPipe(string name, uint timeout);
}
'@
}
Write-Record 'broker-start-attempt.json' ([ordered]@{envelopeSha256=$signed.envelopeSha256;retryAllowed=$false})
try {
    $start = Invoke-Native @('install-broker','start-once') 30000
    Write-Record 'broker-start-result.json' $start
    Need (!$start.timedOut -and $start.exitCode -eq 0) 'V3_BROKER_START_UNPROVEN_NO_RETRY'
    $started = $start.stdout | ConvertFrom-Json
    Need ($started.status -ceq 'SCM_RUNNING_ONLY' -and $started.serviceStarted -and $started.processId -gt 0) 'V3_NEW_BROKER_OWNER_UNPROVEN'
    $ready = $false
    $wait = [Diagnostics.Stopwatch]::StartNew()
    while (!$ready -and $wait.Elapsed.TotalSeconds -lt 15) {
        $ready = [CatDeskV3PipeAvailability]::WaitNamedPipe('\\.\pipe\CatDeskWakeInstallBrokerV1',100)
        if (!$ready) { Start-Sleep -Milliseconds 150 }
    }
    Need ($ready) 'V3_FIXED_PIPE_AVAILABILITY_UNPROVEN_NO_SUBMIT'
    $live = Read-Service
    Need ($live.State -ceq 'Running' -and $live.ProcessId -eq $started.processId) 'V3_BROKER_OWNER_CHANGED_NO_SUBMIT'
    Write-Record 'submit-attempt.json' ([ordered]@{envelopeSha256=$signed.envelopeSha256;brokerPid=$started.processId;retryAllowed=$false})
    $submission = Invoke-MaintenanceSubmission $envelope $signed.envelopeSha256
    Write-Record 'submit-result.json' $submission
    Assert-SelectionSubmission $submission
    $complete = $submission.stdout | ConvertFrom-Json
    Need ($complete.phase -ceq 'COMPLETE' -and $complete.runtimeState -ceq 'STOPPED' -and
        $complete.signedEnvelopeSha256 -ceq $signed.envelopeSha256 -and
        $complete.selectedSha256 -ceq $payload.plannedSelectionSha256 -and !$complete.browserOrWakeStarted) 'V3_NATIVE_RESULT_UNPROVEN_NO_RETRY'
    $s = Wait-NaturalBrokerStop 15
    Need ($s.State -ceq 'Stopped' -and $s.ProcessId -eq 0 -and
        (Hash (Join-Path $policy.sameStateRoot.path 'current.json')) -ceq $payload.plannedSelectionSha256) 'V3_FINAL_SELECTION_OR_CLEANUP_UNPROVEN_NO_RETRY'
    $final = [ordered]@{state='V3_WAKE_SELECTION_COMPLETE_STOPPED';candidate=$payload.candidate.manifest.packageId
        previous=$rollback.manifest.packageId;selectionSha256=$complete.selectedSha256;completeRecordSha256=$complete.completeRecordSha256
        servicePid=0;wakeStarted=$false;automaticRetryAllowed=$false}
    Write-Record 'final-readback.json' $final
    $final | ConvertTo-Json -Compress
} catch {
    $observed = try { Wait-NaturalBrokerStop 125 } catch { $null }
    $cleanup = if ($null -ne $observed) {
        [ordered]@{state=$observed.State;processId=$observed.ProcessId;retryAllowed=$false}
    } else { [ordered]@{state='SCM_READBACK_UNAVAILABLE';retryAllowed=$false} }
    Write-Record 'failure-cleanup-readback.json' $cleanup
    throw
}

} finally {
    if($null -ne $script:ConsumptionScope){$script:ConsumptionScope.Dispose()}
    foreach($entry in $script:ConsumedInputPins.Values){$entry.Stream.Dispose()}
    $packetPin.Dispose()
}
