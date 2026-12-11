//! Explicit stopped-only retirement of an audited terminal promotion.
//! Original authority and handoff bytes are moved, never erased or rewritten.
use super::*;
use std::collections::BTreeMap;

const LABEL: &str = "stopped promotion retirement";
const JOURNAL: &str = "promotion-retirement.json";
const RECEIPT_PREFIX: &str = "promotion-retirement-receipt-";
const MAX_HISTORY_DIRECTORY_ENTRIES: usize = 2048;
const MAX_EXPIRED_PREFLIGHT_RECORDS: usize = 64;
const RECORDS: [&str; 6] = [
    "authorization.json",
    "claim.json",
    "preflight.json",
    "result.json",
    "reviewed-build-attestation.json",
    "worker-owner",
];

pub(crate) struct MutationLease {
    _namespace: Guard,
    _lock: crate::windows_protected_fs::DeleteOnCloseRegularLock,
}

pub(crate) fn mutation_lease(workspace: &Path) -> Result<MutationLease, String> {
    let parent = metadata(workspace)?;
    let lock = create_delete_on_close_regular_lock(&parent, "promotion-operation.lock", LABEL)?;
    Ok(MutationLease {
        _namespace: parent,
        _lock: lock,
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Plan {
    schema_version: u8,
    transaction_id: String,
    prior_sha256: String,
    candidate_sha256: String,
    records: BTreeMap<String, String>,
    historical_handoff_sha256: Option<String>,
    trusted_release_evidence_sha256: String,
    #[serde(default, skip_serializing_if = "is_false")]
    completed_promotion: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rollback_escrow: Option<RollbackEscrowBinding>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RollbackEscrowBinding {
    pointer_sha256: String,
    selected: RollbackSlotBinding,
    displaced: RollbackSlotBinding,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RollbackSlotBinding {
    slot: String,
    generation: u64,
    metadata_sha256: String,
    fingerprint_sha256: String,
}

impl RollbackEscrowBinding {
    fn valid(&self) -> bool {
        let valid_slot = |slot: &RollbackSlotBinding| {
            matches!(slot.slot.as_str(), "slot-a" | "slot-b")
                && slot.generation > 0
                && valid_digest(&slot.metadata_sha256)
                && valid_digest(&slot.fingerprint_sha256)
        };
        valid_digest(&self.pointer_sha256)
            && valid_slot(&self.selected)
            && valid_slot(&self.displaced)
            && self.selected.slot != self.displaced.slot
            && self.selected.generation < self.displaced.generation
    }
}

impl Plan {
    fn canonical_sha256(&self) -> &str {
        if self.completed_promotion && self.rollback_escrow.is_none() {
            &self.candidate_sha256
        } else {
            &self.prior_sha256
        }
    }
    fn valid_mode(&self) -> bool {
        match (
            self.schema_version,
            self.completed_promotion,
            &self.rollback_escrow,
        ) {
            (1, false, None) | (2, true, None) => true,
            (3, true, Some(rollback)) => {
                self.historical_handoff_sha256.is_some() && rollback.valid()
            }
            _ => false,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CompletedPromotionReceipt {
    schema_version: u8,
    transaction_id: String,
    authorization_id: String,
    stage: String,
    candidate_hash: String,
    canonical_relative_path: String,
    canonical_sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Journal {
    schema_version: u8,
    phase: String,
    evidence_sha256: String,
    plan: Plan,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BackendOnlyIntent {
    schema_version: u8,
    status: String,
    created_at_utc: String,
    old_pid: u32,
    old_listener_ports: Vec<u16>,
    mcp_port: u16,
    old_owns_configured_port: bool,
    workspace_path: String,
    build_path: String,
    build_sha256: String,
    startup_delay_seconds: u64,
    recovery: String,
    profile: String,
    mcp_authenticated: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CompletedCanonicalHandoff {
    schema_version: u8,
    status: String,
    completed_at_utc: String,
    old_pid: u32,
    new_pid: u32,
    new_process_started_at_utc: String,
    mcp_port: u16,
    old_listener_ports: Vec<u16>,
    workspace_path: String,
    build_path: String,
    build_sha256: String,
    stage: String,
    recovery: String,
    profile: String,
    mcp_authenticated: bool,
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn bytes<T: Serialize>(value: &T) -> Result<Vec<u8>, String> {
    serde_json::to_vec(value).map_err(|_| format!("{LABEL} serialization failed"))
}
fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|v| v.is_ascii_hexdigit() && !v.is_ascii_uppercase())
}
fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|v| v.is_ascii_hexdigit() && !v.is_ascii_uppercase())
}
fn receipt_json(raw: &[u8]) -> Result<serde_json::Value, String> {
    // Windows PowerShell 5 writes UTF-8 BOM by default. Decode that one
    // known marker; hashes and native archive renames retain the original bytes.
    serde_json::from_slice(raw.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(raw))
        .map_err(|_| "retirement receipt invalid".into())
}
fn archive_name(id: &str) -> Result<String, String> {
    if !valid_id(id) {
        return Err(format!("{LABEL} transaction is invalid"));
    }
    Ok(format!("promotion-retired-{id}"))
}

#[cfg(windows)]
use crate::windows_protected_fs::{
    ProtectedDirectoryGuard as Guard, create_delete_on_close_regular_lock,
    read_optional_relative_regular, read_relative_regular, rename_exact_regular_child,
    write_new_regular_in, write_unique_regular_for_atomic_replace,
};

#[cfg(windows)]
fn read_json<T: serde::de::DeserializeOwned>(parent: &Guard, name: &str) -> Result<T, String> {
    serde_json::from_slice(&read_relative_regular(parent, name, 65536, LABEL)?)
        .map_err(|_| format!("{LABEL} record is invalid"))
}

#[cfg(windows)]
fn metadata(workspace: &Path) -> Result<Guard, String> {
    let root = crate::command::normalize_windows_verbatim_path(
        workspace
            .canonicalize()
            .map_err(|_| format!("{LABEL} workspace unavailable"))?,
    );
    let mut guard = Guard::acquire(&root, LABEL)?;
    guard.descend_existing(".catdesk", LABEL)?;
    Ok(guard)
}

#[cfg(windows)]
fn child(parent: &Guard, name: &str) -> Result<Guard, String> {
    let mut guard = parent.try_clone(LABEL)?;
    guard.descend_existing(name, LABEL)?;
    Ok(guard)
}

#[cfg(windows)]
fn optional_child(parent: &Guard, name: &str) -> Result<Option<Guard>, String> {
    let mut guard = parent.try_clone(LABEL)?;
    if guard.descend_optional_existing(name, LABEL)? {
        Ok(Some(guard))
    } else {
        Ok(None)
    }
}

#[cfg(windows)]
fn journal(parent: &Guard) -> Result<Option<Journal>, String> {
    let Some(raw) = read_optional_relative_regular(parent, JOURNAL, 65536, LABEL)? else {
        return Ok(None);
    };
    decode_journal(&raw).map(Some)
}

fn decode_journal(raw: &[u8]) -> Result<Journal, String> {
    let value: Journal =
        serde_json::from_slice(raw).map_err(|_| format!("{LABEL} journal invalid"))?;
    if value.schema_version != 1
        || !value.plan.valid_mode()
        || !valid_id(&value.plan.transaction_id)
        || !valid_digest(&value.plan.prior_sha256)
        || !valid_digest(&value.plan.candidate_sha256)
        || !valid_digest(&value.evidence_sha256)
        || digest(&bytes(&value.plan)?) != value.evidence_sha256
        || !matches!(
            value.phase.as_str(),
            "PREPARED" | "PROMOTION_ARCHIVED" | "COMPLETED"
        )
    {
        return Err(format!("{LABEL} journal differs"));
    }
    Ok(value)
}

#[cfg(windows)]
fn update_journal(parent: &Guard, value: &Journal) -> Result<(), String> {
    let encoded = bytes(value)?;
    if read_optional_relative_regular(parent, JOURNAL, 65536, LABEL)?.is_none() {
        write_new_regular_in(parent, JOURNAL, &encoded, LABEL)
    } else {
        write_unique_regular_for_atomic_replace(parent, &encoded, LABEL)?
            .commit_replace(JOURNAL, LABEL)
    }
}

#[cfg(windows)]
fn expired_preflight_digest(name: &str) -> Option<&str> {
    name.strip_prefix("expired-preflight-")
        .and_then(|value| value.strip_suffix(".json"))
        .filter(|value| valid_digest(value))
}

#[cfg(windows)]
fn validate_expired_preflight(
    raw: &[u8],
    expected_digest: &str,
    current: &ReviewedPromotionPreflightV1,
) -> Result<(), String> {
    let refused = || format!("{LABEL} expired preflight differs");
    let old: ReviewedPromotionPreflightV1 = serde_json::from_slice(raw).map_err(|_| refused())?;
    // Renewal writes the complete native serde representation. Reject unknown
    // fields at every nesting level without changing legacy authority decoding.
    let encoded: serde_json::Value = serde_json::from_slice(raw).map_err(|_| refused())?;
    if encoded != serde_json::to_value(&old).map_err(|_| refused())? {
        return Err(refused());
    }
    let old_auth = &old.authorization;
    let current_auth = &current.authorization;
    if digest(raw) != expected_digest
        || old.schema_version != 1
        || old_auth.schema_version != 1
        || old.expires_at_unix != old_auth.expires_at_unix
        || old_auth.generation == 0
        || old_auth.generation >= current_auth.generation
        || old.expires_at_unix >= current_auth.expires_at_unix
        || !same_reviewed_promotion_evidence(old_auth, current_auth)
        || [
            (&old.confirmation_token, &current.confirmation_token),
            (&old_auth.authorization_id, &current_auth.authorization_id),
            (&old_auth.transaction_id, &current_auth.transaction_id),
            (&old_auth.claim_id, &current_auth.claim_id),
        ]
        .iter()
        .any(|(old, new)| !valid_id(old) || !valid_id(new) || old == new)
    {
        return Err(refused());
    }
    Ok(())
}

#[cfg(windows)]
fn record_hashes(control: &Guard) -> Result<BTreeMap<String, String>, String> {
    let mut names = fs::read_dir(control.path())
        .map_err(|_| format!("{LABEL} inventory unavailable"))?
        .take(RECORDS.len() + MAX_EXPIRED_PREFLIGHT_RECORDS + 1)
        .map(|entry| entry.map(|v| v.file_name().to_string_lossy().into_owned()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| format!("{LABEL} inventory unavailable"))?;
    names.sort();
    // Older workers keep five core records; copied attestation is optional.
    // Native renewal also preserves content-addressed expired preflights.
    // These are audit evidence only and never replace the current authority.
    if names.len() > RECORDS.len() + MAX_EXPIRED_PREFLIGHT_RECORDS
        || names.iter().any(|name| {
            !RECORDS.contains(&name.as_str()) && expired_preflight_digest(name).is_none()
        })
        || names
            .iter()
            .filter(|name| expired_preflight_digest(name).is_some())
            .count()
            > MAX_EXPIRED_PREFLIGHT_RECORDS
        || RECORDS
            .iter()
            .filter(|name| **name != "reviewed-build-attestation.json")
            .any(|name| !names.iter().any(|actual| actual == name))
    {
        return Err(format!("{LABEL} unexpected control records"));
    }
    let current = if names
        .iter()
        .any(|name| expired_preflight_digest(name).is_some())
    {
        let auth: ReviewedPromotionAuthorizationV1 = serde_json::from_slice(
            &read_relative_regular(control, "authorization.json", 8192, LABEL)?,
        )
        .map_err(|_| format!("{LABEL} authority differs"))?;
        let preflight: ReviewedPromotionPreflightV1 = serde_json::from_slice(
            &read_relative_regular(control, "preflight.json", 8192, LABEL)?,
        )
        .map_err(|_| format!("{LABEL} preflight differs"))?;
        if auth.schema_version != 1
            || preflight.schema_version != 1
            || preflight.authorization != auth
            || preflight.expires_at_unix != auth.expires_at_unix
        {
            return Err(format!("{LABEL} current preflight differs"));
        }
        Some(preflight)
    } else {
        None
    };
    names
        .into_iter()
        .map(|name| {
            let history = expired_preflight_digest(&name);
            let raw = read_relative_regular(
                control,
                &name,
                if history.is_some() { 8192 } else { 16384 },
                LABEL,
            )?;
            if let Some(expected) = history {
                validate_expired_preflight(
                    &raw,
                    expected,
                    current.as_ref().expect("history requires current"),
                )?;
            }
            Ok((name, digest(&raw)))
        })
        .collect()
}

#[cfg(windows)]
fn verify_archive(parent: &Guard, value: &Journal) -> Result<(), String> {
    let archived = child(parent, &archive_name(&value.plan.transaction_id)?)?;
    if record_hashes(&archived)? != value.plan.records {
        return Err(format!("{LABEL} archive drifted"));
    }
    if let Some(expected) = &value.plan.historical_handoff_sha256 {
        let handoffs = child(parent, "restart-handoff")?;
        if digest(&read_relative_regular(
            &handoffs,
            &format!("retired-{expected}.json"),
            4096,
            LABEL,
        )?) != *expected
        {
            return Err(format!("{LABEL} historical handoff differs"));
        }
    }
    Ok(())
}

/// Observe the exact artifact in the current journal or retained completion
/// receipts. Historical readback does not attest the currently serving image.
#[cfg(windows)]
pub(super) fn observe_retired_promotion(
    workspace: &Path,
    expected_sha256: &str,
) -> Result<Option<serde_json::Value>, String> {
    let workspace = canonical_directory(workspace, LABEL)?;
    let mut parent = Guard::acquire_read_only(&workspace, LABEL)?;
    if !parent.descend_optional_existing(".catdesk", LABEL)? {
        return Ok(None);
    }
    if let Some(value) =
        journal(&parent)?.filter(|value| value.plan.candidate_sha256 == expected_sha256)
    {
        if value.phase != "COMPLETED" {
            return Ok(Some(serde_json::json!({
                "state":"PROMOTION_RESULT_PENDING_NO_RETRY", "candidateSha256":expected_sha256,
                "transactionId":value.plan.transaction_id, "retirementPhase":value.phase, "readOnly":true
            })));
        }
        return read_retired_result(&parent, &value, expected_sha256).map(Some);
    }
    read_retained_completions(&parent, expected_sha256)
}

#[cfg(windows)]
fn read_retained_completions(
    parent: &Guard,
    expected_sha256: &str,
) -> Result<Option<serde_json::Value>, String> {
    let entries = fs::read_dir(parent.path())
        .map_err(|_| format!("{LABEL} history inventory unavailable"))?;
    let mut matching = BTreeMap::new();
    for (index, entry) in entries.enumerate() {
        if index >= MAX_HISTORY_DIRECTORY_ENTRIES {
            return Err(format!("{LABEL} history inventory exceeds its bound"));
        }
        let name = entry
            .map_err(|_| format!("{LABEL} history inventory unavailable"))?
            .file_name();
        let Some(transaction) = name
            .to_str()
            .and_then(|name| name.strip_prefix(RECEIPT_PREFIX))
            .and_then(|name| name.strip_suffix(".json"))
        else {
            continue;
        };
        if !valid_id(transaction) {
            return Err(format!("{LABEL} completion receipt name invalid"));
        }
        let name = format!("{RECEIPT_PREFIX}{transaction}.json");
        let value = decode_journal(&read_relative_regular(parent, &name, 65536, LABEL)?)?;
        if value.plan.transaction_id != transaction || value.phase != "COMPLETED" {
            return Err(format!("{LABEL} completion receipt binding differs"));
        }
        if value.plan.candidate_sha256 == expected_sha256 {
            let result = read_retired_result(parent, &value, expected_sha256)?;
            let generation = result["authorizationGeneration"]
                .as_u64()
                .ok_or_else(|| format!("{LABEL} completion generation missing"))?;
            if matching.insert(generation, result).is_some() {
                return Err(format!("{LABEL} completion generation ambiguous"));
            }
        }
    }
    Ok(matching.pop_last().map(|(_, value)| value))
}

#[cfg(windows)]
fn read_retired_result(
    parent: &Guard,
    value: &Journal,
    expected_sha256: &str,
) -> Result<serde_json::Value, String> {
    let transaction = &value.plan.transaction_id;
    verify_archive(parent, value)?;
    let archived = child(parent, &archive_name(transaction)?)?;
    let raw = read_relative_regular(&archived, "result.json", 4096, LABEL)?;
    if value.plan.records.get("result.json") != Some(&digest(&raw)) {
        return Err(format!("{LABEL} result bytes changed"));
    }
    let result: ReviewedPromotionResultV1 =
        serde_json::from_slice(&raw).map_err(|_| format!("{LABEL} result is invalid"))?;
    let auth: ReviewedPromotionAuthorizationV1 = read_json(&archived, "authorization.json")?;
    validate_terminal_binding_for_kind(
        &auth,
        &read_json(&archived, "preflight.json")?,
        &read_json(&archived, "claim.json")?,
        &result,
        &read_relative_regular(&archived, "worker-owner", 32, LABEL)?,
        transaction,
        value.plan.completed_promotion,
    )?;
    if !valid_promotion_result(&result)
        || result.candidate_sha256 != expected_sha256
        || auth.prior_canonical_sha256 != value.plan.prior_sha256
    {
        return Err(format!("{LABEL} result binding differs"));
    }
    Ok(serde_json::json!({
        "state":result.state, "candidateSha256":expected_sha256,
        "authorizationGeneration":result.authorization_generation, "transactionId":transaction,
        "recordedServingState":result.serving_state, "archived":true, "readOnly":true
    }))
}

/// A pending retirement fences new mutation; status remains readable.
#[cfg(windows)]
pub(crate) fn ensure_ready(workspace: &Path) -> Result<(), String> {
    let parent = metadata(workspace)?;
    if let Some(value) = journal(&parent)? {
        if value.phase != "COMPLETED" {
            return Err(format!("{LABEL} requires explicit resume"));
        }
        verify_archive(&parent, &value)?;
    }
    Ok(())
}
#[cfg(not(windows))]
pub(crate) fn ensure_ready(_workspace: &Path) -> Result<(), String> {
    Ok(())
}

// Fixed read-only code. Workspace and image paths enter as JSON on stdin, never
// as interpolated PowerShell source. The existing LKG authority verifier is reused.
#[cfg(windows)]
const INSPECTION: &str = r#"
$ErrorActionPreference='Stop'; $ProgressPreference='SilentlyContinue'; [Console]::InputEncoding=[Text.UTF8Encoding]::new($false)
function Test-CatDeskReleaseWorkerCommandLine([string]$Line,[string]$Root){
 $prefix='(?i)^\s*(?:"[^"]+"|[^\s"]+)\s+(?:(?:-NoLogo|-NoProfile|-NonInteractive|-ExecutionPolicy\s+(?:Bypass|RemoteSigned|AllSigned|Default))\s+)*-File\s+'
 foreach($name in @('restart_catdesk_daemon_worker.ps1','promote-reviewed-catdesk-build.ps1')){
  $file=[regex]::Escape((Join-Path (Join-Path $Root 'scripts') $name))
  if($Line -match ($prefix+'(?:"'+$file+'"|'+$file+')(?=\s|$)')){return $true}
 }
 return $false
}
function Get-CatDeskOwnedPromotionProcessIds($Request,$Rows,[string]$Canonical,[string]$Candidate){
 if(!$Request.ownedWorkerPid){return}
 $worker=@($Rows|Where-Object ProcessId -eq $Request.ownedWorkerPid)
 $transaction=[regex]::Escape($Request.transactionId)
 if($worker.Count -ne 1 -or !$worker[0].ExecutablePath -or !$worker[0].CreationDate -or
    $worker[0].CommandLine -notmatch '(?:^|\s)--catdesk-reviewed-promotion-worker(?:\s|$)' -or
    $worker[0].CommandLine -notmatch ('(?:^|\s)--transaction\s+'+$transaction+'(?:\s|$)')){throw 'owned promotion worker identity unproven'}
 $image=[IO.Path]::GetFullPath($worker[0].ExecutablePath)
 if($image -ine [IO.Path]::GetFullPath($Request.ownedWorkerImage) -or $image -ieq $Canonical){throw 'owned promotion worker image differs'}
 [int]$worker[0].ProcessId
 # The one-hash controller waits for this child to write a receipt. Admit
 # only its earlier-created, same-image parent with the exact promote verb.
 if($image -ieq $Candidate){
  $parent=@($Rows|Where-Object ProcessId -eq $worker[0].ParentProcessId)
  $hash=[regex]::Escape($Request.candidateSha256)
  if($parent.Count -eq 1 -and $parent[0].ExecutablePath -and $parent[0].CreationDate -and
     [IO.Path]::GetFullPath($parent[0].ExecutablePath) -ieq $Candidate -and
     ([DateTime]$parent[0].CreationDate) -lt ([DateTime]$worker[0].CreationDate) -and
     $parent[0].CommandLine -cmatch ('^\s*(?:"[^"]+"|\S+)\s+operator\s+promote\s+'+$hash+'\s*$')){
   [int]$parent[0].ProcessId
  }
 }
}
$liveCanonical=$null
try {
 $i=[Console]::In.ReadToEnd()|ConvertFrom-Json
 . (Join-Path $i.workspace 'scripts/catdesk-release-recovery.ps1')
 $pair=Get-CatDeskCanonicalPairEvidence $i.workspace
 $trusted=Get-CatDeskLastKnownGoodRelease $i.workspace
 if(!$trusted -or $trusted.Hash -cne $pair.Hash){throw 'untrusted'}
 $rollback=$null
 if($pair.Hash -cne $i.priorSha256){
  if(!$i.completedHandoff -or !$i.rollbackPredecessorSha256 -or $pair.Hash -cne $i.rollbackPredecessorSha256){throw 'untrusted'}
  $pointer=Read-CatDeskLkgPointer $i.workspace
  if(!$pointer -or $pointer.Hash -cne $pair.Hash -or $pointer.Slot -cne $trusted.Slot -or $pointer.Generation -ne $trusted.Generation){throw 'rollback selector'}
  $other=if($trusted.Slot -ceq 'slot-a'){'slot-b'}else{'slot-a'}
  $displaced=Read-CatDeskLkgSlot -Root $i.workspace -Slot $other
  if(!$displaced -or $displaced.Hash -cne $i.candidateSha256 -or $displaced.Generation -le $trusted.Generation){throw 'displaced release'}
  $rollback=@{pointerSha256=Get-CatDeskRecoverySha256 $pointer.Path;
   selected=@{slot=$trusted.Slot;generation=$trusted.Generation;metadataSha256=Get-CatDeskRecoverySha256 $trusted.Metadata;fingerprintSha256=Get-CatDeskRecoverySha256 $trusted.Manifest};
   displaced=@{slot=$displaced.Slot;generation=$displaced.Generation;metadataSha256=Get-CatDeskRecoverySha256 $displaced.Metadata;fingerprintSha256=Get-CatDeskRecoverySha256 $displaced.Manifest}}
 }
 if($i.bridgePid){
  $p=Get-Process -Id $i.bridgePid -ErrorAction Stop
  if(!$p.Path -or [IO.Path]::GetFullPath($p.Path) -ine [IO.Path]::GetFullPath($pair.Binary)){throw 'bridge image'}
  $listeners=@(Get-NetTCPConnection -State Listen -ErrorAction Stop|Where-Object LocalPort -eq 3200)
  if(!$listeners.Count -or @($listeners|Where-Object {$_.OwningProcess -ne $i.bridgePid -or $_.LocalAddress -notin @('127.0.0.1','::1')}).Count){throw 'bridge listener'}
  @{canonicalSha256=$pair.Hash;bridgePid=$i.bridgePid;listenerVerified=$true}|ConvertTo-Json -Compress
  exit 0
 }
 $canonical=[IO.Path]::GetFullPath($pair.Binary); $candidate=[IO.Path]::GetFullPath($i.candidate)
 $listeners=@(Get-NetTCPConnection -State Listen -ErrorAction Stop|Where-Object LocalPort -eq 3200)
 if($listeners.Count){
  if(!$i.completedHandoff){throw 'listener'}
  $owners=@($listeners.OwningProcess | Sort-Object -Unique)
  if($owners.Count -ne 1 -or $owners[0] -lt 1 -or @($listeners|Where-Object LocalAddress -cnotin @('127.0.0.1','::1')).Count){throw 'canonical listener scope'}
  $liveCanonical=Get-Process -Id $owners[0] -ErrorAction Stop
  $null=$liveCanonical.Handle
  if(!$liveCanonical.Path -or [IO.Path]::GetFullPath($liveCanonical.Path) -ine $canonical){throw 'canonical listener image'}
 }
 $rows=@(Get-CimInstance Win32_Process -Filter "Name='catdesk.exe' OR Name='CatDeskBinagotchy.exe'" -OperationTimeoutSec 5 -ErrorAction Stop)
 $admitted=@(Get-CatDeskOwnedPromotionProcessIds $i $rows $canonical $candidate)
 $canonicalFound=$false
 foreach($p in $rows) {
  if(!$p.ExecutablePath -or !$p.CommandLine){throw 'unknown image'}
  if($admitted -contains [int]$p.ProcessId){continue}
  $image=[IO.Path]::GetFullPath($p.ExecutablePath)
  if($null -ne $liveCanonical -and [int]$p.ProcessId -eq $liveCanonical.Id){
   if($canonicalFound -or $image -ine $canonical -or $p.CommandLine -cnotmatch '^\s*(?:"[^"]+"|\S+)\s+--catdesk-daemon(?:\s+--backend-only)?\s*$'){throw 'canonical listener command'}
   $canonicalFound=$true
   continue
  }
  if($image -ieq $canonical -or $image -ieq $candidate){throw 'live image'}
  if($p.CommandLine.Contains('--catdesk-reviewed-promotion-worker') -and $p.CommandLine.Contains($i.transactionId)){
   throw 'live promotion worker'
  }
 }
 foreach($p in @(Get-CimInstance Win32_Process -Filter "Name='powershell.exe' OR Name='pwsh.exe'" -OperationTimeoutSec 5 -ErrorAction Stop)){
  if($p.CommandLine -and (Test-CatDeskReleaseWorkerCommandLine $p.CommandLine $i.workspace)){throw 'live release helper'}
 }
 $historyUnix=$i.historicalCompletedUnix; $intentCreated=$null
 if($i.intentCreatedAtUtc){
  if($i.intentCreatedAtUtc -cnotmatch '^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{7}Z$'){throw 'intent time'}
  $intentCreated=([DateTimeOffset]::Parse($i.intentCreatedAtUtc,[Globalization.CultureInfo]::InvariantCulture)).ToUnixTimeSeconds()
  if($intentCreated -lt ([long]$i.authorizationGeneration-30) -or $intentCreated -gt ([long]$i.authorizationExpires+30)){throw 'intent window'}
  $historyUnix=$intentCreated
 }
 foreach($pidValue in $i.historicalPids){
  $p=Get-Process -Id $pidValue -ErrorAction SilentlyContinue
  if($p -and $p.StartTime.ToUniversalTime() -le ([DateTimeOffset]::FromUnixTimeSeconds($historyUnix).UtcDateTime.AddSeconds(2))){throw 'historical owner'}
 }
 if($i.completedHandoff){
  $h=$i.completedHandoff
  $completed=[DateTimeOffset]::ParseExact($h.completedAtUtc,"yyyy-MM-dd'T'HH:mm:ss.fffffff'Z'",[Globalization.CultureInfo]::InvariantCulture,[Globalization.DateTimeStyles]::AssumeUniversal)
  $created=[DateTimeOffset]::ParseExact($h.newProcessStartedAtUtc,"yyyy-MM-dd'T'HH:mm:ss.fffffff'Z'",[Globalization.CultureInfo]::InvariantCulture,[Globalization.DateTimeStyles]::AssumeUniversal)
  $done=$completed.ToUnixTimeSeconds()
  if($created -gt $completed -or $created.ToUnixTimeSeconds() -lt ([long]$i.authorizationGeneration-30) -or $done -gt ([long]$i.authorizationExpires+600) -or $done -gt [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()+30){throw 'completed receipt time'}
  foreach($pidValue in @($h.oldPid,$h.newPid)){
   try{$p=Get-Process -Id $pidValue -ErrorAction Stop}catch{if($_.FullyQualifiedErrorId.StartsWith('NoProcessFoundForGivenId,')){$p=$null}else{throw}}
   if($p -and $p.StartTime.ToUniversalTime() -le $completed.UtcDateTime.AddSeconds(2)){throw 'completed receipt owner'}
  }
  $after=@(Get-NetTCPConnection -State Listen -ErrorAction Stop|Where-Object LocalPort -eq 3200)
  if($null -ne $liveCanonical){
   if(!$canonicalFound -or $liveCanonical.HasExited -or $liveCanonical.StartTime.ToUniversalTime() -le $completed.UtcDateTime -or
      !$after.Count -or @($after|Where-Object {$_.OwningProcess -ne $liveCanonical.Id -or $_.LocalAddress -cnotin @('127.0.0.1','::1')}).Count){
    throw 'canonical listener identity changed or predates completed handoff'
   }
  }elseif($after.Count){throw 'listener appeared'}
 }
 $original=$null; $qualified=$null
 if($i.historicalPids.Count){
  [void](Get-CatDeskQualifiedStoppedAuthority $i.workspace $pair.Hash)
  $authority=ConvertFrom-CatDeskLiteralJson ([IO.File]::ReadAllText((Join-Path $i.workspace '.catdesk/release-pair-control/authorization.json')))
  $q=ConvertFrom-CatDeskLiteralJson ([IO.File]::ReadAllText((Join-Path $i.workspace '.catdesk/release-pair-control/qualification.json')))
  $original=$authority.authorization.originalBinarySha256; $qualified=$q.qualifiedAtUnix
 }
 # The durable proof excludes a separately verified steady serving owner.
 # It remains identical if the same terminal archive resumes with no listener.
 $proof=@{canonicalSha256=$pair.Hash;slot=$trusted.Slot;generation=$trusted.Generation;metadataSha256=Get-CatDeskRecoverySha256 $trusted.Metadata;originalSha256=$original;qualifiedUnix=$qualified;ownersEmpty=$true}
 if($null -ne $intentCreated){$proof.intentCreatedUnix=$intentCreated}
 if($null -ne $rollback){$proof.rollbackEscrow=$rollback}
 $proof|ConvertTo-Json -Compress -Depth 5
} catch { [Console]::Error.Write('PROMOTION_RETIREMENT_INSPECTION_REFUSED'); exit 2 }
finally { if ($null -ne $liveCanonical) { $liveCanonical.Dispose() } }
"#;

#[cfg(windows)]
fn inspect_owners(
    workspace: &Path,
    auth: &ReviewedPromotionAuthorizationV1,
    handoff: Option<&ReloadHandoffStateV1>,
    helper_hash: &str,
) -> Result<serde_json::Value, String> {
    inspect_owners_context(workspace, auth, handoff, helper_hash, false, None, None)
}

fn inspect_owners_context(
    workspace: &Path,
    auth: &ReviewedPromotionAuthorizationV1,
    handoff: Option<&ReloadHandoffStateV1>,
    helper_hash: &str,
    owned_worker: bool,
    bridge_pid: Option<u32>,
    intent: Option<&BackendOnlyIntent>,
) -> Result<serde_json::Value, String> {
    inspect_owners_for_pair(
        workspace,
        auth,
        handoff,
        helper_hash,
        owned_worker,
        bridge_pid,
        intent,
        &auth.prior_canonical_sha256,
        None,
    )
}

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
fn inspect_owners_for_pair(
    workspace: &Path,
    auth: &ReviewedPromotionAuthorizationV1,
    handoff: Option<&ReloadHandoffStateV1>,
    helper_hash: &str,
    owned_worker: bool,
    bridge_pid: Option<u32>,
    intent: Option<&BackendOnlyIntent>,
    expected_canonical_sha256: &str,
    completed_handoff: Option<&CompletedCanonicalHandoff>,
) -> Result<serde_json::Value, String> {
    use crate::reviewed_candidate_owner::OwnedCandidateChild;
    let interpreter = crate::operator_facade::trusted_windows_powershell(workspace)?;
    let mut scripts = Guard::acquire(workspace, LABEL)?;
    scripts.descend_existing("scripts", LABEL)?;
    let helper = "catdesk-release-recovery.ps1";
    let _helper = crate::windows_protected_fs::retain_reviewed_regular_artifact(
        &scripts,
        helper,
        helper_hash,
        131072,
        LABEL,
    )?;
    let mut command = Command::new(interpreter);
    command
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            INSPECTION,
        ])
        .env_remove("PSModulePath")
        .current_dir(workspace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut owner = OwnedCandidateChild::spawn(&mut command)?;
    let rollback_predecessor = (completed_handoff.is_some()
        && expected_canonical_sha256 == auth.candidate_sha256)
        .then_some(auth.prior_canonical_sha256.as_str());
    let input = serde_json::json!({"workspace":crate::command::normalize_windows_verbatim_path(workspace.to_path_buf()),
        "candidate":crate::command::normalize_windows_verbatim_path(workspace.join(&auth.candidate_relative_path)),
        "priorSha256":expected_canonical_sha256,"candidateSha256":auth.candidate_sha256,"transactionId":auth.transaction_id,"historicalPids":intent.map(|v|vec![v.old_pid]).unwrap_or_else(||handoff.map(|v|vec![v.old_pid,v.new_pid.unwrap_or(0)]).unwrap_or_default()),
        "historicalCompletedUnix":handoff.map(|v|v.completed_at_unix).unwrap_or(0),
        "intentCreatedAtUtc":intent.map(|v|v.created_at_utc.as_str()),"authorizationGeneration":auth.generation,"authorizationExpires":auth.expires_at_unix,
        "completedHandoff":completed_handoff,"rollbackPredecessorSha256":rollback_predecessor,
        "bridgePid":bridge_pid,"ownedWorkerPid":owned_worker.then_some(std::process::id()),
        "ownedWorkerImage":if owned_worker {Some(crate::command::normalize_windows_verbatim_path(std::env::current_exe().map_err(|_|"promotion worker image unavailable")?))}else{None}});
    owner
        .child_mut()
        .stdin
        .take()
        .ok_or("retirement input unavailable")?
        .write_all(&bytes(&input)?)
        .map_err(|_| "retirement input failed")?;
    let out = owner
        .child_mut()
        .stdout
        .take()
        .ok_or("retirement output unavailable")?;
    let err = owner
        .child_mut()
        .stderr
        .take()
        .ok_or("retirement error unavailable")?;
    let out = thread::spawn(move || {
        let mut bytes = Vec::new();
        out.take(4097).read_to_end(&mut bytes).map(|_| bytes)
    });
    let err = thread::spawn(move || {
        let mut bytes = Vec::new();
        err.take(4097).read_to_end(&mut bytes).map(|_| bytes)
    });
    let started = Instant::now();
    let mut success = false;
    while started.elapsed() < Duration::from_secs(20) {
        if let Some(status) = owner
            .child_mut()
            .try_wait()
            .map_err(|_| "retirement inspection wait failed")?
        {
            success = status.success();
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }
    owner.terminate_tree_and_confirm_quiescent()?;
    let out = out
        .join()
        .map_err(|_| "retirement output reader failed")?
        .map_err(|_| "retirement output failed")?;
    let err = err
        .join()
        .map_err(|_| "retirement error reader failed")?
        .map_err(|_| "retirement error failed")?;
    if !success || out.len() > 4096 || !err.is_empty() {
        return Err(format!("{LABEL} ownership or trust unproven"));
    }
    let proof: serde_json::Value =
        serde_json::from_slice(&out).map_err(|_| format!("{LABEL} proof invalid"))?;
    let scope_matches = match bridge_pid {
        Some(pid) => proof["listenerVerified"] == true && proof["bridgePid"] == pid,
        None => proof["ownersEmpty"] == true,
    };
    if !scope_matches {
        return Err(format!("{LABEL} ownership proof differs"));
    }
    retirement_rollback_proof(&proof, expected_canonical_sha256, rollback_predecessor)?;
    Ok(proof)
}

fn retirement_rollback_proof(
    proof: &serde_json::Value,
    expected: &str,
    rollback_predecessor: Option<&str>,
) -> Result<Option<RollbackEscrowBinding>, String> {
    if proof["canonicalSha256"] == expected && proof.get("rollbackEscrow").is_none() {
        return Ok(None);
    }
    if rollback_predecessor.is_some_and(|predecessor| {
        proof["canonicalSha256"] == predecessor && predecessor != expected
    }) {
        let observed: RollbackEscrowBinding =
            serde_json::from_value(proof["rollbackEscrow"].clone())
                .map_err(|_| format!("{LABEL} rollback escrow proof invalid"))?;
        if observed.valid() {
            return Ok(Some(observed));
        }
    }
    Err(format!("{LABEL} ownership proof differs"))
}

pub(crate) fn accepted_helper(
    workspace: &Path,
    auth: &ReviewedPromotionAuthorizationV1,
) -> Result<String, String> {
    let producer = producer::for_authorization(workspace, auth)?;
    accepted_helper_from_producer(&producer, &auth.snapshot_expected)
}

fn accepted_helper_from_producer(
    producer: &producer::ProducerBinding,
    expected: &ReviewedSourceSnapshotExpectedV1,
) -> Result<String, String> {
    validate_committed_snapshot(producer.workspace(), expected)?
        .entries
        .into_iter()
        .find(|v| v.relative_path == "scripts/catdesk-release-recovery.ps1")
        .map(|v| v.sha256)
        .ok_or_else(|| "accepted recovery helper unavailable".into())
}

pub(super) fn verify_bridge_listener(
    workspace: &Path,
    auth: &ReviewedPromotionAuthorizationV1,
    pid: u32,
) -> Result<(), String> {
    inspect_owners_context(
        workspace,
        auth,
        None,
        &accepted_helper(workspace, auth)?,
        false,
        Some(pid),
        None,
    )
    .map(|_| ())
}

pub(super) fn admit_stopped_source(
    workspace: &Path,
    auth: &ReviewedPromotionAuthorizationV1,
) -> Result<(), String> {
    check_stopped_source_history(workspace, auth)?;
    inspect_owners_context(
        workspace,
        auth,
        None,
        &accepted_helper(workspace, auth)?,
        true,
        None,
        None,
    )
    .map(|_| ())
}

pub(super) fn check_stopped_source_history(
    workspace: &Path,
    auth: &ReviewedPromotionAuthorizationV1,
) -> Result<(), String> {
    validate_stopped_source_history(&metadata(workspace)?, auth)
}

fn validate_stopped_source_history(
    parent: &Guard,
    auth: &ReviewedPromotionAuthorizationV1,
) -> Result<(), String> {
    let retired =
        journal(parent)?.ok_or("promotion source requires completed explicit retirement")?;
    let plan = &retired.plan;
    let candidate_matches = if plan.completed_promotion {
        // The successful prior release is the currently selected source.
        // The next artifact and transaction must have their own authority.
        plan.candidate_sha256 != auth.candidate_sha256 && plan.transaction_id != auth.transaction_id
    } else {
        // A retired failure can admit only a new attempt at that exact artifact.
        plan.candidate_sha256 == auth.candidate_sha256
    };
    if retired.phase != "COMPLETED"
        || plan.canonical_sha256() != auth.prior_canonical_sha256
        || !candidate_matches
    {
        return Err("promotion source retirement binding differs".into());
    }
    verify_archive(parent, &retired)?;
    let _rollback_pins = retain_rollback_escrow(parent, plan)?;
    let handoffs = child(parent, "restart-handoff")?;
    if read_optional_relative_regular(&handoffs, "latest.json", 4096, LABEL)?.is_some() {
        return Err("promotion source has an unresolved new handoff".into());
    }
    Ok(())
}

pub(crate) fn qualify_stopped_source(
    workspace: &Path,
    transaction: &str,
    expected: &str,
) -> Result<serde_json::Value, String> {
    let parent = metadata(workspace)?;
    let _lock = create_delete_on_close_regular_lock(&parent, "promotion-operation.lock", LABEL)?;
    let _lifecycle = super::source_bridge::lifecycle_lease(workspace)?;
    let previous = journal(&parent)?;
    let plan = inspect_locked(
        workspace,
        &parent,
        transaction,
        previous.as_ref(),
        false,
        false,
    )?;
    if digest(&bytes(&plan)?) != expected {
        return Err("promotion source evidence differs".into());
    }
    let control = child(&parent, "promotion-control")?;
    let auth: ReviewedPromotionAuthorizationV1 = read_json(&control, "authorization.json")?;
    super::source_bridge::qualify(workspace, &auth)
}

#[cfg(windows)]
fn validate_terminal_binding(
    auth: &ReviewedPromotionAuthorizationV1,
    preflight: &ReviewedPromotionPreflightV1,
    claim: &ReviewedPromotionClaimV1,
    result: &ReviewedPromotionResultV1,
    owner: &[u8],
    transaction: &str,
) -> Result<(), String> {
    validate_terminal_binding_for_kind(auth, preflight, claim, result, owner, transaction, false)
}

fn validate_terminal_binding_for_kind(
    auth: &ReviewedPromotionAuthorizationV1,
    preflight: &ReviewedPromotionPreflightV1,
    claim: &ReviewedPromotionClaimV1,
    result: &ReviewedPromotionResultV1,
    owner: &[u8],
    transaction: &str,
    completed: bool,
) -> Result<(), String> {
    if auth.schema_version != 1
        || !auth.local_backend_only
        || auth.transaction_id != transaction
        || !valid_id(transaction)
        || auth.expires_at_unix >= now_unix()
        || preflight.schema_version != 1
        || preflight.expires_at_unix != auth.expires_at_unix
        || preflight.authorization != *auth
        || claim.schema_version != 1
        || claim.state != "CLAIMED_PENDING"
        || claim.transaction_id != transaction
        || claim.authorization_id != auth.authorization_id
        || claim.claim_id != auth.claim_id
        || claim.candidate_relative_path != auth.candidate_relative_path
        || result.schema_version != 1
        || result.state
            != if completed {
                "PROMOTION_COMPLETED"
            } else {
                "PROMOTION_FAILED_OR_AMBIGUOUS"
            }
        || result.transaction_id != transaction
        || result.authorization_generation != auth.generation
        || result.candidate_sha256 != auth.candidate_sha256
        || result.serving_state.as_deref() != completed.then_some("STOPPED_AFTER_BOUNDED_OWNER")
        || owner != transaction.as_bytes()
        || !valid_digest(&auth.prior_canonical_sha256)
        || auth.prior_canonical_sha256 == auth.candidate_sha256
    {
        return Err(format!(
            "{LABEL} exact terminal pre-mutation evidence required"
        ));
    }
    Ok(())
}

fn validate_completed_receipt(
    receipt: &CompletedPromotionReceipt,
    auth: &ReviewedPromotionAuthorizationV1,
) -> Result<(), String> {
    if receipt.schema_version != 1
        || receipt.transaction_id != auth.transaction_id
        || receipt.authorization_id != auth.authorization_id
        || receipt.stage != "CANONICAL_HANDOFF_PROVEN"
        || receipt.candidate_hash != auth.candidate_sha256
        || receipt.canonical_sha256 != auth.candidate_sha256
        || receipt.canonical_relative_path.replace('\\', "/") != "target/release/catdesk.exe"
    {
        return Err(format!("{LABEL} completed promotion receipt differs"));
    }
    Ok(())
}

fn validate_failed_intent(
    workspace: &Path,
    auth: &ReviewedPromotionAuthorizationV1,
    intent: &BackendOnlyIntent,
    proof: &serde_json::Value,
) -> Result<(), String> {
    let workspace = canonical_directory(workspace, "failed intent root")?;
    let created = proof["intentCreatedUnix"]
        .as_u64()
        .ok_or("failed handoff intent time unproven")?;
    if intent.schema_version != 4
        || intent.status != "INTENT_RECORDED"
        || intent.profile != "LOCAL_BACKEND_ONLY"
        || intent.mcp_authenticated
        || intent.old_pid == 0
        || !intent.old_owns_configured_port
        || intent.mcp_port != 3200
        || intent.old_listener_ports != [3200]
        || intent.startup_delay_seconds > 30
        || intent.build_sha256 != auth.candidate_sha256
        || intent.recovery.len() > 512
        || created < auth.generation.saturating_sub(30)
        || created > auth.expires_at_unix.saturating_add(30)
        || canonical_directory(Path::new(&intent.workspace_path), "failed intent workspace")?
            != workspace
        || canonical_workspace_file(
            &workspace,
            Path::new(&intent.build_path),
            "failed intent candidate",
        )? != workspace
            .join(&auth.candidate_relative_path)
            .canonicalize()
            .map_err(|_| "failed intent candidate unavailable")?
    {
        return Err("failed handoff intent is not bound to this pre-swap attempt".into());
    }
    Ok(())
}

fn inspect_locked(
    workspace: &Path,
    parent: &Guard,
    transaction: &str,
    prior: Option<&Journal>,
    completed: bool,
    archive_completed_handoff: bool,
) -> Result<Plan, String> {
    if prior.is_some_and(|v| {
        v.plan.transaction_id == transaction && v.plan.completed_promotion != completed
    }) {
        return Err(format!("{LABEL} terminal mode differs"));
    }
    let archived = archive_name(transaction)?;
    let control =
        if prior.is_some_and(|v| v.plan.transaction_id == transaction && v.phase != "COMPLETED") {
            match (
                optional_child(parent, "promotion-control")?,
                optional_child(parent, &archived)?,
            ) {
                (Some(current), None) => current,
                (None, Some(old)) => old,
                _ => return Err(format!("{LABEL} recovery location ambiguous")),
            }
        } else {
            child(parent, "promotion-control")?
        };
    let hashes = record_hashes(&control)?;
    let auth: ReviewedPromotionAuthorizationV1 = read_json(&control, "authorization.json")?;
    let claim: ReviewedPromotionClaimV1 = read_json(&control, "claim.json")?;
    let result: ReviewedPromotionResultV1 = read_json(&control, "result.json")?;
    let preflight: ReviewedPromotionPreflightV1 = read_json(&control, "preflight.json")?;
    let owner = read_relative_regular(&control, "worker-owner", 32, LABEL)?;
    if completed {
        validate_terminal_binding_for_kind(
            &auth,
            &preflight,
            &claim,
            &result,
            &owner,
            transaction,
            true,
        )?;
    } else {
        validate_terminal_binding(&auth, &preflight, &claim, &result, &owner, transaction)?;
    }
    if workspace
        .join(".catdesk/promotion-recovery/promotion-transaction.json")
        .try_exists()
        .map_err(|_| "promotion transaction unavailable")?
    {
        return Err(format!(
            "{LABEL} disk transaction requires its original recovery"
        ));
    }
    let producer = producer::for_authorization(workspace, &auth)?;
    let attestation = producer.validate_attestation(
        &auth.review_session_id,
        &auth.review_record_id,
        &auth.review_record_sha256,
        &auth.snapshot_expected,
        &auth.candidate_sha256,
    )?;
    if attestation.attestation_digest != auth.build_attestation_sha256
        || attestation.build_attempt_id != auth.build_attempt_id
    {
        return Err(format!("{LABEL} attestation differs"));
    }
    if completed {
        let recovery = child(parent, "promotion-recovery")?;
        let raw = read_relative_regular(&recovery, "reviewed-promotion.json", 16384, LABEL)?;
        let receipt: CompletedPromotionReceipt = serde_json::from_slice(&raw)
            .map_err(|_| format!("{LABEL} completed receipt invalid"))?;
        validate_completed_receipt(&receipt, &auth)?;
        let completed_handoff = if archive_completed_handoff {
            let handoffs = child(parent, "restart-handoff")?;
            let saved = prior
                .filter(|j| j.plan.transaction_id == transaction)
                .and_then(|j| j.plan.historical_handoff_sha256.as_deref());
            let raw = match read_optional_relative_regular(&handoffs, "latest.json", 4096, LABEL)? {
                Some(raw) => raw,
                None => read_relative_regular(
                    &handoffs,
                    &format!(
                        "retired-{}.json",
                        saved.ok_or("completed handoff unavailable")?
                    ),
                    4096,
                    LABEL,
                )?,
            };
            let sha = digest(&raw);
            if saved.is_some_and(|expected| expected != sha) {
                return Err("completed handoff changed before retirement".into());
            }
            Some((
                validate_completed_canonical_handoff(&raw, workspace, &auth)?,
                sha,
            ))
        } else {
            None
        };
        let helper = accepted_helper(workspace, &auth)?;
        let mut proof = inspect_owners_for_pair(
            workspace,
            &auth,
            None,
            &helper,
            false,
            None,
            None,
            &auth.candidate_sha256,
            completed_handoff.as_ref().map(|(receipt, _)| receipt),
        )?;
        let rollback_escrow = retirement_rollback_proof(
            &proof,
            &auth.candidate_sha256,
            completed_handoff
                .as_ref()
                .map(|_| auth.prior_canonical_sha256.as_str()),
        )?;
        proof["completedReceiptSha256"] = serde_json::Value::String(digest(&raw));
        let plan = Plan {
            schema_version: if rollback_escrow.is_some() { 3 } else { 2 },
            transaction_id: transaction.into(),
            prior_sha256: auth.prior_canonical_sha256,
            candidate_sha256: auth.candidate_sha256,
            records: hashes,
            historical_handoff_sha256: completed_handoff.map(|(_, sha)| sha),
            trusted_release_evidence_sha256: digest(&bytes(&proof)?),
            completed_promotion: true,
            rollback_escrow,
        };
        if prior.is_some_and(|j| j.plan.transaction_id == transaction && j.plan != plan) {
            return Err(format!("{LABEL} recovery evidence changed"));
        }
        return Ok(plan);
    }
    let mut handoffs = parent.try_clone(LABEL)?;
    handoffs.descend_existing("restart-handoff", LABEL)?;
    let raw = read_optional_relative_regular(&handoffs, "latest.json", 4096, LABEL)?;
    let saved = prior
        .filter(|j| j.plan.transaction_id == transaction)
        .and_then(|j| j.plan.historical_handoff_sha256.as_ref());
    let raw = match (raw, saved) {
        (None, Some(sha)) => Some(read_relative_regular(
            &handoffs,
            &format!("retired-{sha}.json"),
            4096,
            LABEL,
        )?),
        (v, _) => v,
    };
    let mut handoff: Option<ReloadHandoffStateV1> = None;
    let mut intent: Option<BackendOnlyIntent> = None;
    if let Some(raw) = &raw {
        let value = receipt_json(raw)?;
        match value["schemaVersion"].as_u64() {
            Some(1) => {
                handoff = Some(serde_json::from_value(value).map_err(|_| "legacy receipt invalid")?)
            }
            Some(4) => {
                intent = Some(
                    serde_json::from_value(value).map_err(|_| "backend intent fields invalid")?,
                )
            }
            _ => return Err("retirement receipt mode is unknown".into()),
        }
    }
    let helper = accepted_helper_from_producer(&producer, &auth.snapshot_expected)?;
    let proof = if intent.is_some() {
        inspect_owners_context(
            workspace,
            &auth,
            handoff.as_ref(),
            &helper,
            false,
            None,
            intent.as_ref(),
        )?
    } else {
        inspect_owners(workspace, &auth, handoff.as_ref(), &helper)?
    };
    if let Some(intent) = &intent {
        validate_failed_intent(workspace, &auth, intent, &proof)?;
    }
    if let Some(h) = &handoff {
        if h.schema_version != 1
            || h.status != "REPLACEMENT_READY_PENDING_TRANSPORT_RECONNECT"
            || h.stage != "complete"
            || h.port != 3200
            || h.old_pid == 0
            || h.new_pid.is_none_or(|v| v == 0)
            || h.rollback_attempted
            || h.rollback_ready
            || h.completed_at_unix == 0
            || h.replacement_sha256 == auth.prior_canonical_sha256
            || h.replacement_sha256 == auth.candidate_sha256
            || proof["originalSha256"] != h.replacement_sha256
            || proof["qualifiedUnix"]
                .as_u64()
                .is_none_or(|v| v <= h.completed_at_unix)
        {
            return Err(format!(
                "{LABEL} historical receipt is not superseded by verified stopped authority"
            ));
        }
    }
    let plan = Plan {
        schema_version: 1,
        transaction_id: transaction.into(),
        prior_sha256: auth.prior_canonical_sha256,
        candidate_sha256: auth.candidate_sha256,
        records: hashes,
        historical_handoff_sha256: raw.as_ref().map(|v| digest(v)),
        trusted_release_evidence_sha256: digest(&bytes(&proof)?),
        completed_promotion: false,
        rollback_escrow: None,
    };
    if prior.is_some_and(|j| j.plan.transaction_id == transaction && j.plan != plan) {
        return Err(format!("{LABEL} recovery evidence changed"));
    }
    Ok(plan)
}

#[cfg(windows)]
pub(crate) fn inspect(workspace: &Path, transaction: &str) -> Result<serde_json::Value, String> {
    inspect_for_kind(workspace, transaction, false, None)
}

#[cfg(windows)]
pub(crate) fn inspect_completed(
    workspace: &Path,
    transaction: &str,
    receipt_sha256: Option<&str>,
) -> Result<serde_json::Value, String> {
    inspect_for_kind(workspace, transaction, true, receipt_sha256)
}

#[cfg(windows)]
fn inspect_for_kind(
    workspace: &Path,
    transaction: &str,
    completed: bool,
    receipt_sha256: Option<&str>,
) -> Result<serde_json::Value, String> {
    let parent = metadata(workspace)?;
    let _lock = create_delete_on_close_regular_lock(&parent, "promotion-operation.lock", LABEL)?;
    let previous = journal(&parent)?;
    if let Some(value) = &previous {
        if value.phase == "COMPLETED" && value.plan.transaction_id == transaction {
            if value.plan.completed_promotion != completed {
                return Err(format!("{LABEL} terminal mode differs"));
            }
            require_requested_completed_handoff(&value.plan, receipt_sha256)?;
            verify_archive(&parent, value)?;
            return Ok(summary(value));
        }
    }
    let plan = inspect_locked(
        workspace,
        &parent,
        transaction,
        previous.as_ref(),
        completed,
        receipt_sha256.is_some() || combined_completed_retirement(previous.as_ref(), transaction),
    )?;
    require_requested_completed_handoff(&plan, receipt_sha256)?;
    Ok(summary(&Journal {
        schema_version: 1,
        phase: "ELIGIBLE".into(),
        evidence_sha256: digest(&bytes(&plan)?),
        plan,
    }))
}

fn summary(value: &Journal) -> serde_json::Value {
    serde_json::json!({"state":value.phase,"transactionId":value.plan.transaction_id,"evidenceSha256":value.evidence_sha256,
        "candidateSha256":value.plan.candidate_sha256,"priorCanonicalSha256":value.plan.prior_sha256,
        "historicalReceiptIncluded":value.plan.historical_handoff_sha256.is_some(),"productionBinaryChanged":false,"sourceAuthorityCreated":false})
}

#[cfg(windows)]
fn archive_locked(
    parent: &Guard,
    value: &mut Journal,
    mut checkpoint: impl FnMut(&str) -> Result<(), String>,
) -> Result<(), String> {
    if value.phase == "PREPARED" {
        let name = archive_name(&value.plan.transaction_id)?;
        match (
            optional_child(parent, "promotion-control")?,
            optional_child(parent, &name)?,
        ) {
            (Some(current), None) => {
                if record_hashes(&current)? != value.plan.records {
                    return Err(format!("{LABEL} source records changed"));
                }
                let mut current = current.reopen_direct_child_for_delete(LABEL)?;
                current.rename_direct_child_within_parent(parent, &name, LABEL)?;
            }
            (None, Some(old)) if record_hashes(&old)? == value.plan.records => {}
            _ => return Err(format!("{LABEL} archive location ambiguous")),
        }
        checkpoint("PROMOTION_RENAMED")?;
        value.phase = "PROMOTION_ARCHIVED".into();
        update_journal(parent, value)?;
    }
    if value.phase == "PROMOTION_ARCHIVED" {
        if let Some(expected) = &value.plan.historical_handoff_sha256 {
            let handoffs = child(parent, "restart-handoff")?;
            let name = format!("retired-{expected}.json");
            match (
                read_optional_relative_regular(&handoffs, "latest.json", 4096, LABEL)?,
                read_optional_relative_regular(&handoffs, &name, 4096, LABEL)?,
            ) {
                (Some(raw), None) if digest(&raw) == *expected => {
                    rename_exact_regular_child(&handoffs, "latest.json", &name, &raw, LABEL)?
                }
                (None, Some(raw)) if digest(&raw) == *expected => {}
                _ => return Err(format!("{LABEL} handoff archive differs")),
            }
        }
        checkpoint("HANDOFF_RENAMED")?;
        verify_archive(parent, value)?;
        value.phase = "COMPLETED".into();
        update_journal(parent, value)?;
    }
    verify_archive(parent, value)
}

#[cfg(windows)]
pub(crate) fn retire(
    workspace: &Path,
    transaction: &str,
    expected: &str,
) -> Result<serde_json::Value, String> {
    retire_for_kind(workspace, transaction, expected, false, None)
}

#[cfg(windows)]
pub(crate) fn retire_completed(
    workspace: &Path,
    transaction: &str,
    expected: &str,
    receipt_sha256: Option<&str>,
) -> Result<serde_json::Value, String> {
    retire_for_kind(workspace, transaction, expected, true, receipt_sha256)
}

#[cfg(windows)]
fn retire_for_kind(
    workspace: &Path,
    transaction: &str,
    expected: &str,
    completed: bool,
    receipt_sha256: Option<&str>,
) -> Result<serde_json::Value, String> {
    if !valid_digest(expected) {
        return Err(format!("{LABEL} evidence digest invalid"));
    }
    let parent = metadata(workspace)?;
    let _lock = create_delete_on_close_regular_lock(&parent, "promotion-operation.lock", LABEL)?;
    let previous = journal(&parent)?;
    if let Some(value) = &previous {
        if value.phase == "COMPLETED" && value.plan.transaction_id == transaction {
            if value.plan.completed_promotion != completed {
                return Err(format!("{LABEL} terminal mode differs"));
            }
            if value.evidence_sha256 != expected {
                return Err(format!("{LABEL} evidence differs"));
            }
            require_requested_completed_handoff(&value.plan, receipt_sha256)?;
            verify_archive(&parent, value)?;
            return Ok(summary(value));
        }
    }
    if previous
        .as_ref()
        .is_some_and(|v| v.phase != "COMPLETED" && v.plan.transaction_id != transaction)
    {
        return Err(format!("{LABEL} another recovery is pending"));
    }
    // Reuse the public lifecycle's existing exclusive stopped-owner lease.
    let _lease = super::source_bridge::lifecycle_lease(workspace)?;
    let plan = inspect_locked(
        workspace,
        &parent,
        transaction,
        previous.as_ref(),
        completed,
        receipt_sha256.is_some() || combined_completed_retirement(previous.as_ref(), transaction),
    )?;
    require_requested_completed_handoff(&plan, receipt_sha256)?;
    let evidence = digest(&bytes(&plan)?);
    if evidence != expected {
        return Err(format!("{LABEL} material evidence changed"));
    }
    publish_retirement(workspace, &parent, previous, plan)
}

/// An explicit receipt adds the existing combined handoff proof; it never
/// relaxes the terminal binding, live canonical owner or rollback predicates.
fn require_requested_completed_handoff(
    plan: &Plan,
    receipt_sha256: Option<&str>,
) -> Result<(), String> {
    if let Some(expected) = receipt_sha256
        && (!valid_digest(expected)
            || !plan.completed_promotion
            || plan.historical_handoff_sha256.as_deref() != Some(expected))
    {
        return Err("completed handoff receipt changed".into());
    }
    Ok(())
}

fn combined_completed_retirement(previous: Option<&Journal>, transaction: &str) -> bool {
    previous.is_some_and(|j| {
        j.plan.transaction_id == transaction
            && j.plan.completed_promotion
            && j.plan.historical_handoff_sha256.is_some()
    })
}

/// Fold exact predecessor bookkeeping into the existing reviewed promote
/// command. The caller has already revalidated the successor's review.
#[cfg(windows)]
pub(crate) fn archive_completed_predecessor(
    workspace: &Path,
    next_sha256: &str,
) -> Result<(), String> {
    let parent = metadata(workspace)?;
    let _lock = create_delete_on_close_regular_lock(&parent, "promotion-operation.lock", LABEL)?;
    let previous = journal(&parent)?;
    let result = optional_child(&parent, "promotion-control")?
        .map(|control| read_optional_relative_regular(&control, "result.json", 4096, LABEL))
        .transpose()?
        .flatten()
        .map(|raw| serde_json::from_slice::<ReviewedPromotionResultV1>(&raw))
        .transpose()
        .map_err(|_| "completed predecessor result is unavailable")?;
    let Some(transaction) = automatic_predecessor(previous.as_ref(), result.as_ref(), next_sha256)?
    else {
        return Ok(());
    };
    let _lease = super::source_bridge::lifecycle_lease(workspace)?;
    let plan = inspect_locked(
        workspace,
        &parent,
        transaction,
        previous.as_ref(),
        true,
        true,
    )?;
    if plan.candidate_sha256 == next_sha256 {
        return Err("completed predecessor is the requested artifact".into());
    }
    publish_retirement(workspace, &parent, previous, plan)?;
    Ok(())
}

fn automatic_predecessor<'a>(
    previous: Option<&'a Journal>,
    result: Option<&'a ReviewedPromotionResultV1>,
    next_sha256: &str,
) -> Result<Option<&'a str>, String> {
    if let Some(j) = previous.filter(|j| j.phase != "COMPLETED") {
        if !combined_completed_retirement(Some(j), &j.plan.transaction_id)
            || j.plan.candidate_sha256 == next_sha256
        {
            return Err("stopped promotion retirement requires explicit resume".into());
        }
        return Ok(Some(&j.plan.transaction_id));
    }
    Ok(result
        .filter(|value| {
            value.state == "PROMOTION_COMPLETED"
                && value.serving_state.as_deref() == Some("STOPPED_AFTER_BOUNDED_OWNER")
                && value.candidate_sha256 != next_sha256
        })
        .map(|value| value.transaction_id.as_str()))
}

#[cfg(windows)]
fn retain_rollback_escrow(
    parent: &Guard,
    plan: &Plan,
) -> Result<Vec<crate::windows_protected_fs::RetainedReviewedArtifact>, String> {
    use crate::windows_protected_fs::retain_reviewed_regular_artifact as retain;
    let Some(binding) = &plan.rollback_escrow else {
        return Ok(Vec::new());
    };
    if !plan.valid_mode() {
        return Err(format!("{LABEL} rollback plan invalid"));
    }
    let escrow = child(parent, "release-recovery")?;
    let mut pins = vec![retain(
        &escrow,
        "current.json",
        &binding.pointer_sha256,
        2048,
        LABEL,
    )?];
    for (slot, sha256) in [
        (&binding.selected, &plan.prior_sha256),
        (&binding.displaced, &plan.candidate_sha256),
    ] {
        let directory = child(&escrow, &slot.slot)?;
        pins.push(retain(
            &directory,
            "catdesk.exe",
            sha256,
            128 * 1024 * 1024,
            LABEL,
        )?);
        pins.push(retain(
            &directory,
            "manifest.json",
            &slot.metadata_sha256,
            8192,
            LABEL,
        )?);
        pins.push(retain(
            &directory,
            "catdesk.exe.sha256",
            &slot.fingerprint_sha256,
            128,
            LABEL,
        )?);
    }
    Ok(pins)
}

#[cfg(windows)]
fn publish_retirement(
    workspace: &Path,
    parent: &Guard,
    previous: Option<Journal>,
    plan: Plan,
) -> Result<serde_json::Value, String> {
    let transaction = plan.transaction_id.clone();
    let evidence = digest(&bytes(&plan)?);
    // Retain the actual trusted disk pair through every metadata transition.
    // These handles forbid writes/deletes and never replace executable bytes.
    let mut release = Guard::acquire(workspace, LABEL)?;
    release.descend_existing("target", LABEL)?;
    release.descend_existing("release", LABEL)?;
    let _canonical = crate::windows_protected_fs::retain_reviewed_regular_artifact(
        &release,
        "catdesk.exe",
        plan.canonical_sha256(),
        128 * 1024 * 1024,
        LABEL,
    )?;
    let fingerprint = read_relative_regular(&release, "catdesk.exe.sha256", 128, LABEL)?;
    if std::str::from_utf8(&fingerprint)
        .map_err(|_| "retirement fingerprint invalid")?
        .trim()
        .to_ascii_lowercase()
        != plan.canonical_sha256()
    {
        return Err(format!("{LABEL} canonical fingerprint changed"));
    }
    let _fingerprint = crate::windows_protected_fs::retain_reviewed_regular_artifact(
        &release,
        "catdesk.exe.sha256",
        &digest(&fingerprint),
        128,
        LABEL,
    )?;
    let _rollback_pins = retain_rollback_escrow(parent, &plan)?;
    if let Some(old) = &previous {
        if old.phase == "COMPLETED" {
            verify_archive(parent, old)?;
            // Previous completion remains durable before replacing the current journal.
            let name = format!("{RECEIPT_PREFIX}{}.json", old.plan.transaction_id);
            let encoded = bytes(old)?;
            match read_optional_relative_regular(parent, &name, 65536, LABEL)? {
                Some(saved) if saved == encoded => {}
                None => write_new_regular_in(parent, &name, &encoded, LABEL)?,
                _ => return Err(format!("{LABEL} previous completion differs")),
            }
        }
    }
    let mut value = previous
        .filter(|v| v.plan.transaction_id == transaction)
        .unwrap_or(Journal {
            schema_version: 1,
            phase: "PREPARED".into(),
            evidence_sha256: evidence,
            plan,
        });
    update_journal(parent, &value)?;
    archive_locked(parent, &mut value, |_| Ok(()))?;
    Ok(summary(&value))
}

fn validate_completed_canonical_handoff(
    raw: &[u8],
    workspace: &Path,
    auth: &ReviewedPromotionAuthorizationV1,
) -> Result<CompletedCanonicalHandoff, String> {
    let root = canonical_directory(workspace, "retirement workspace")?;
    let value: CompletedCanonicalHandoff = serde_json::from_value(receipt_json(raw)?)
        .map_err(|_| "completed canonical handoff fields invalid")?;
    if value.schema_version != 4
        || value.status != "RECOVERED_PENDING_TRANSPORT_CHECK"
        || value.stage != "complete"
        || value.profile != "LOCAL_BACKEND_ONLY"
        || !value.mcp_authenticated
        || value.mcp_port != 3200
        || value.old_listener_ports != [3200]
        || value.old_pid == 0
        || value.new_pid == 0
        || value.old_pid == value.new_pid
        || value.build_sha256 != auth.candidate_sha256
        || value.completed_at_utc.len() != 28
        || value.new_process_started_at_utc.len() != 28
        || value.recovery.len() > 512
        || canonical_directory(Path::new(&value.workspace_path), "handoff workspace")? != root
        || canonical_workspace_file(&root, Path::new(&value.build_path), "handoff release")?
            != canonical_workspace_file(
                &root,
                &root.join("target/release/catdesk.exe"),
                "canonical release",
            )?
    {
        return Err("completed canonical handoff differs".into());
    }
    Ok(value)
}

// One exact native rename is the entire mutation. The completed promotion
// journal/authority stay unchanged, and the digest-named destination is the
// durable completion witness after a lost response. No new release authority,
// recovery journal, or implicit deletion of an unrelated latest receipt.
fn archive_completed_handoff_exact(
    handoffs: &Guard,
    expected_receipt: &str,
) -> Result<bool, String> {
    if !valid_digest(expected_receipt) {
        return Err("completed handoff digest invalid".into());
    }
    let destination = format!("retired-{expected_receipt}.json");
    match (
        read_optional_relative_regular(handoffs, "latest.json", 4096, LABEL)?,
        read_optional_relative_regular(handoffs, &destination, 4096, LABEL)?,
    ) {
        (Some(raw), None) if digest(&raw) == expected_receipt => {
            rename_exact_regular_child(handoffs, "latest.json", &destination, &raw, LABEL)?;
            if read_relative_regular(handoffs, &destination, 4096, LABEL)? != raw {
                return Err("completed handoff archive unproven".into());
            }
            Ok(true)
        }
        (None, Some(raw)) if digest(&raw) == expected_receipt => Ok(false),
        _ => Err("completed handoff outcome or location differs".into()),
    }
}

fn completed_handoff_evidence(
    workspace: &Path,
    parent: &Guard,
    transaction: &str,
    receipt_sha256: &str,
) -> Result<(serde_json::Value, String), String> {
    if !valid_id(transaction) || !valid_digest(receipt_sha256) {
        return Err("completed handoff identity invalid".into());
    }
    let prior = journal(parent)?.ok_or("completed retirement authority absent")?;
    if prior.phase != "COMPLETED"
        || !prior.plan.completed_promotion
        || prior.plan.transaction_id != transaction
        || optional_child(parent, "promotion-control")?.is_some()
        || workspace
            .join(".catdesk/promotion-recovery/promotion-transaction.json")
            .try_exists()
            .map_err(|_| "promotion transaction unavailable")?
    {
        return Err("completed handoff retirement boundary differs".into());
    }
    verify_archive(parent, &prior)?;
    let archived = child(parent, &archive_name(transaction)?)?;
    let auth: ReviewedPromotionAuthorizationV1 = read_json(&archived, "authorization.json")?;
    validate_terminal_binding_for_kind(
        &auth,
        &read_json(&archived, "preflight.json")?,
        &read_json(&archived, "claim.json")?,
        &read_json(&archived, "result.json")?,
        &read_relative_regular(&archived, "worker-owner", 32, LABEL)?,
        transaction,
        true,
    )?;
    let producer = producer::for_authorization(workspace, &auth)?;
    let attestation = producer.validate_attestation(
        &auth.review_session_id,
        &auth.review_record_id,
        &auth.review_record_sha256,
        &auth.snapshot_expected,
        &auth.candidate_sha256,
    )?;
    if attestation.attestation_digest != auth.build_attestation_sha256
        || attestation.build_attempt_id != auth.build_attempt_id
        || prior.plan.candidate_sha256 != auth.candidate_sha256
        || prior.plan.prior_sha256 != auth.prior_canonical_sha256
    {
        return Err("completed handoff producer binding differs".into());
    }
    let recovery = child(parent, "promotion-recovery")?;
    validate_completed_receipt(&read_json(&recovery, "reviewed-promotion.json")?, &auth)?;
    let handoffs = child(parent, "restart-handoff")?;
    let saved = format!("retired-{receipt_sha256}.json");
    let (raw, done) = match (
        read_optional_relative_regular(&handoffs, "latest.json", 4096, LABEL)?,
        read_optional_relative_regular(&handoffs, &saved, 4096, LABEL)?,
    ) {
        (Some(raw), None) => (raw, false),
        (None, Some(raw)) => (raw, true),
        _ => return Err("completed handoff outcome or location differs".into()),
    };
    if digest(&raw) != receipt_sha256 {
        return Err("completed handoff receipt changed".into());
    }
    let handoff = validate_completed_canonical_handoff(&raw, workspace, &auth)?;
    let proof = inspect_owners_for_pair(
        workspace,
        &auth,
        None,
        &accepted_helper(workspace, &auth)?,
        false,
        None,
        None,
        &auth.candidate_sha256,
        Some(&handoff),
    )?;
    let evidence = digest(&bytes(&serde_json::json!({
        "schemaVersion":1,"retirementEvidenceSha256":prior.evidence_sha256,
        "receiptSha256":receipt_sha256,"trustedOwnerProof":proof
    }))?);
    Ok((
        serde_json::json!({"state":if done {"COMPLETED"}else{"ELIGIBLE"},
        "transactionId":transaction,"receiptSha256":receipt_sha256,"evidenceSha256":evidence,
        "canonicalSha256":auth.candidate_sha256,"productionBinaryChanged":false,
        "sourceAuthorityCreated":false}),
        auth.candidate_sha256,
    ))
}

pub(crate) fn inspect_completed_handoff(
    workspace: &Path,
    transaction: &str,
    receipt_sha256: &str,
) -> Result<serde_json::Value, String> {
    let parent = metadata(workspace)?;
    let _lock = create_delete_on_close_regular_lock(&parent, "promotion-operation.lock", LABEL)?;
    let _lifecycle = super::source_bridge::lifecycle_lease(workspace)?;
    completed_handoff_evidence(workspace, &parent, transaction, receipt_sha256).map(|v| v.0)
}

pub(crate) fn retire_completed_handoff(
    workspace: &Path,
    transaction: &str,
    receipt_sha256: &str,
    expected_evidence: &str,
) -> Result<serde_json::Value, String> {
    if !valid_digest(expected_evidence) {
        return Err("completed handoff evidence invalid".into());
    }
    let parent = metadata(workspace)?;
    let _lock = create_delete_on_close_regular_lock(&parent, "promotion-operation.lock", LABEL)?;
    let _lifecycle = super::source_bridge::lifecycle_lease(workspace)?;
    let (mut result, canonical_sha256) =
        completed_handoff_evidence(workspace, &parent, transaction, receipt_sha256)?;
    if result["evidenceSha256"] != expected_evidence {
        return Err("completed handoff evidence changed".into());
    }
    let mut release = Guard::acquire(workspace, LABEL)?;
    release.descend_existing("target", LABEL)?;
    release.descend_existing("release", LABEL)?;
    let _binary = crate::windows_protected_fs::retain_reviewed_regular_artifact(
        &release,
        "catdesk.exe",
        &canonical_sha256,
        128 * 1024 * 1024,
        LABEL,
    )?;
    let fingerprint = read_relative_regular(&release, "catdesk.exe.sha256", 128, LABEL)?;
    if std::str::from_utf8(&fingerprint)
        .map_err(|_| "handoff fingerprint invalid")?
        .trim()
        != canonical_sha256
    {
        return Err("completed handoff fingerprint changed".into());
    }
    let _fingerprint = crate::windows_protected_fs::retain_reviewed_regular_artifact(
        &release,
        "catdesk.exe.sha256",
        &digest(&fingerprint),
        128,
        LABEL,
    )?;
    archive_completed_handoff_exact(&child(&parent, "restart-handoff")?, receipt_sha256)?;
    result["state"] = serde_json::Value::String("COMPLETED".into());
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reviewed_candidate_owner::OwnedCandidateChild;
    use std::sync::mpsc;

    fn cleanup_fixture(root: PathBuf) {
        let resolved = root.canonicalize().unwrap();
        let temp = std::env::temp_dir().canonicalize().unwrap();
        assert_eq!(resolved.parent(), Some(temp.as_path()));
        assert!(
            resolved
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("CatDesk-Retirement-Fixture-")
        );
        fs::remove_dir_all(resolved).unwrap();
    }

    fn terminal_fixture() -> (
        ReviewedPromotionAuthorizationV1,
        ReviewedPromotionPreflightV1,
        ReviewedPromotionClaimV1,
        ReviewedPromotionResultV1,
    ) {
        let auth = ReviewedPromotionAuthorizationV1 {
            schema_version: 1,
            generation: 1,
            authorization_id: "a".repeat(32),
            expires_at_unix: 1,
            candidate_relative_path: "candidate/catdesk.exe".into(),
            candidate_sha256: "b".repeat(64),
            prior_canonical_sha256: "c".repeat(64),
            promotion_script_sha256: "d".repeat(64),
            trusted_powershell_path: "fixture-interpreter".into(),
            trusted_powershell_sha256: "e".repeat(64),
            review_session_id: "fixture-review".into(),
            review_record_id: "fixture-record".into(),
            review_record_sha256: "f".repeat(64),
            transaction_id: "1".repeat(32),
            claim_id: "2".repeat(32),
            build_attestation_sha256: "3".repeat(64),
            build_attempt_id: "4".repeat(32),
            snapshot_id: "fixture-snapshot".into(),
            snapshot_authority_digest: "5".repeat(64),
            snapshot_manifest_digest: "6".repeat(64),
            build_policy_sha256: "7".repeat(64),
            cargo_sha256: "8".repeat(64),
            rustc_sha256: "9".repeat(64),
            snapshot_expected: ReviewedSourceSnapshotExpectedV1 {
                session_id: "fixture-review".into(),
                project_id: "catdesk".into(),
                approved_contract_hash: "a".repeat(64),
                logical_task_id: "fixture-task".into(),
                completion_artifact_ids: vec![],
                current_outputs: vec![],
                baseline_observations: vec![],
            },
            local_backend_only: true,
        };
        let preflight = ReviewedPromotionPreflightV1 {
            schema_version: 1,
            confirmation_token: "a".repeat(32),
            expires_at_unix: 1,
            authorization: auth.clone(),
        };
        let claim = ReviewedPromotionClaimV1 {
            schema_version: 1,
            authorization_id: auth.authorization_id.clone(),
            claim_id: auth.claim_id.clone(),
            transaction_id: auth.transaction_id.clone(),
            candidate_relative_path: auth.candidate_relative_path.clone(),
            state: "CLAIMED_PENDING".into(),
        };
        let result = ReviewedPromotionResultV1 {
            schema_version: 1,
            state: "PROMOTION_FAILED_OR_AMBIGUOUS".into(),
            authorization_generation: 1,
            candidate_sha256: auth.candidate_sha256.clone(),
            transaction_id: auth.transaction_id.clone(),
            serving_state: None,
        };
        (auth, preflight, claim, result)
    }

    #[test]
    fn explicit_completed_receipt_refuses_drift_without_touching_original_records() {
        let (root, mut value) = fixture();
        let parent = metadata(&root).unwrap();
        let control = child(&parent, "promotion-control").unwrap();
        let before = record_hashes(&control).unwrap();
        let journal_before = fs::read(root.join(".catdesk/promotion-retirement.json")).unwrap();
        let receipt = value.plan.historical_handoff_sha256.clone().unwrap();
        assert!(require_requested_completed_handoff(&value.plan, None).is_ok());
        assert!(require_requested_completed_handoff(&value.plan, Some(&receipt)).is_err());
        value.plan.completed_promotion = true;
        require_requested_completed_handoff(&value.plan, Some(&receipt)).unwrap();
        for wrong in ["", "../receipt", &"f".repeat(64)] {
            assert!(require_requested_completed_handoff(&value.plan, Some(wrong)).is_err());
        }
        value.plan.historical_handoff_sha256 = None;
        assert!(require_requested_completed_handoff(&value.plan, Some(&receipt)).is_err());
        assert_eq!(record_hashes(&control).unwrap(), before);
        assert!(root.join(".catdesk/restart-handoff/latest.json").is_file());
        assert_eq!(
            fs::read(root.join(".catdesk/promotion-retirement.json")).unwrap(),
            journal_before
        );
        drop(control);
        drop(parent);
        cleanup_fixture(root);
    }

    #[test]
    fn local_confirmation_refuses_drifted_source_pair_without_consuming_claim() {
        let root =
            std::env::temp_dir().join(format!("CatDesk-Retirement-Fixture-{}", Uuid::new_v4()));
        fs::create_dir_all(root.join("target/release")).unwrap();
        fs::create_dir_all(root.join("scripts")).unwrap();
        let control = reviewed_promotion_control_dir(&root);
        fs::create_dir_all(&control).unwrap();
        let (_, mut preflight, ..) = terminal_fixture();
        let candidate = root.join(&preflight.authorization.candidate_relative_path);
        fs::create_dir(candidate.parent().unwrap()).unwrap();
        fs::write(&candidate, b"fixture candidate").unwrap();
        let binary = root.join("target/release/catdesk.exe");
        let sidecar = root.join("target/release/catdesk.exe.sha256");
        fs::write(&binary, b"fixture prior").unwrap();
        let script = root.join("scripts/promote-reviewed-catdesk-build.ps1");
        fs::write(&script, b"# inert fixture").unwrap();
        preflight.expires_at_unix = now_unix() + 120;
        preflight.authorization.expires_at_unix = preflight.expires_at_unix;
        preflight.authorization.candidate_sha256 = sha256_file(&candidate).unwrap();
        preflight.authorization.prior_canonical_sha256 = sha256_file(&binary).unwrap();
        preflight.authorization.promotion_script_sha256 = sha256_file(&script).unwrap();
        // Reach the intended missing-producer refusal after the real, separate
        // interpreter gate; a dummy path no longer proves that boundary.
        let interpreter = crate::operator_facade::trusted_windows_powershell(&root).unwrap();
        preflight.authorization.trusted_powershell_path =
            interpreter.to_string_lossy().into_owned();
        preflight.authorization.trusted_powershell_sha256 = sha256_file(&interpreter).unwrap();
        let preflight_path = reviewed_promotion_preflight_path(&root);
        let prepared = serde_json::to_vec(&preflight).unwrap();
        fs::write(&preflight_path, &prepared).unwrap();
        let confirm = || {
            confirm_reviewed_promotion(
                &root,
                &candidate,
                &preflight.authorization.candidate_sha256,
                &preflight.confirmation_token,
            )
            .unwrap_err()
        };

        assert_eq!(confirm(), LOCAL_PROMOTION_PAIR_UNPROVEN);
        fs::write(&sidecar, "f".repeat(64)).unwrap();
        assert_eq!(confirm(), LOCAL_PROMOTION_PAIR_UNPROVEN);
        let expected = &preflight.authorization.prior_canonical_sha256;
        fs::write(&sidecar, format!("{}\r\n", expected.to_ascii_uppercase())).unwrap();
        let pins = pin_local_promotion_source_pair(&root, expected).unwrap();
        assert!(fs::write(&binary, b"unexpected binary write").is_err());
        assert!(fs::write(&sidecar, b"unexpected fingerprint write").is_err());
        drop(pins);
        assert_eq!(confirm(), "reviewed promotion evidence drifted");
        assert!(!reviewed_promotion_authorization_path(&root).exists());
        assert!(!reviewed_promotion_claim_path(&root).exists());
        assert!(!reviewed_promotion_worker_owner_path(&root).exists());
        assert_eq!(fs::read(preflight_path).unwrap(), prepared);
        assert_eq!(sha256_file(&binary).unwrap(), *expected);
        cleanup_fixture(root);
    }

    #[test]
    fn completed_handoff_requires_exact_success_profile_current_pair_and_workspace() {
        let (root, _) = fixture();
        fs::create_dir_all(root.join("target/release")).unwrap();
        fs::write(root.join("target/release/catdesk.exe"), b"fixture image").unwrap();
        let (auth, ..) = terminal_fixture();
        let value = serde_json::json!({
            "schemaVersion":4,"status":"RECOVERED_PENDING_TRANSPORT_CHECK",
            "completedAtUtc":"2026-01-01T01:01:02.0000000Z","oldPid":10,"newPid":11,
            "newProcessStartedAtUtc":"2026-01-01T01:01:01.0000000Z","mcpPort":3200,
            "oldListenerPorts":[3200],"workspacePath":root,"buildPath":root.join("target/release/catdesk.exe"),
            "buildSha256":auth.candidate_sha256,"stage":"complete","recovery":"fixture",
            "profile":"LOCAL_BACKEND_ONLY","mcpAuthenticated":true
        });
        let raw = bytes(&value).unwrap();
        validate_completed_canonical_handoff(&raw, &root, &auth).unwrap();
        let mut bom = vec![0xef, 0xbb, 0xbf];
        bom.extend_from_slice(&raw);
        validate_completed_canonical_handoff(&bom, &root, &auth).unwrap();
        for (key, invalid) in [
            ("schemaVersion", serde_json::json!(1)),
            ("status", serde_json::json!("SEND_ATTEMPTED")),
            ("stage", serde_json::json!("starting")),
            ("profile", serde_json::json!("UNKNOWN")),
            ("mcpAuthenticated", serde_json::json!(false)),
            ("mcpPort", serde_json::json!(3201)),
            ("oldListenerPorts", serde_json::json!([3200, 3201])),
            ("oldPid", serde_json::json!(0)),
            ("newPid", serde_json::json!(10)),
            (
                "buildSha256",
                serde_json::json!(auth.prior_canonical_sha256),
            ),
            ("workspacePath", serde_json::json!(root.join("target"))),
            ("buildPath", serde_json::json!(root.join("absent.exe"))),
            ("completedAtUtc", serde_json::json!("unknown")),
            ("newProcessStartedAtUtc", serde_json::json!("unknown")),
            ("unknownApproval", serde_json::json!(true)),
        ] {
            let mut changed = value.clone();
            changed[key] = invalid;
            assert!(
                validate_completed_canonical_handoff(&bytes(&changed).unwrap(), &root, &auth)
                    .is_err(),
                "{key}"
            );
        }
        cleanup_fixture(root);
    }

    #[test]
    fn completed_handoff_atomic_archive_recovers_lost_response_and_preserves_new_unknown() {
        let (root, mut value) = fixture();
        value.plan.schema_version = 2;
        value.plan.completed_promotion = true;
        value.plan.historical_handoff_sha256 = None;
        value.evidence_sha256 = digest(&bytes(&value.plan).unwrap());
        let parent = metadata(&root).unwrap();
        update_journal(&parent, &value).unwrap();
        archive_locked(&parent, &mut value, |_| Ok(())).unwrap();
        let original_journal = fs::read(root.join(".catdesk").join(JOURNAL)).unwrap();
        let handoffs = child(&parent, "restart-handoff").unwrap();
        let raw = fs::read(handoffs.path().join("latest.json")).unwrap();
        let receipt = digest(&raw);
        assert!(archive_completed_handoff_exact(&handoffs, &"0".repeat(64)).is_err());
        assert_eq!(fs::read(handoffs.path().join("latest.json")).unwrap(), raw);
        assert!(archive_completed_handoff_exact(&handoffs, &receipt).unwrap());
        assert!(!archive_completed_handoff_exact(&handoffs, &receipt).unwrap());
        assert_eq!(
            fs::read(handoffs.path().join(format!("retired-{receipt}.json"))).unwrap(),
            raw
        );
        assert_eq!(
            fs::read(root.join(".catdesk").join(JOURNAL)).unwrap(),
            original_journal
        );
        verify_archive(&parent, &value).unwrap();
        fs::write(handoffs.path().join("latest.json"), b"new unknown receipt").unwrap();
        assert!(archive_completed_handoff_exact(&handoffs, &receipt).is_err());
        assert_eq!(
            fs::read(handoffs.path().join("latest.json")).unwrap(),
            b"new unknown receipt"
        );
        drop(handoffs);
        drop(parent);
        cleanup_fixture(root);
    }

    #[test]
    fn completed_handoff_refuses_destination_collision_without_changing_either_file() {
        let (root, _) = fixture();
        let parent = metadata(&root).unwrap();
        let handoffs = child(&parent, "restart-handoff").unwrap();
        let raw = fs::read(handoffs.path().join("latest.json")).unwrap();
        let receipt = digest(&raw);
        let destination = handoffs.path().join(format!("retired-{receipt}.json"));
        fs::write(&destination, b"foreign destination").unwrap();
        assert!(archive_completed_handoff_exact(&handoffs, &receipt).is_err());
        assert_eq!(fs::read(destination).unwrap(), b"foreign destination");
        assert_eq!(fs::read(handoffs.path().join("latest.json")).unwrap(), raw);
        drop(handoffs);
        drop(parent);
        cleanup_fixture(root);
    }

    #[test]
    fn only_exact_expired_local_terminal_binding_is_eligible_for_further_checks() {
        let (auth, preflight, claim, result) = terminal_fixture();
        let id = auth.transaction_id.clone();
        validate_terminal_binding(&auth, &preflight, &claim, &result, id.as_bytes(), &id).unwrap();
        for scenario in [
            "live-lease",
            "serving-mode",
            "changed-authority",
            "claim",
            "result",
            "generation",
            "candidate",
            "serving-claim",
            "owner",
            "preflight-expiry",
        ] {
            let (mut a, mut p, mut c, mut r) = terminal_fixture();
            let mut owner = id.as_bytes().to_vec();
            match scenario {
                "live-lease" => {
                    a.expires_at_unix = u64::MAX;
                    p.expires_at_unix = u64::MAX;
                    p.authorization = a.clone()
                }
                "serving-mode" => {
                    a.local_backend_only = false;
                    p.authorization = a.clone()
                }
                "changed-authority" => p.authorization.review_record_sha256 = "0".repeat(64),
                "claim" => c.transaction_id = "9".repeat(32),
                "result" => r.state = "PROMOTION_COMPLETED".into(),
                "generation" => r.authorization_generation = 2,
                "candidate" => r.candidate_sha256 = "f".repeat(64),
                "serving-claim" => r.serving_state = Some("STOPPED_AFTER_BOUNDED_OWNER".into()),
                "owner" => owner.clear(),
                _ => p.expires_at_unix = 2,
            }
            assert!(
                validate_terminal_binding(&a, &p, &c, &r, &owner, &id).is_err(),
                "{scenario}"
            );
        }
    }

    #[test]
    fn completed_retirement_requires_exact_verified_stopped_success() {
        let (a, p, c, mut r) = terminal_fixture();
        let id = a.transaction_id.clone();
        r.state = "PROMOTION_COMPLETED".into();
        r.serving_state = Some("STOPPED_AFTER_BOUNDED_OWNER".into());
        validate_terminal_binding_for_kind(&a, &p, &c, &r, id.as_bytes(), &id, true).unwrap();
        assert!(validate_terminal_binding(&a, &p, &c, &r, id.as_bytes(), &id).is_err());
        for state in [None, Some("UNVERIFIED"), Some("SERVING")] {
            let mut changed = r.clone();
            changed.serving_state = state.map(str::to_string);
            assert!(
                validate_terminal_binding_for_kind(&a, &p, &c, &changed, id.as_bytes(), &id, true)
                    .is_err()
            );
        }
        for state in [
            "PROMOTION_FAILED_OR_AMBIGUOUS",
            "RUNNING",
            "CLAIMED_PENDING",
        ] {
            let mut changed = r.clone();
            changed.state = state.into();
            assert!(
                validate_terminal_binding_for_kind(&a, &p, &c, &changed, id.as_bytes(), &id, true)
                    .is_err()
            );
        }
        assert!(
            validate_terminal_binding_for_kind(&a, &p, &c, &r, b"wrong-owner", &id, true).is_err()
        );
        let mut live = a.clone();
        live.expires_at_unix = u64::MAX;
        let mut current = p.clone();
        current.expires_at_unix = live.expires_at_unix;
        current.authorization = live.clone();
        assert!(
            validate_terminal_binding_for_kind(&live, &current, &c, &r, id.as_bytes(), &id, true)
                .is_err()
        );
    }

    #[test]
    fn completed_receipt_must_bind_the_actual_canonical_promotion() {
        let (a, _, _, _) = terminal_fixture();
        let receipt = serde_json::json!({"schemaVersion":1,"transactionId":a.transaction_id,
            "authorizationId":a.authorization_id,"stage":"CANONICAL_HANDOFF_PROVEN",
            "candidateHash":a.candidate_sha256,"canonicalRelativePath":"target\\release\\catdesk.exe",
            "canonicalSha256":a.candidate_sha256});
        validate_completed_receipt(&serde_json::from_value(receipt.clone()).unwrap(), &a).unwrap();
        for field in [
            "transactionId",
            "authorizationId",
            "stage",
            "candidateHash",
            "canonicalRelativePath",
            "canonicalSha256",
        ] {
            let mut changed = receipt.clone();
            changed[field] = serde_json::json!("foreign");
            assert!(
                validate_completed_receipt(&serde_json::from_value(changed).unwrap(), &a).is_err(),
                "{field}"
            );
        }
        let mut changed = receipt.clone();
        changed["schemaVersion"] = serde_json::json!(2);
        assert!(validate_completed_receipt(&serde_json::from_value(changed).unwrap(), &a).is_err());
        let mut changed = receipt;
        changed["unknownAuthority"] = serde_json::json!(true);
        assert!(serde_json::from_value::<CompletedPromotionReceipt>(changed).is_err());
    }

    fn fixture() -> (PathBuf, Journal) {
        let root =
            std::env::temp_dir().join(format!("CatDesk-Retirement-Fixture-{}", Uuid::new_v4()));
        fs::create_dir_all(root.join(".catdesk/promotion-control")).unwrap();
        fs::create_dir_all(root.join(".catdesk/restart-handoff")).unwrap();
        let mut records = BTreeMap::new();
        for name in RECORDS {
            let raw = format!("disposable fixture {name}");
            fs::write(root.join(".catdesk/promotion-control").join(name), &raw).unwrap();
            records.insert(name.into(), digest(raw.as_bytes()));
        }
        let receipt = b"disposable historical receipt";
        fs::write(root.join(".catdesk/restart-handoff/latest.json"), receipt).unwrap();
        let plan = Plan {
            schema_version: 1,
            transaction_id: "a".repeat(32),
            prior_sha256: "b".repeat(64),
            candidate_sha256: "c".repeat(64),
            records,
            historical_handoff_sha256: Some(digest(receipt)),
            trusted_release_evidence_sha256: digest(b"DISPOSABLE_FIXTURE_NOT_RELEASE_AUTHORITY"),
            completed_promotion: false,
            rollback_escrow: None,
        };
        let journal = Journal {
            schema_version: 1,
            phase: "PREPARED".into(),
            evidence_sha256: digest(&bytes(&plan).unwrap()),
            plan,
        };
        let parent = metadata(&root).unwrap();
        update_journal(&parent, &journal).unwrap();
        drop(parent);
        (root, journal)
    }

    #[test]
    fn completed_archive_preserves_unrelated_handoff_and_recovers_interruption() {
        for stop in ["PROMOTION_RENAMED", "HANDOFF_RENAMED"] {
            let (root, mut value) = fixture();
            value.plan.schema_version = 2;
            value.plan.completed_promotion = true;
            value.plan.historical_handoff_sha256 = None;
            value.evidence_sha256 = digest(&bytes(&value.plan).unwrap());
            assert_eq!(value.plan.canonical_sha256(), value.plan.candidate_sha256);
            let parent = metadata(&root).unwrap();
            update_journal(&parent, &value).unwrap();
            assert!(
                archive_locked(&parent, &mut value, |point| {
                    if point == stop {
                        Err("fixture interruption".into())
                    } else {
                        Ok(())
                    }
                })
                .is_err()
            );
            let mut recovered = journal(&parent).unwrap().unwrap();
            archive_locked(&parent, &mut recovered, |_| Ok(())).unwrap();
            assert_eq!(recovered.phase, "COMPLETED");
            assert!(recovered.plan.completed_promotion);
            assert_eq!(
                fs::read(root.join(".catdesk/restart-handoff/latest.json")).unwrap(),
                b"disposable historical receipt"
            );
            verify_archive(&parent, &recovered).unwrap();
            archive_locked(&parent, &mut recovered, |_| {
                panic!("completed archive replayed mutation")
            })
            .unwrap();
            drop(parent);
            cleanup_fixture(root);
        }
    }

    #[test]
    fn legacy_retirement_plan_bytes_and_terminal_domains_remain_distinct() {
        let (root, mut value) = fixture();
        let old = bytes(&value.plan).unwrap();
        assert!(
            !String::from_utf8(old.clone())
                .unwrap()
                .contains("completedPromotion")
        );
        assert_eq!(
            bytes(&serde_json::from_slice::<Plan>(&old).unwrap()).unwrap(),
            old
        );
        assert_eq!(value.plan.canonical_sha256(), value.plan.prior_sha256);
        let parent = metadata(&root).unwrap();
        value.plan.completed_promotion = true;
        value.evidence_sha256 = digest(&bytes(&value.plan).unwrap());
        update_journal(&parent, &value).unwrap();
        assert!(
            journal(&parent).is_err(),
            "completed mode cannot borrow legacy plan schema"
        );
        value.plan.schema_version = 2;
        value.evidence_sha256 = digest(&bytes(&value.plan).unwrap());
        update_journal(&parent, &value).unwrap();
        assert!(journal(&parent).unwrap().unwrap().plan.completed_promotion);
        drop(parent);
        cleanup_fixture(root);
    }

    #[test]
    fn archive_preserves_bytes_and_completed_history_is_idempotent() {
        let (root, mut value) = fixture();
        let parent = metadata(&root).unwrap();
        assert!(ensure_ready(&root).is_err());
        archive_locked(&parent, &mut value, |_| Ok(())).unwrap();
        assert_eq!(value.phase, "COMPLETED");
        ensure_ready(&root).unwrap();
        archive_locked(&parent, &mut value, |_| {
            panic!("completed history must not execute another move")
        })
        .unwrap();
        assert!(!root.join(".catdesk/promotion-control").exists());
        assert!(!root.join(".catdesk/restart-handoff/latest.json").exists());
        drop(parent);
        cleanup_fixture(root);
    }

    #[test]
    fn result_readback_follows_exact_retirement_without_authorizing_promotion() {
        let (root, mut value) = fixture();
        let (auth, preflight, claim, mut result) = terminal_fixture();
        result.state = "PROMOTION_COMPLETED".into();
        result.serving_state = Some("STOPPED_AFTER_BOUNDED_OWNER".into());
        value.plan.schema_version = 2;
        value.plan.completed_promotion = true;
        value.plan.transaction_id = auth.transaction_id.clone();
        value.plan.prior_sha256 = auth.prior_canonical_sha256.clone();
        value.plan.candidate_sha256 = auth.candidate_sha256.clone();
        let control = reviewed_promotion_control_dir(&root);
        for (name, raw) in [
            ("authorization.json", bytes(&auth).unwrap()),
            ("preflight.json", bytes(&preflight).unwrap()),
            ("claim.json", bytes(&claim).unwrap()),
            ("result.json", bytes(&result).unwrap()),
            ("worker-owner", auth.transaction_id.as_bytes().to_vec()),
        ] {
            fs::write(control.join(name), raw).unwrap();
        }
        let parent = metadata(&root).unwrap();
        value.plan.records = record_hashes(&child(&parent, "promotion-control").unwrap()).unwrap();
        value.evidence_sha256 = digest(&bytes(&value.plan).unwrap());
        update_journal(&parent, &value).unwrap();
        drop(parent);
        let observe = || observe_local_reviewed_promotion(&root, &auth.candidate_sha256);

        assert!(observe().unwrap().get("archived").is_none());
        let parent = metadata(&root).unwrap();
        assert_eq!(
            archive_locked(&parent, &mut value, |_| Err("TEST_INTERRUPT".into())).unwrap_err(),
            "TEST_INTERRUPT"
        );
        drop(parent);
        let pending = observe().unwrap();
        assert_eq!(pending["state"], "PROMOTION_RESULT_PENDING_NO_RETRY");
        assert_eq!(pending["retirementPhase"], "PREPARED");
        assert_eq!(pending["transactionId"], auth.transaction_id);
        assert_eq!(
            existing_local_promotion_receipt(&root, &auth.candidate_sha256).unwrap_err(),
            "REVIEWED_PROMOTION_RECONCILIATION_REQUIRED"
        );

        let parent = metadata(&root).unwrap();
        archive_locked(&parent, &mut value, |_| Ok(())).unwrap();
        drop(parent);
        let retained = observe().unwrap();
        assert_eq!(retained["state"], "PROMOTION_COMPLETED");
        assert_eq!(retained["archived"], true);
        assert_eq!(retained["readOnly"], true);
        assert_eq!(retained["authorizationGeneration"], auth.generation);
        assert_eq!(
            observe_local_reviewed_promotion(&root, &"a".repeat(64)).unwrap()["state"],
            "PROMOTION_RESULT_NOT_LOCATED_NO_RETRY"
        );
        assert_eq!(
            existing_local_promotion_receipt(&root, &auth.candidate_sha256.to_uppercase())
                .unwrap_err(),
            "REVIEWED_PROMOTION_ALREADY_RETIRED_INSPECT_RESULT"
        );
        assert!(
            existing_local_promotion_receipt(&root, &"a".repeat(64))
                .unwrap()
                .is_none()
        );
        let parent = metadata(&root).unwrap();
        let name = format!("{RECEIPT_PREFIX}{}.json", value.plan.transaction_id);
        let historical = bytes(&value).unwrap();
        write_new_regular_in(&parent, &name, &historical, LABEL).unwrap();
        let mut successor = value.clone();
        successor.phase = "PREPARED".into();
        successor.plan.transaction_id = "d".repeat(32);
        successor.plan.candidate_sha256 = "e".repeat(64);
        successor.evidence_sha256 = digest(&bytes(&successor.plan).unwrap());
        update_journal(&parent, &successor).unwrap();
        drop(parent);
        assert_eq!(observe().unwrap(), retained);
        assert_eq!(
            existing_local_promotion_receipt(&root, &auth.candidate_sha256).unwrap_err(),
            "REVIEWED_PROMOTION_ALREADY_RETIRED_INSPECT_RESULT"
        );
        assert_eq!(
            observe_local_reviewed_promotion(&root, &successor.plan.candidate_sha256).unwrap()["state"],
            "PROMOTION_RESULT_PENDING_NO_RETRY"
        );
        let history_path = root.join(".catdesk").join(name);
        let different_name = root
            .join(".catdesk")
            .join(format!("{RECEIPT_PREFIX}{}.json", "f".repeat(32)));
        fs::write(&different_name, &historical).unwrap();
        assert!(observe().is_err());
        fs::remove_file(different_name).unwrap();
        assert_eq!(fs::read(&history_path).unwrap(), historical);
        assert!(!root.join(".catdesk/promotion-operation.lock").exists());
        let archived = root
            .join(".catdesk")
            .join(archive_name(&auth.transaction_id).unwrap());
        assert_eq!(
            fs::read(archived.join("result.json")).unwrap(),
            bytes(&result).unwrap()
        );
        fs::write(archived.join("result.json"), b"changed receipt").unwrap();
        assert!(observe().is_err());
        assert_eq!(
            existing_local_promotion_receipt(&root, &auth.candidate_sha256).unwrap_err(),
            "REVIEWED_PROMOTION_RECONCILIATION_REQUIRED"
        );
        assert!(!control.exists());
        cleanup_fixture(root);
    }

    #[test]
    fn five_core_records_are_valid_but_a_missing_authority_is_not() {
        let (root, mut value) = fixture();
        let receipt = b"\xef\xbb\xbf{\"fixture\":\"byte-preserved PowerShell receipt\"}";
        fs::write(root.join(".catdesk/restart-handoff/latest.json"), receipt).unwrap();
        value.plan.historical_handoff_sha256 = Some(digest(receipt));
        fs::remove_file(root.join(".catdesk/promotion-control/reviewed-build-attestation.json"))
            .unwrap();
        let parent = metadata(&root).unwrap();
        let control = child(&parent, "promotion-control").unwrap();
        value.plan.records = record_hashes(&control).unwrap();
        assert_eq!(value.plan.records.len(), 5);
        drop(control);
        value.evidence_sha256 = digest(&bytes(&value.plan).unwrap());
        update_journal(&parent, &value).unwrap();
        archive_locked(&parent, &mut value, |_| Ok(())).unwrap();
        ensure_ready(&root).unwrap();
        assert_eq!(
            fs::read(
                root.join(".catdesk/restart-handoff")
                    .join(format!("retired-{}.json", digest(receipt)))
            )
            .unwrap(),
            receipt
        );
        drop(parent);
        cleanup_fixture(root);

        let (root, _) = fixture();
        fs::remove_file(root.join(".catdesk/promotion-control/authorization.json")).unwrap();
        let parent = metadata(&root).unwrap();
        let control = child(&parent, "promotion-control").unwrap();
        assert!(record_hashes(&control).is_err());
        drop(control);
        drop(parent);
        cleanup_fixture(root);
    }

    fn history_fixture() -> (PathBuf, Journal, ReviewedPromotionPreflightV1) {
        let (root, mut journal) = fixture();
        let (mut auth, mut current, _, _) = terminal_fixture();
        auth.generation = 200;
        auth.expires_at_unix = 300;
        current.authorization = auth.clone();
        current.expires_at_unix = 300;
        let control = root.join(".catdesk/promotion-control");
        fs::write(control.join("authorization.json"), bytes(&auth).unwrap()).unwrap();
        fs::write(control.join("preflight.json"), bytes(&current).unwrap()).unwrap();
        let mut old = current;
        old.authorization.generation = 100;
        old.authorization.expires_at_unix = 150;
        old.expires_at_unix = 150;
        old.confirmation_token = "3".repeat(32);
        old.authorization.authorization_id = "4".repeat(32);
        old.authorization.transaction_id = "5".repeat(32);
        old.authorization.claim_id = "6".repeat(32);
        let raw = bytes(&old).unwrap();
        fs::write(
            control.join(format!("expired-preflight-{}.json", digest(&raw))),
            raw,
        )
        .unwrap();
        let parent = metadata(&root).unwrap();
        let guard = child(&parent, "promotion-control").unwrap();
        journal.plan.records = record_hashes(&guard).unwrap();
        journal.evidence_sha256 = digest(&bytes(&journal.plan).unwrap());
        drop(guard);
        drop(parent);
        (root, journal, old)
    }

    #[test]
    fn native_expired_preflight_is_archived_without_rewriting_its_bytes() {
        let (root, mut journal, old) = history_fixture();
        let raw = bytes(&old).unwrap();
        let name = format!("expired-preflight-{}.json", digest(&raw));
        let parent = metadata(&root).unwrap();
        update_journal(&parent, &journal).unwrap();
        archive_locked(&parent, &mut journal, |_| Ok(())).unwrap();
        verify_archive(&parent, &journal).unwrap();
        assert_eq!(journal.plan.records.len(), 7);
        assert_eq!(
            fs::read(
                root.join(".catdesk")
                    .join(archive_name(&journal.plan.transaction_id).unwrap())
                    .join(name)
            )
            .unwrap(),
            raw
        );
        drop(parent);
        cleanup_fixture(root);
    }

    #[test]
    fn native_renewal_clock_boundary_and_delayed_sampling_remain_retireable() {
        // Fresh generation is sampled before renewal's later expiration check.
        // Native renewal guarantees old expiry < fresh expiry, not < generation.
        for expiry in [200, 250] {
            let (root, mut journal, mut old) = history_fixture();
            let control = root.join(".catdesk/promotion-control");
            let original = bytes(&old).unwrap();
            fs::remove_file(control.join(format!("expired-preflight-{}.json", digest(&original))))
                .unwrap();
            old.expires_at_unix = expiry;
            old.authorization.expires_at_unix = expiry;
            let raw = bytes(&old).unwrap();
            let name = format!("expired-preflight-{}.json", digest(&raw));
            fs::write(control.join(&name), &raw).unwrap();
            let parent = metadata(&root).unwrap();
            let guard = child(&parent, "promotion-control").unwrap();
            journal.plan.records = record_hashes(&guard).unwrap();
            journal.evidence_sha256 = digest(&bytes(&journal.plan).unwrap());
            drop(guard);
            update_journal(&parent, &journal).unwrap();
            archive_locked(&parent, &mut journal, |_| Ok(())).unwrap();
            verify_archive(&parent, &journal).unwrap();
            assert_eq!(
                fs::read(
                    root.join(".catdesk")
                        .join(archive_name(&journal.plan.transaction_id).unwrap())
                        .join(name)
                )
                .unwrap(),
                raw
            );
            drop(parent);
            cleanup_fixture(root);
        }
    }

    #[test]
    fn expired_history_refuses_foreign_authority_invalid_ids_and_nonexpired_records() {
        let (root, _, old) = history_fixture();
        let control = root.join(".catdesk/promotion-control");
        let original = bytes(&old).unwrap();
        let original_name = format!("expired-preflight-{}.json", digest(&original));
        fs::remove_file(control.join(&original_name)).unwrap();
        type Mutation = Box<dyn Fn(&mut ReviewedPromotionPreflightV1)>;
        let mutations: Vec<Mutation> = vec![
            Box::new(|v| v.schema_version = 2),
            Box::new(|v| v.authorization.schema_version = 2),
            Box::new(|v| v.authorization.generation = 0),
            Box::new(|v| v.authorization.generation = 200),
            Box::new(|v| {
                v.expires_at_unix = 300;
                v.authorization.expires_at_unix = 300;
            }),
            Box::new(|v| v.expires_at_unix = 149),
            Box::new(|v| v.authorization.candidate_sha256 = "f".repeat(64)),
            Box::new(|v| v.authorization.review_record_id = "foreign-review".into()),
            Box::new(|v| v.authorization.snapshot_manifest_digest = "f".repeat(64)),
            Box::new(|v| v.authorization.local_backend_only = false),
            Box::new(|v| v.confirmation_token = "a".repeat(32)),
            Box::new(|v| v.authorization.claim_id = "not-an-id".into()),
            Box::new(|v| v.authorization.transaction_id = "1".repeat(32)),
        ];
        let parent = metadata(&root).unwrap();
        let guard = child(&parent, "promotion-control").unwrap();
        for mutate in mutations {
            let mut changed = old.clone();
            mutate(&mut changed);
            let raw = bytes(&changed).unwrap();
            let path = control.join(format!("expired-preflight-{}.json", digest(&raw)));
            fs::write(&path, raw).unwrap();
            assert!(record_hashes(&guard).is_err());
            fs::remove_file(path).unwrap();
        }
        for (name, raw) in [
            (original_name.clone(), b"changed".to_vec()),
            (
                format!("expired-preflight-{}.json", "A".repeat(64)),
                original.clone(),
            ),
            ("unknown.json".into(), original.clone()),
        ] {
            fs::write(control.join(&name), raw).unwrap();
            assert!(record_hashes(&guard).is_err());
            fs::remove_file(control.join(name)).unwrap();
        }
        for nested in [false, true] {
            let mut unknown: serde_json::Value = serde_json::from_slice(&original).unwrap();
            if nested {
                unknown["authorization"]["unexpected"] = serde_json::json!(true);
            } else {
                unknown["unexpected"] = serde_json::json!(true);
            }
            let raw = bytes(&unknown).unwrap();
            let path = control.join(format!("expired-preflight-{}.json", digest(&raw)));
            fs::write(&path, raw).unwrap();
            assert!(record_hashes(&guard).is_err());
            fs::remove_file(path).unwrap();
        }
        drop(guard);
        drop(parent);
        cleanup_fixture(root);
    }

    #[test]
    fn expired_history_inventory_is_bounded_and_current_authority_must_match() {
        let (root, _, mut old) = history_fixture();
        let control = root.join(".catdesk/promotion-control");
        let parent = metadata(&root).unwrap();
        let guard = child(&parent, "promotion-control").unwrap();
        for generation in 1..=MAX_EXPIRED_PREFLIGHT_RECORDS {
            old.authorization.generation = generation as u64;
            let raw = bytes(&old).unwrap();
            fs::write(
                control.join(format!("expired-preflight-{}.json", digest(&raw))),
                raw,
            )
            .unwrap();
        }
        assert!(record_hashes(&guard).is_err());
        drop(guard);
        drop(parent);
        cleanup_fixture(root);

        let (root, _, _) = history_fixture();
        let parent = metadata(&root).unwrap();
        let guard = child(&parent, "promotion-control").unwrap();
        fs::write(
            root.join(".catdesk/promotion-control/preflight.json"),
            b"{}",
        )
        .unwrap();
        assert!(record_hashes(&guard).is_err());
        drop(guard);
        drop(parent);
        cleanup_fixture(root);
    }

    #[test]
    fn receipt_decoder_accepts_one_utf8_bom_and_refuses_unknown_encoding() {
        for raw in [
            b"{\"schemaVersion\":4}".as_slice(),
            b"\xef\xbb\xbf{\"schemaVersion\":4}".as_slice(),
        ] {
            assert_eq!(receipt_json(raw).unwrap()["schemaVersion"], 4);
        }
        for raw in [
            b"\xff\xfe{\0}".as_slice(),
            b"\xef\xbb\xbf\xef\xbb\xbf{}".as_slice(),
            b"unknown receipt".as_slice(),
        ] {
            assert!(receipt_json(raw).is_err());
        }
    }

    #[test]
    fn only_exact_local_intent_for_the_failed_attempt_can_be_reconciled() {
        let (root, _) = fixture();
        fs::create_dir(root.join("candidate")).unwrap();
        let candidate = root.join("candidate/catdesk.exe");
        fs::write(&candidate, b"disposable fixture, no executable authority").unwrap();
        let (mut auth, _, _, _) = terminal_fixture();
        auth.generation = 100;
        auth.expires_at_unix = 200;
        let intent = BackendOnlyIntent {
            schema_version: 4,
            status: "INTENT_RECORDED".into(),
            created_at_utc: "1970-01-01T00:02:30.0000000Z".into(),
            old_pid: 42,
            old_listener_ports: vec![3200],
            mcp_port: 3200,
            old_owns_configured_port: true,
            workspace_path: root.to_string_lossy().into(),
            build_path: candidate.to_string_lossy().into(),
            build_sha256: auth.candidate_sha256.clone(),
            startup_delay_seconds: 3,
            recovery: "fixture history retained".into(),
            profile: "LOCAL_BACKEND_ONLY".into(),
            mcp_authenticated: false,
        };
        let proof = serde_json::json!({"intentCreatedUnix":150});
        validate_failed_intent(&root, &auth, &intent, &proof).unwrap();
        for scenario in [
            "schema",
            "status",
            "profile",
            "authenticated",
            "pid",
            "port",
            "ports",
            "owned",
            "delay",
            "candidate",
            "workspace",
        ] {
            let mut bad = intent.clone();
            match scenario {
                "schema" => bad.schema_version = 3,
                "status" => bad.status = "RECOVERED_PENDING_TRANSPORT_CHECK".into(),
                "profile" => bad.profile = "UNKNOWN".into(),
                "authenticated" => bad.mcp_authenticated = true,
                "pid" => bad.old_pid = 0,
                "port" => bad.mcp_port = 3201,
                "ports" => bad.old_listener_ports.push(3201),
                "owned" => bad.old_owns_configured_port = false,
                "delay" => bad.startup_delay_seconds = 31,
                "candidate" => bad.build_sha256 = "f".repeat(64),
                _ => bad.workspace_path = root.parent().unwrap().to_string_lossy().into(),
            }
            assert!(
                validate_failed_intent(&root, &auth, &bad, &proof).is_err(),
                "{scenario}"
            );
        }
        for time in [69, 231] {
            assert!(
                validate_failed_intent(
                    &root,
                    &auth,
                    &intent,
                    &serde_json::json!({"intentCreatedUnix":time})
                )
                .is_err()
            );
        }
        assert!(validate_failed_intent(&root, &auth, &intent, &serde_json::json!({})).is_err());
        let mut raw = serde_json::to_value(&intent).unwrap();
        raw["unknownReceiptFlag"] = true.into();
        assert!(serde_json::from_value::<BackendOnlyIntent>(raw).is_err());
        cleanup_fixture(root);
    }

    #[test]
    fn every_interruption_boundary_resumes_without_repeating_a_move() {
        for stop in ["PROMOTION_RENAMED", "HANDOFF_RENAMED"] {
            let (root, mut value) = fixture();
            let parent = metadata(&root).unwrap();
            assert!(
                archive_locked(&parent, &mut value, |point| if point == stop {
                    Err("controlled interruption".into())
                } else {
                    Ok(())
                })
                .is_err()
            );
            assert!(ensure_ready(&root).is_err());
            let mut recovered = journal(&parent).unwrap().unwrap();
            archive_locked(&parent, &mut recovered, |_| Ok(())).unwrap();
            ensure_ready(&root).unwrap();
            drop(parent);
            cleanup_fixture(root);
        }
    }

    #[test]
    fn promotion_source_requires_completed_matching_retirement_and_no_new_handoff() {
        let (root, mut value) = fixture();
        let (mut auth, _, _, _) = terminal_fixture();
        auth.prior_canonical_sha256 = value.plan.prior_sha256.clone();
        auth.candidate_sha256 = value.plan.candidate_sha256.clone();
        assert!(admit_stopped_source(&root, &auth).is_err());
        let parent = metadata(&root).unwrap();
        archive_locked(&parent, &mut value, |_| Ok(())).unwrap();
        validate_stopped_source_history(&parent, &auth).unwrap();
        let mut changed = auth.clone();
        changed.candidate_sha256 = "f".repeat(64);
        assert!(validate_stopped_source_history(&parent, &changed).is_err());
        changed = auth.clone();
        changed.prior_canonical_sha256 = "f".repeat(64);
        assert!(validate_stopped_source_history(&parent, &changed).is_err());
        fs::write(
            root.join(".catdesk/restart-handoff/latest.json"),
            b"unknown new handoff",
        )
        .unwrap();
        assert!(admit_stopped_source(&root, &auth).is_err());
        assert_eq!(
            fs::read(root.join(".catdesk/restart-handoff/latest.json")).unwrap(),
            b"unknown new handoff"
        );
        drop(parent);
        cleanup_fixture(root);
    }

    #[test]
    fn retired_success_binds_the_predecessor_for_a_different_stopped_promotion() {
        let (root, mut value) = fixture();
        let handoff_sha256 = value.plan.historical_handoff_sha256.take().unwrap();
        value.plan.schema_version = 2;
        value.plan.completed_promotion = true;
        value.evidence_sha256 = digest(&bytes(&value.plan).unwrap());
        let (mut next, _, _, _) = terminal_fixture();
        next.transaction_id = "e".repeat(32);
        next.prior_canonical_sha256 = value.plan.candidate_sha256.clone();
        next.candidate_sha256 = "f".repeat(64);
        let parent = metadata(&root).unwrap();
        update_journal(&parent, &value).unwrap();
        assert!(validate_stopped_source_history(&parent, &next).is_err());
        archive_locked(&parent, &mut value, |_| Ok(())).unwrap();
        assert_eq!(
            validate_stopped_source_history(&parent, &next).unwrap_err(),
            "promotion source has an unresolved new handoff"
        );
        {
            let handoffs = child(&parent, "restart-handoff").unwrap();
            archive_completed_handoff_exact(&handoffs, &handoff_sha256).unwrap();
        }
        validate_stopped_source_history(&parent, &next).unwrap();
        for (prior, candidate, transaction) in [
            (
                &value.plan.prior_sha256,
                &next.candidate_sha256,
                &next.transaction_id,
            ),
            (
                &next.prior_canonical_sha256,
                &value.plan.candidate_sha256,
                &next.transaction_id,
            ),
            (
                &next.prior_canonical_sha256,
                &next.candidate_sha256,
                &value.plan.transaction_id,
            ),
        ] {
            let mut mismatched = next.clone();
            mismatched.prior_canonical_sha256 = prior.clone();
            mismatched.candidate_sha256 = candidate.clone();
            mismatched.transaction_id = transaction.clone();
            assert!(validate_stopped_source_history(&parent, &mismatched).is_err());
        }
        fs::write(
            root.join(".catdesk")
                .join(archive_name(&value.plan.transaction_id).unwrap())
                .join("claim.json"),
            b"changed archive",
        )
        .unwrap();
        assert!(validate_stopped_source_history(&parent, &next).is_err());
        drop(parent);
        cleanup_fixture(root);
    }

    #[test]
    fn completed_rollback_binds_the_exact_predecessor_for_the_next_artifact() {
        let (root, mut value) = fixture();
        let release = root.join("target/release");
        fs::create_dir_all(&release).unwrap();
        let escrow = root.join(".catdesk/release-recovery");
        let older_image = b"previous immutable executable fixture";
        let newer_image = b"displaced immutable executable fixture";
        value.plan.prior_sha256 = digest(older_image);
        value.plan.candidate_sha256 = digest(newer_image);
        let slot = |name: &str, generation, image: &[u8]| {
            let directory = escrow.join(name);
            fs::create_dir_all(&directory).unwrap();
            fs::write(directory.join("catdesk.exe"), image).unwrap();
            let fingerprint = format!("{}\n", digest(image));
            let manifest = serde_json::json!({"schemaVersion":1,"generation":generation,
                "sha256":digest(image),"source":"reviewed_promotion","capturedAtUtc":"2026-11-22T00:00:00Z"});
            let manifest = bytes(&manifest).unwrap();
            fs::write(directory.join("manifest.json"), &manifest).unwrap();
            fs::write(directory.join("catdesk.exe.sha256"), &fingerprint).unwrap();
            serde_json::json!({"slot":name,"generation":generation,
                "metadataSha256":digest(&manifest),"fingerprintSha256":digest(fingerprint.as_bytes())})
        };
        let selected = slot("slot-a", 1, older_image);
        let displaced = slot("slot-b", 2, newer_image);
        let pointer = bytes(&serde_json::json!({"schemaVersion":1,"slot":"slot-a",
            "generation":1,"sha256":value.plan.prior_sha256}))
        .unwrap();
        let pointer_path = escrow.join("current.json");
        fs::write(&pointer_path, &pointer).unwrap();
        fs::copy(
            escrow.join("slot-a/catdesk.exe"),
            release.join("catdesk.exe"),
        )
        .unwrap();
        fs::copy(
            escrow.join("slot-a/catdesk.exe.sha256"),
            release.join("catdesk.exe.sha256"),
        )
        .unwrap();

        let proof = serde_json::json!({"canonicalSha256":value.plan.prior_sha256,
            "rollbackEscrow":{"pointerSha256":digest(&pointer),"selected":selected,"displaced":displaced}});
        let current = &value.plan.candidate_sha256;
        let previous = &value.plan.prior_sha256;
        assert!(retirement_rollback_proof(&proof, current, None).is_err());
        let mut reversed = proof.clone();
        reversed["rollbackEscrow"]["selected"]["generation"] = serde_json::json!(2);
        assert!(retirement_rollback_proof(&reversed, current, Some(previous)).is_err());
        value.plan.rollback_escrow =
            retirement_rollback_proof(&proof, current, Some(previous)).unwrap();
        value.plan.schema_version = 3;
        value.plan.completed_promotion = true;
        assert!(value.plan.valid_mode());
        assert_eq!(value.plan.canonical_sha256(), value.plan.prior_sha256);
        let mut unbound = value.plan.clone();
        unbound.historical_handoff_sha256 = None;
        assert!(!unbound.valid_mode());

        let parent = metadata(&root).unwrap();
        let pins = retain_rollback_escrow(&parent, &value.plan).unwrap();
        assert_eq!(pins.len(), 7);
        assert!(
            fs::OpenOptions::new()
                .write(true)
                .open(&pointer_path)
                .is_err()
        );
        drop(pins);
        let state = publish_retirement(&root, &parent, None, value.plan.clone()).unwrap();
        assert_eq!(state["state"], "COMPLETED");
        let retired = journal(&parent).unwrap().unwrap();
        verify_archive(&parent, &retired).unwrap();
        let (mut next, _, _, _) = terminal_fixture();
        next.transaction_id = "e".repeat(32);
        next.candidate_sha256 = "f".repeat(64);
        next.prior_canonical_sha256 = value.plan.prior_sha256.clone();
        validate_stopped_source_history(&parent, &next).unwrap();
        let mut repeat_displaced = next.clone();
        repeat_displaced.candidate_sha256 = value.plan.candidate_sha256.clone();
        assert!(validate_stopped_source_history(&parent, &repeat_displaced).is_err());
        fs::write(&pointer_path, b"drifted pointer").unwrap();
        assert!(validate_stopped_source_history(&parent, &next).is_err());
        verify_archive(&parent, &retired).unwrap();
        fs::write(&pointer_path, pointer).unwrap();
        fs::write(escrow.join("slot-b/catdesk.exe"), b"drifted slot").unwrap();
        assert!(validate_stopped_source_history(&parent, &next).is_err());
        drop(parent);
        cleanup_fixture(root);
    }

    #[test]
    fn automatic_successor_archive_only_selects_completed_stopped_history() {
        let (root, mut value) = fixture();
        let (_, _, _, mut result) = terminal_fixture();
        result.transaction_id = value.plan.transaction_id.clone();
        result.candidate_sha256 = value.plan.candidate_sha256.clone();
        result.state = "PROMOTION_COMPLETED".into();
        result.serving_state = Some("STOPPED_AFTER_BOUNDED_OWNER".into());
        let next = "f".repeat(64);
        assert_eq!(
            automatic_predecessor(None, Some(&result), &next).unwrap(),
            Some(value.plan.transaction_id.as_str())
        );
        assert!(
            automatic_predecessor(None, Some(&result), &result.candidate_sha256)
                .unwrap()
                .is_none()
        );
        assert!(automatic_predecessor(Some(&value), Some(&result), &next).is_err());
        let mut other = result.clone();
        other.state = "PROMOTION_FAILED_OR_AMBIGUOUS".into();
        assert!(
            automatic_predecessor(None, Some(&other), &next)
                .unwrap()
                .is_none()
        );
        other.state = result.state.clone();
        other.serving_state = Some("UNVERIFIED".into());
        assert!(
            automatic_predecessor(None, Some(&other), &next)
                .unwrap()
                .is_none()
        );

        value.plan.schema_version = 2;
        value.plan.completed_promotion = true;
        value.evidence_sha256 = digest(&bytes(&value.plan).unwrap());
        let parent = metadata(&root).unwrap();
        update_journal(&parent, &value).unwrap();
        assert!(
            archive_locked(&parent, &mut value, |point| if point == "HANDOFF_RENAMED" {
                Err("controlled interruption".into())
            } else {
                Ok(())
            })
            .is_err()
        );
        let mut pending = journal(&parent).unwrap().unwrap();
        assert_eq!(
            automatic_predecessor(Some(&pending), None, &next).unwrap(),
            Some(value.plan.transaction_id.as_str())
        );
        assert!(automatic_predecessor(Some(&pending), None, &result.candidate_sha256).is_err());
        archive_locked(&parent, &mut pending, |_| Ok(())).unwrap();
        assert!(
            automatic_predecessor(Some(&pending), None, &next)
                .unwrap()
                .is_none()
        );
        verify_archive(&parent, &pending).unwrap();
        drop(parent);
        cleanup_fixture(root);
    }

    #[test]
    fn changed_records_archive_collision_and_unknown_receipts_remain_quarantined() {
        for scenario in ["record", "collision", "receipt", "unexpected"] {
            let (root, mut value) = fixture();
            let parent = metadata(&root).unwrap();
            match scenario {
                "record" => fs::write(
                    root.join(".catdesk/promotion-control/claim.json"),
                    b"changed",
                )
                .unwrap(),
                "collision" => fs::create_dir(
                    root.join(".catdesk")
                        .join(archive_name(&value.plan.transaction_id).unwrap()),
                )
                .unwrap(),
                "receipt" => fs::write(
                    root.join(".catdesk/restart-handoff/latest.json"),
                    b"unrelated current receipt",
                )
                .unwrap(),
                _ => fs::write(
                    root.join(".catdesk/promotion-control/unrelated.json"),
                    b"unknown",
                )
                .unwrap(),
            }
            assert!(
                archive_locked(&parent, &mut value, |_| Ok(())).is_err(),
                "{scenario}"
            );
            assert!(ensure_ready(&root).is_err());
            if scenario == "receipt" {
                assert_eq!(
                    fs::read(root.join(".catdesk/restart-handoff/latest.json")).unwrap(),
                    b"unrelated current receipt"
                )
            }
            drop(parent);
            cleanup_fixture(root);
        }
    }

    #[test]
    fn release_operation_lock_is_exclusive_and_does_not_block_another_workspace() {
        let (a, _) = fixture();
        let (b, _) = fixture();
        let lease = mutation_lease(&a).unwrap();
        assert!(mutation_lease(&a).is_err());
        drop(mutation_lease(&b).unwrap());
        drop(lease);
        drop(mutation_lease(&a).unwrap());
        cleanup_fixture(a);
        cleanup_fixture(b);
    }

    #[test]
    fn journal_tampering_never_enables_a_new_preflight() {
        let (root, mut value) = fixture();
        value.plan.candidate_sha256 = "d".repeat(64);
        let parent = metadata(&root).unwrap();
        update_journal(&parent, &value).unwrap();
        assert!(journal(&parent).is_err());
        assert!(ensure_ready(&root).is_err());
        drop(parent);
        cleanup_fixture(root);
    }

    #[test]
    fn hard_kill_fixture() {
        let Ok(root) = std::env::var("CATDESK_RETIREMENT_FIXTURE_ROOT") else {
            return;
        };
        let root = PathBuf::from(root);
        assert!(
            root.starts_with(std::env::temp_dir())
                && root
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("CatDesk-Retirement-Fixture-")
        );
        let stop = std::env::var("CATDESK_RETIREMENT_FIXTURE_STOP").unwrap();
        let parent = metadata(&root).unwrap();
        let _lock = create_delete_on_close_regular_lock(&parent, "promotion-operation.lock", LABEL)
            .unwrap();
        let mut value = journal(&parent).unwrap().unwrap();
        archive_locked(&parent, &mut value, |point| {
            if point == stop {
                println!("RETIREMENT_CHECKPOINT");
                std::io::stdout().flush().unwrap();
                thread::sleep(Duration::from_secs(60))
            }
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn image_owner_fixture() {
        if std::env::var("CATDESK_RETIREMENT_IMAGE_OWNER").as_deref() == Ok("fixture-only") {
            thread::sleep(Duration::from_secs(60))
        }
    }

    #[test]
    fn actual_owned_image_blocks_readonly_inspection_until_its_job_exits() {
        let (root, _) = fixture();
        fs::create_dir_all(root.join("scripts")).unwrap();
        fs::create_dir_all(root.join("candidate")).unwrap();
        fs::create_dir_all(root.join("target/release")).unwrap();
        fs::write(
            root.join("target/release/catdesk.exe"),
            b"disposable prior image",
        )
        .unwrap();
        fs::write(
            root.join("slot.json"),
            b"disposable fixture slot, not release authority",
        )
        .unwrap();
        let helper = r#"
function Get-CatDeskRecoverySha256($Path){$s=[Security.Cryptography.SHA256]::Create();try{([BitConverter]::ToString($s.ComputeHash([IO.File]::ReadAllBytes($Path))).Replace('-','')).ToLowerInvariant()}finally{$s.Dispose()}}
function Get-CatDeskCanonicalPairEvidence($Root){$p=Join-Path $Root 'target/release/catdesk.exe';[pscustomobject]@{Binary=$p;Hash=Get-CatDeskRecoverySha256 $p}}
function Get-CatDeskLastKnownGoodRelease($Root){[pscustomobject]@{Slot='slot-b';Generation=2;Hash=(Get-CatDeskCanonicalPairEvidence $Root).Hash;Metadata=(Join-Path $Root 'slot.json')}}
function Get-NetTCPConnection{[CmdletBinding()]param([string]$State)}
"#;
        let hp = root.join("scripts/catdesk-release-recovery.ps1");
        fs::write(&hp, helper).unwrap();
        let candidate = root.join("candidate/catdesk.exe");
        fs::copy(std::env::current_exe().unwrap(), &candidate).unwrap();
        let (mut auth, _, _, _) = terminal_fixture();
        auth.prior_canonical_sha256 =
            sha256_file(&root.join("target/release/catdesk.exe")).unwrap();
        let mut command = Command::new(&candidate);
        command
            .args([
                "--exact",
                "daemon_reload::retirement::tests::image_owner_fixture",
                "--nocapture",
            ])
            .env("CATDESK_RETIREMENT_IMAGE_OWNER", "fixture-only")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut owner = OwnedCandidateChild::spawn(&mut command).unwrap();
        let refused = inspect_owners(&root, &auth, None, &sha256_file(&hp).unwrap()).is_err();
        owner.terminate_tree_and_confirm_quiescent().unwrap();
        drop(owner);
        assert!(
            refused,
            "a mapped owned candidate must block retirement even without a listener"
        );
        inspect_owners(&root, &auth, None, &sha256_file(&hp).unwrap()).unwrap();
        cleanup_fixture(root);
    }

    #[test]
    fn actual_windows_owner_kill_preserves_journal_and_fresh_owner_recovers() {
        for stop in ["PROMOTION_RENAMED", "HANDOFF_RENAMED"] {
            let (root, _) = fixture();
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args([
                    "--exact",
                    "daemon_reload::retirement::tests::hard_kill_fixture",
                    "--nocapture",
                ])
                .env("CATDESK_RETIREMENT_FIXTURE_ROOT", &root)
                .env("CATDESK_RETIREMENT_FIXTURE_STOP", stop)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            let mut owner = OwnedCandidateChild::spawn(&mut command).unwrap();
            let out = owner.child_mut().stdout.take().unwrap();
            let (tx, rx) = mpsc::channel();
            let reader = thread::spawn(move || {
                use std::io::BufRead;
                let mut stream = std::io::BufReader::new(out);
                let mut line = String::new();
                while stream.read_line(&mut line).unwrap_or(0) > 0 {
                    if line.contains("RETIREMENT_CHECKPOINT") {
                        let _ = tx.send(());
                        break;
                    }
                    line.clear()
                }
            });
            let reached = rx.recv_timeout(Duration::from_secs(8)).is_ok();
            owner.terminate_tree_and_confirm_quiescent().unwrap();
            drop(owner);
            reader.join().unwrap();
            assert!(reached, "owned fixture did not reach {stop}");
            let parent = metadata(&root).unwrap();
            let _lease = mutation_lease(&root).unwrap();
            let mut value = journal(&parent).unwrap().unwrap();
            archive_locked(&parent, &mut value, |_| Ok(())).unwrap();
            ensure_ready(&root).unwrap();
            drop(_lease);
            drop(parent);
            cleanup_fixture(root);
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn inspect(_workspace: &Path, _transaction: &str) -> Result<serde_json::Value, String> {
    Err("stopped promotion retirement requires Windows".into())
}
#[cfg(not(windows))]
pub(crate) fn retire(
    _workspace: &Path,
    _transaction: &str,
    _expected: &str,
) -> Result<serde_json::Value, String> {
    Err("stopped promotion retirement requires Windows".into())
}
