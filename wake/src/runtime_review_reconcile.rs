//! One no-send reconciliation of an already-dispatched source review.
use super::*;
use crate::store::Delivery;
use serde_json::{Value, json};
use std::cell::Cell;

/// Content-free failure detail for the existing no-send inspection path.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmissionDiagnosisReport {
    pub diagnosis: Option<Value>,
    pub failure: Option<String>,
    pub diagnostic: SnapshotDiagnostic,
}

struct DiagnosisOutcome {
    result: Result<Value>,
    diagnostic: SnapshotDiagnostic,
}

impl DiagnosisOutcome {
    fn report(self) -> SubmissionDiagnosisReport {
        let (diagnosis, failure) = match self.result {
            Ok(value) => (Some(value), None),
            Err(reason) => (None, Some(submission_diagnostic_code(&reason))),
        };
        SubmissionDiagnosisReport {
            diagnosis,
            failure,
            diagnostic: self.diagnostic,
        }
    }
}

fn submission_diagnostic_code(reason: &str) -> String {
    match reason {
        "SCOPED_DIAGNOSE_TIMEOUT"
        | "SCOPED_DIAGNOSE_FRAME_INVALID"
        | "SCOPED_DIAGNOSE_UNAVAILABLE"
        | "SCOPED_DIAGNOSE_PACKAGE_UNSUPPORTED"
        | "SCOPED_RECONCILE_HOST_NOT_STOPPED"
        | "SCOPED_RECONCILE_ARGUMENTS_INVALID"
        | "SCOPED_RECONCILE_DELIVERY_MISSING"
        | "SCOPED_RECONCILE_DELIVERY_INVALID"
        | "SCOPED_RECONCILE_SCOPE_CHANGED"
        | "SCOPED_RECONCILE_ADAPTER_FAILED"
        | "WEB_REVIEW_RECONCILE_RECORD_MISSING"
        | "WEB_REVIEW_RECONCILE_DISPATCH_REQUIRED"
        | "WEB_REVIEW_PROJECT_UNAVAILABLE"
        | "WEB_REVIEW_REGISTRY_UNAVAILABLE"
        | "DISPATCH_AUTHORITY_UNAVAILABLE"
        | "CANCELLED" => reason.into(),
        _ => {
            let code = snapshot_diagnostic_code(reason);
            if code == "SOURCE_SNAPSHOT_FAILED" {
                "SCOPED_DIAGNOSE_FAILED".into()
            } else {
                code
            }
        }
    }
}

/// The caller holds its project registration lock while checking historical
/// grant dispatch and running `commit`. Neither check grants another submit.
pub fn reconcile_scoped_review_guarded<F>(
    store: &Store,
    project: &str,
    target: &Target,
    event: &str,
    keep_running: &dyn Fn() -> Result<()>,
    with_authority: F,
) -> Result<Value>
where
    F: FnMut(&Delivery, &mut dyn FnMut() -> Result<()>) -> Result<()>,
{
    reconcile_with_adapter(
        store,
        project,
        target,
        event,
        keep_running,
        with_authority,
        Duration::from_secs(90),
        |deadline, guard| {
            let installed = installed_bootstrap_directory(store)?;
            let bytes = std::fs::read(installed.join("adapter.py"))
                .map_err(|_| "BROWSER_ADAPTER_UNAVAILABLE")?;
            if !bytes
                .windows(b"def reconcile_submission(".len())
                .any(|part| part == b"def reconcile_submission(")
                || !bytes
                    .windows(b"SENT_PENDING_RESPONSE".len())
                    .any(|part| part == b"SENT_PENDING_RESPONSE")
            {
                return Err("SCOPED_RECONCILE_PACKAGE_UNSUPPORTED".into());
            }
            Adapter::spawn_from_installed_guarded(
                store.root(),
                &installed,
                deadline.saturating_duration_since(Instant::now()),
                guard,
            )
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn reconcile_with_adapter<A, F>(
    store: &Store,
    project: &str,
    target: &Target,
    event: &str,
    keep_running: &dyn Fn() -> Result<()>,
    mut with_authority: F,
    maximum: Duration,
    connect: impl FnOnce(Instant, &dyn Fn() -> Result<()>) -> Result<A>,
) -> Result<Value>
where
    A: SubmissionAdapter,
    F: FnMut(&Delivery, &mut dyn FnMut() -> Result<()>) -> Result<()>,
{
    let started = Instant::now();
    let deadline = started + maximum;
    let owner_guard = || {
        if Instant::now() >= deadline {
            return Err("SCOPED_RECONCILE_TIMEOUT".into());
        }
        if desired(store)? != "STOPPED" {
            return Err("SCOPED_RECONCILE_HOST_NOT_STOPPED".into());
        }
        Ok(())
    };
    let guard = || -> Result<()> {
        owner_guard()?;
        keep_running()?;
        owner_guard()
    };
    guard()?;
    target.validate()?;
    if !crate::protocol::valid_id(project) || !crate::protocol::valid_id(event) {
        return Err("SCOPED_RECONCILE_ARGUMENTS_INVALID".into());
    }
    let _owner = store.host_lock()?;
    guard()?;
    let delivery = submitting_delivery(store, project, target, event)?;
    let unchanged = || -> Result<()> {
        if store.config()?.targets.get(project) != Some(target)
            || store.delivery(event)?.as_ref() != Some(&delivery)
        {
            return Err("SCOPED_RECONCILE_SCOPE_CHANGED".into());
        }
        Ok(())
    };
    unchanged()?;
    with_authority(&delivery, &mut || Ok(()))?;
    guard()?;
    let mut adapter = connect(deadline, &guard)?;
    let observed = read_receipt(&mut adapter, &delivery, deadline, &guard);
    // Cleanup shares the same total budget. Even a valid receipt does not
    // authorize mutation after cancellation or a deadline reached in cleanup.
    adapter.finish(
        deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_secs(5)),
    );
    drop(adapter);
    let receipt = observed?;
    guard()?;
    unchanged()?;
    with_authority(&delivery, &mut || {
        // Registration lock is held; do not call the paired-target reader here.
        owner_guard()?;
        unchanged()?;
        // Both writes require positive receipt evidence. An I/O failure can
        // retain a partial positive commit; never clear it or replay the USER.
        store.record_exact_receipt_timer(event, &receipt)?;
        store.reconcile_submitting_sent(event, receipt.clone())?;
        Ok(())
    })?;
    Ok(json!({"reconciled":true,"phase":"SENT","receipt":receipt,
        "browserReadOnly":true,"sendAttempted":false,"workResolved":false,
        "hostStarted":false,"schedulerStarted":false,"desiredStateChanged":false,
        "diagnostic":{"phase":"COMPLETE","elapsedMillis":started.elapsed().as_millis(),
        "budgetMillis":maximum.as_millis()}}))
}

fn submitting_delivery(
    store: &Store,
    project: &str,
    target: &Target,
    event: &str,
) -> Result<Delivery> {
    pending_review_delivery(store, project, target, event, &[Phase::Submitting])
}

fn pending_review_delivery(
    store: &Store,
    project: &str,
    target: &Target,
    event: &str,
    phases: &[Phase],
) -> Result<Delivery> {
    let delivery = store
        .delivery(event)?
        .ok_or("SCOPED_RECONCILE_DELIVERY_MISSING")?;
    delivery.event.validate()?;
    if !phases.contains(&delivery.phase)
        || delivery.receipt.is_some()
        || delivery.event.event_id != event
        || delivery.event.project_id != project
        || delivery.event.event_type != "source_review"
        || delivery.target != *target
        || delivery.event.target_generation != target.generation
        || delivery.message_digest != crate::protocol::digest(&delivery.event.message)
        || delivery.event.audit_references.len() != 1
        || !delivery.event.audit_references[0].starts_with("catdesk-review-v1:")
        || delivery.event.audit_references[0] == "catdesk-review-v1:"
    {
        return Err("SCOPED_RECONCILE_DELIVERY_INVALID".into());
    }
    Ok(delivery)
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ComposerStructureObservation {
    schema_version: u8,
    reason: String,
    nodes_examined: u64,
}

impl ComposerStructureObservation {
    fn valid(&self) -> bool {
        if self.schema_version != 1 || self.nodes_examined > 256 {
            return false;
        }
        match self.reason.as_str() {
            "EDITOR_UNAVAILABLE" | "EDITOR_AMBIGUOUS" | "DOCUMENT_LOADING" | "UNAVAILABLE" => {
                self.nodes_examined == 0
            }
            "PLAIN"
            | "UNSUPPORTED_NODE"
            | "UNSUPPORTED_TAG"
            | "NONEMPTY_EMPTY_MARKER"
            | "ATTRIBUTE_STYLE"
            | "ATTRIBUTE_CONTENTEDITABLE"
            | "ATTRIBUTE_DATA_OTHER"
            | "ATTRIBUTE_OTHER"
            | "INVALID_DIRECTION"
            | "HIDDEN_NODE"
            | "NODE_LIMIT" => self.nodes_examined > 0,
            _ => false,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SubmissionObservation {
    composer_class: String,
    composer_bytes: u64,
    legacy_available: bool,
    readers_agree: Option<bool>,
    legacy_matches_expected: Option<bool>,
    expected_user_count: Option<u64>,
    last_user_matches: Option<bool>,
    trusted_matches: Option<u64>,
    turns_after: Option<u64>,
    stable: bool,
    coverage: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    composer_structure: Option<ComposerStructureObservation>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SubmissionDiagnosis {
    stage: String,
    project_id: String,
    event_id: String,
    target_generation: u64,
    target_digest: String,
    message_digest: String,
    observation: SubmissionObservation,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PreEditRefusal {
    schema_version: u8,
    event_id: String,
    project_id: String,
    target_generation: u64,
    target_digest: String,
    message_digest: String,
    native_input_attempted: bool,
    composer_structure: ComposerStructureObservation,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PreEditRefusalFrame {
    stage: String,
    reason: String,
    pre_edit_refusal: PreEditRefusal,
}

pub(crate) fn validate_pre_edit_refusal_frame(value: &Value, delivery: &Delivery) -> Result<()> {
    let frame: PreEditRefusalFrame =
        serde_json::from_value(value.clone()).map_err(|_| "PRE_EDIT_REFUSAL_FRAME_INVALID")?;
    let view = frame.pre_edit_refusal;
    if frame.stage != "ATTENTION"
        || frame.reason != "CONVERSATION_DRAFT_INSERT_UNVERIFIED_PRE_STRUCTURE"
        || view.schema_version != 1
        || view.event_id != delivery.event.event_id
        || view.project_id != delivery.event.project_id
        || view.target_generation != delivery.target.generation
        || view.target_digest != delivery.target.digest
        || view.message_digest != delivery.message_digest
        || view.native_input_attempted
        || !view.composer_structure.valid()
        || matches!(
            view.composer_structure.reason.as_str(),
            "PLAIN"
                | "UNAVAILABLE"
                | "EDITOR_UNAVAILABLE"
                | "EDITOR_AMBIGUOUS"
                | "DOCUMENT_LOADING"
        )
    {
        return Err("PRE_EDIT_REFUSAL_FRAME_INVALID".into());
    }
    Ok(())
}

fn diagnosis_frame(value: Value, delivery: &Delivery) -> Result<SubmissionObservation> {
    let parsed: SubmissionDiagnosis =
        serde_json::from_value(value).map_err(|_| "SCOPED_DIAGNOSE_FRAME_INVALID")?;
    let view = parsed.observation;
    if parsed.stage != "SUBMISSION_DIAGNOSED"
        || parsed.project_id != delivery.event.project_id
        || parsed.event_id != delivery.event.event_id
        || parsed.target_generation != delivery.target.generation
        || parsed.target_digest != delivery.target.digest
        || parsed.message_digest != delivery.message_digest
    {
        return Err("SCOPED_DIAGNOSE_FRAME_INVALID".into());
    }
    validate_submission_observation(&view)?;
    Ok(view)
}

/// Shared metadata boundary for the no-send adapter and profile observer.
pub(crate) fn canonical_submission_observation(value: Value) -> Option<Value> {
    let view: SubmissionObservation = serde_json::from_value(value).ok()?;
    validate_submission_observation(&view).ok()?;
    serde_json::to_value(view).ok()
}

fn validate_submission_observation(view: &SubmissionObservation) -> Result<()> {
    if !matches!(
        view.composer_class.as_str(),
        "EXACT" | "PREFIX" | "OTHER" | "EMPTY" | "UNAVAILABLE"
    ) || view.composer_bytes > 16 * 1024
        || view.coverage != "VISIBLE_BOUNDED_ONLY"
        || view.expected_user_count.is_some_and(|n| n > 512)
        || view.trusted_matches.is_some_and(|n| n > 512)
        || view.turns_after.is_some_and(|n| n > 1024)
        || [
            view.readers_agree.is_some(),
            view.legacy_matches_expected.is_some(),
        ]
        .iter()
        .any(|present| *present != view.legacy_available)
        || (view.composer_class == "UNAVAILABLE"
            && (view.composer_bytes != 0 || view.legacy_available))
        || [
            view.last_user_matches.is_some(),
            view.trusted_matches.is_some(),
            view.turns_after.is_some(),
        ]
        .iter()
        .any(|present| *present != view.expected_user_count.is_some())
        || (view.last_user_matches == Some(true) && view.expected_user_count == Some(0))
        || view
            .composer_structure
            .as_ref()
            .is_some_and(|value| !value.valid())
    {
        return Err("SCOPED_DIAGNOSE_FRAME_INVALID".into());
    }
    Ok(())
}

fn require_diagnosis_adapter(bytes: &[u8]) -> Result<()> {
    if !bytes
        .windows(b"def diagnose_submission(".len())
        .any(|p| p == b"def diagnose_submission(")
    {
        return Err("SCOPED_DIAGNOSE_PACKAGE_UNSUPPORTED".into());
    }
    Ok(())
}

/// Metadata-only inspection. The historical grant is checked twice; no commit
/// closure is ever passed anything but a no-op and no store writer is called.
pub fn diagnose_scoped_review_guarded<F>(
    store: &Store,
    project: &str,
    target: &Target,
    event: &str,
    keep_running: &dyn Fn() -> Result<()>,
    with_authority: F,
) -> Result<Value>
where
    F: FnMut(&Delivery, &mut dyn FnMut() -> Result<()>) -> Result<()>,
{
    diagnose_with_adapter(
        store,
        project,
        target,
        event,
        keep_running,
        with_authority,
        Duration::from_secs(90),
        |deadline, guard| {
            let installed = installed_bootstrap_directory(store)?;
            // Old adapters fall through unknown requests to their sender.
            // Reject them before starting a browser, not after sending a frame.
            require_diagnosis_adapter(
                &std::fs::read(installed.join("adapter.py"))
                    .map_err(|_| "BROWSER_ADAPTER_UNAVAILABLE")?,
            )?;
            Adapter::spawn_from_installed_guarded(
                store.root(),
                &installed,
                deadline.saturating_duration_since(Instant::now()),
                guard,
            )
        },
    )
}

/// Observe the same guarded submission, retaining the failed phase without
/// exposing composer/history text or turning a timeout into receipt authority.
pub fn diagnosed_scoped_review_guarded<F>(
    store: &Store,
    project: &str,
    target: &Target,
    event: &str,
    keep_running: &dyn Fn() -> Result<()>,
    with_authority: F,
) -> SubmissionDiagnosisReport
where
    F: FnMut(&Delivery, &mut dyn FnMut() -> Result<()>) -> Result<()>,
{
    diagnose_monitored_with_adapter(
        store,
        project,
        target,
        event,
        keep_running,
        with_authority,
        Duration::from_secs(90),
        |deadline, guard, phase| {
            let installed = installed_bootstrap_directory(store)?;
            require_diagnosis_adapter(
                &std::fs::read(installed.join("adapter.py"))
                    .map_err(|_| "BROWSER_ADAPTER_UNAVAILABLE")?,
            )?;
            Adapter::spawn_from_installed_monitored(
                store.root(),
                &installed,
                deadline.saturating_duration_since(Instant::now()),
                guard,
                phase,
                AdapterResponseBudget::Ordinary,
            )
        },
    )
    .report()
}

#[allow(clippy::too_many_arguments)]
fn diagnose_with_adapter<A, F>(
    store: &Store,
    project: &str,
    target: &Target,
    event: &str,
    keep_running: &dyn Fn() -> Result<()>,
    with_authority: F,
    maximum: Duration,
    connect: impl FnOnce(Instant, &dyn Fn() -> Result<()>) -> Result<A>,
) -> Result<Value>
where
    A: SubmissionAdapter,
    F: FnMut(&Delivery, &mut dyn FnMut() -> Result<()>) -> Result<()>,
{
    diagnose_monitored_with_adapter(
        store,
        project,
        target,
        event,
        keep_running,
        with_authority,
        maximum,
        |deadline, guard, _| connect(deadline, guard),
    )
    .result
}

#[allow(clippy::too_many_arguments)]
fn diagnose_monitored_with_adapter<A, F>(
    store: &Store,
    project: &str,
    target: &Target,
    event: &str,
    keep_running: &dyn Fn() -> Result<()>,
    mut with_authority: F,
    maximum: Duration,
    connect: impl FnOnce(Instant, &dyn Fn() -> Result<()>, &dyn Fn(AdapterStartPhase)) -> Result<A>,
) -> DiagnosisOutcome
where
    A: SubmissionAdapter,
    F: FnMut(&Delivery, &mut dyn FnMut() -> Result<()>) -> Result<()>,
{
    let started = Instant::now();
    let deadline = started + maximum;
    let phase = Cell::new(SnapshotReadPhase::OwnerCheck);
    let guard = || -> Result<()> {
        if Instant::now() >= deadline {
            return Err("SCOPED_DIAGNOSE_TIMEOUT".into());
        }
        if desired(store)? != "STOPPED" {
            return Err("SCOPED_RECONCILE_HOST_NOT_STOPPED".into());
        }
        keep_running()?;
        if Instant::now() >= deadline {
            return Err("SCOPED_DIAGNOSE_TIMEOUT".into());
        }
        Ok(())
    };
    let result = (|| {
        guard()?;
        phase.set(SnapshotReadPhase::ScopeCheck);
        target.validate()?;
        if !crate::protocol::valid_id(project) || !crate::protocol::valid_id(event) {
            return Err("SCOPED_RECONCILE_ARGUMENTS_INVALID".into());
        }
        phase.set(SnapshotReadPhase::OwnerCheck);
        let _owner = store.host_lock()?;
        phase.set(SnapshotReadPhase::ScopeCheck);
        // An owner may stop after recording grant dispatch but before Wake persists
        // SUBMITTING. Inspect its exact retained CLAIMED event through the same
        // read-only adapter; this does not clear dispatch or permit another send.
        // Receipt reconciliation deliberately continues to require SUBMITTING.
        let delivery = pending_review_delivery(
            store,
            project,
            target,
            event,
            &[Phase::Claimed, Phase::Submitting],
        )?;
        let unchanged = || -> Result<()> {
            if store.config()?.targets.get(project) != Some(target)
                || store.delivery(event)?.as_ref() != Some(&delivery)
            {
                return Err("SCOPED_RECONCILE_SCOPE_CHANGED".into());
            }
            Ok(())
        };
        unchanged()?;
        with_authority(&delivery, &mut || Ok(()))?;
        guard()?;
        phase.set(SnapshotReadPhase::PackageCheck);
        let mut adapter = connect(deadline, &guard, &|step| {
            phase.set(match step {
                AdapterStartPhase::BrowserLock => SnapshotReadPhase::BrowserLock,
                AdapterStartPhase::AdapterStart => SnapshotReadPhase::AdapterStart,
                AdapterStartPhase::AdapterReadyWait => SnapshotReadPhase::AdapterReadyWait,
            })
        })?;
        phase.set(SnapshotReadPhase::SnapshotReply);
        let observed = (|| {
            guard()?;
            adapter.send(
                json!({"diagnoseSubmission":true,"event":delivery.event,"target":delivery.target}),
            )?;
            loop {
                guard()?;
                let frame = adapter.receive(
                    deadline
                        .saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(250)),
                );
                guard()?;
                match frame {
                    Ok(Ok(value)) => match value.get("stage").and_then(Value::as_str) {
                        Some("SUBMISSION_DIAGNOSED") => {
                            phase.set(SnapshotReadPhase::FrameValidation);
                            return diagnosis_frame(value, &delivery);
                        }
                        Some(
                            "CDP_REUSE_BEGIN" | "CDP_REUSE_DONE" | "CDP_ACTIVATE_BEGIN"
                            | "CDP_ACTIVATE_DONE",
                        ) => {
                            phase.set(SnapshotReadPhase::TargetOpen);
                        }
                        Some("ATTENTION") => return Err("SCOPED_DIAGNOSE_UNAVAILABLE".into()),
                        _ => return Err("SCOPED_DIAGNOSE_FRAME_INVALID".into()),
                    },
                    Ok(Err(_)) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                        return Err("SCOPED_RECONCILE_ADAPTER_FAILED".into());
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
            }
        })();
        let observed_phase = phase.get();
        phase.set(SnapshotReadPhase::Cleanup);
        adapter.finish(
            deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_secs(5)),
        );
        drop(adapter);
        if observed.is_err() {
            phase.set(observed_phase);
        }
        let observation = observed?;
        guard()?;
        phase.set(SnapshotReadPhase::ScopeCheck);
        unchanged()?;
        with_authority(&delivery, &mut || Ok(()))?;
        guard()?;
        phase.set(SnapshotReadPhase::Complete);
        Ok(
            json!({"observation":observation,"deliveryPhase":delivery.phase,
        "retryAuthorized":false,"browserReadOnly":true,"stateChanged":false,
        "receiptCreated":false,"sendAttempted":false,"diagnostic":{"phase":"COMPLETE",
        "elapsedMillis":started.elapsed().as_millis(),"budgetMillis":maximum.as_millis()}}),
        )
    })();
    DiagnosisOutcome {
        result,
        diagnostic: SnapshotDiagnostic {
            phase: phase.get(),
            elapsed_millis: started.elapsed().as_millis() as u64,
            budget_millis: maximum.as_millis() as u64,
        },
    }
}

// Negative browser evidence never permits a receipt commit or another send.
// Reuse the snapshot boundary's closed categories; never return adapter text.
fn reconciliation_refusal_code(value: &Value) -> String {
    const UNPROVEN: &str = "SCOPED_RECONCILE_RECEIPT_UNPROVEN";
    let Some(object) = value.as_object() else {
        return UNPROVEN.into();
    };
    if object.len() != 2 || object.get("stage").and_then(Value::as_str) != Some("ATTENTION") {
        return UNPROVEN.into();
    }
    let Some(reason) = object.get("reason").and_then(Value::as_str) else {
        return UNPROVEN.into();
    };
    match reason {
        "SUBMIT_RECEIPT_QUERY_FAILED"
        | "SUBMIT_RECEIPT_SEQUENCE_DRIFT"
        | "SUBMIT_RECEIPT_UNPROVEN"
        | "SUBMIT_RECEIPT_ROUND_TRIP_FAILED" => reason.into(),
        "RESPONSE_TARGET_DRIFT" | "TARGET_DRIFT" => "SCOPED_RECONCILE_TARGET_DRIFT".into(),
        _ => {
            let code = snapshot_diagnostic_code(reason);
            if code == "SOURCE_SNAPSHOT_FAILED" {
                UNPROVEN.into()
            } else {
                code
            }
        }
    }
}

fn read_receipt<A: SubmissionAdapter>(
    adapter: &mut A,
    delivery: &Delivery,
    deadline: Instant,
    guard: &dyn Fn() -> Result<()>,
) -> Result<Receipt> {
    guard()?;
    // This request has no submit acknowledgment and selects the adapter's
    // existing exact persisted-receipt reader, never its typing path.
    adapter.send(json!({"reconcile":true,"event":delivery.event,
        "target":delivery.target,"cooperative":true}))?;
    let mut preliminary: Option<Receipt> = None;
    loop {
        guard()?;
        let frame = adapter.receive(
            deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(250)),
        );
        guard()?;
        match frame {
            Ok(Ok(value)) => match value.get("stage").and_then(Value::as_str) {
                Some(
                    "CDP_REUSE_BEGIN" | "CDP_REUSE_DONE" | "CDP_ACTIVATE_BEGIN"
                    | "CDP_ACTIVATE_DONE" | "TARGET_OPEN" | "PAGE_READY",
                ) => {}
                Some("USER_MESSAGE_APPENDED" | "SENT_PENDING_RESPONSE") => {
                    let receipt: Receipt = serde_json::from_value(
                        value
                            .get("receipt")
                            .ok_or("SCOPED_RECONCILE_RECEIPT_INVALID")?
                            .clone(),
                    )
                    .map_err(|_| "SCOPED_RECONCILE_RECEIPT_INVALID")?;
                    if receipt.schema_version != 1
                        || receipt.event_id != delivery.event.event_id
                        || receipt.target_generation != delivery.target.generation
                        || receipt.target_digest != delivery.target.digest
                        || receipt.message_digest != delivery.message_digest
                        || receipt.evidence != "EXACT_USER_MESSAGE_APPENDED"
                        || receipt.sent_utc == 0
                        || preliminary.as_ref().is_some_and(|prior| prior != &receipt)
                    {
                        return Err("SCOPED_RECONCILE_RECEIPT_INVALID".into());
                    }
                    if value["stage"] == "SENT_PENDING_RESPONSE" {
                        return Ok(receipt);
                    }
                    preliminary = Some(receipt);
                }
                Some("ATTENTION") => return Err(reconciliation_refusal_code(&value)),
                // In particular, never answer BEFORE_SUBMIT or retry frames.
                _ => return Err("SCOPED_RECONCILE_FRAME_INVALID".into()),
            },
            Ok(Err(_)) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err("SCOPED_RECONCILE_ADAPTER_FAILED".into());
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::{Cell, RefCell},
        collections::VecDeque,
        rc::Rc,
    };

    struct Reader {
        frames: VecDeque<Value>,
        requests: Rc<RefCell<Vec<Value>>>,
        finished: Rc<Cell<bool>>,
        cleanup_delay: Duration,
    }
    impl SubmissionAdapter for Reader {
        fn send(&mut self, value: Value) -> Result<()> {
            self.requests.borrow_mut().push(value);
            Ok(())
        }
        fn receive(
            &mut self,
            _: Duration,
        ) -> std::result::Result<Result<Value>, mpsc::RecvTimeoutError> {
            self.frames
                .pop_front()
                .map(Ok)
                .ok_or(mpsc::RecvTimeoutError::Disconnected)
        }
        fn finish(&mut self, _: Duration) {
            thread::sleep(self.cleanup_delay);
            self.finished.set(true);
        }
    }
    fn fixture() -> (Store, Delivery, Receipt) {
        fixture_at_phase(Phase::Submitting)
    }
    fn fixture_at_phase(phase: Phase) -> (Store, Delivery, Receipt) {
        assert!(matches!(phase, Phase::Claimed | Phase::Submitting));
        let (store, lease) = super::super::scheduler::tests::fixture("scoped-reconcile");
        drop(lease);
        atomic(
            &store.root().join("control.json"),
            &json!({"schemaVersion":1,"desired":"STOPPED"}),
        )
        .unwrap();
        let target = store.config().unwrap().targets["alpha"].clone();
        let event = store
            .produce_expected_with_audit(
                "review-reconcile",
                "alpha",
                "source_review",
                "review source",
                &target,
                &["catdesk-review-v1:grant".into()],
            )
            .unwrap();
        let lease = store.host_lock().unwrap();
        let claimed = store.claim(&event, &lease).unwrap();
        let delivery = if phase == Phase::Claimed {
            claimed
        } else {
            store
                .transition(
                    &event.event_id,
                    lease.owner(),
                    Phase::Submitting,
                    None,
                    None,
                )
                .unwrap()
        };
        let receipt = Receipt {
            schema_version: 1,
            event_id: event.event_id,
            target_generation: target.generation,
            target_digest: target.digest,
            message_digest: crate::protocol::digest("review source"),
            sent_utc: now(),
            evidence: "EXACT_USER_MESSAGE_APPENDED".into(),
        };
        (store, delivery, receipt)
    }
    fn reader(frames: Vec<Value>) -> Reader {
        Reader {
            frames: frames.into(),
            requests: Rc::new(RefCell::new(vec![])),
            finished: Rc::new(Cell::new(false)),
            cleanup_delay: Duration::ZERO,
        }
    }
    fn receipt_frames(receipt: &Receipt) -> Vec<Value> {
        vec![
            json!({"stage":"USER_MESSAGE_APPENDED","receipt":receipt}),
            json!({"stage":"SENT_PENDING_RESPONSE","receipt":receipt}),
        ]
    }
    fn preserved(store: &Store, delivery: &Delivery, control: &[u8]) {
        assert_eq!(
            store.delivery(&delivery.event.event_id).unwrap().as_ref(),
            Some(delivery)
        );
        assert!(store.timer(&delivery.event.event_id).unwrap().is_none());
        assert_eq!(
            std::fs::read(store.root().join("control.json")).unwrap(),
            control
        );
    }
    #[test]
    fn exact_persisted_receipt_reconciles_once_without_submit_or_host_changes() {
        let (store, d, r) = fixture();
        let fake = reader(receipt_frames(&r));
        let requests = fake.requests.clone();
        let finished = fake.finished.clone();
        let control = std::fs::read(store.root().join("control.json")).unwrap();
        let checks = Cell::new(0);
        let result = reconcile_with_adapter(
            &store,
            "alpha",
            &d.target,
            &d.event.event_id,
            &|| Ok(()),
            |_, commit| {
                checks.set(checks.get() + 1);
                commit()
            },
            Duration::from_secs(1),
            |_, _| Ok(fake),
        )
        .unwrap();
        assert_eq!(checks.get(), 2);
        assert!(finished.get());
        assert_eq!(requests.borrow().len(), 1);
        assert_eq!(
            requests.borrow()[0],
            json!({"reconcile":true,"event":d.event,"target":d.target,"cooperative":true})
        );
        assert_eq!(result["sendAttempted"], false);
        assert_eq!(
            store.delivery(&d.event.event_id).unwrap().unwrap().phase,
            Phase::Sent
        );
        assert_eq!(
            store
                .timer(&d.event.event_id)
                .unwrap()
                .unwrap()
                .response_state,
            ResponseState::Observing
        );
        assert_eq!(
            std::fs::read(store.root().join("control.json")).unwrap(),
            control
        );
        assert_eq!(
            reconcile_with_adapter::<Reader, _>(
                &store,
                "alpha",
                &d.target,
                &d.event.event_id,
                &|| Ok(()),
                |_, _| Ok(()),
                Duration::from_secs(1),
                |_, _| panic!("already sent must not open browser")
            )
            .unwrap_err(),
            "SCOPED_RECONCILE_DELIVERY_INVALID"
        );
    }
    #[test]
    fn unknown_before_submit_and_wrong_receipt_preserve_original_delivery_and_timer() {
        for kind in ["attention", "submit", "wrong"] {
            let (store, d, mut r) = fixture();
            let control = std::fs::read(store.root().join("control.json")).unwrap();
            let frames = match kind {
                "attention" => vec![json!({"stage":"ATTENTION","reason":"PRIVATE_UNKNOWN"})],
                "submit" => vec![json!({"stage":"BEFORE_SUBMIT"})],
                _ => {
                    r.message_digest = "f".repeat(64);
                    receipt_frames(&r)
                }
            };
            let fake = reader(frames);
            let requests = fake.requests.clone();
            let finished = fake.finished.clone();
            let result = reconcile_with_adapter(
                &store,
                "alpha",
                &d.target,
                &d.event.event_id,
                &|| Ok(()),
                |_, commit| commit(),
                Duration::from_secs(1),
                |_, _| Ok(fake),
            );
            assert!(result.is_err());
            preserved(&store, &d, &control);
            assert!(finished.get());
            assert_eq!(requests.borrow().len(), 1);
            assert!(requests.borrow().iter().all(|v| v.get("submit").is_none()));
        }
    }
    #[test]
    fn reconciliation_attention_keeps_safe_reason_and_original_unknown_state() {
        for (frame, expected) in [
            (
                json!({"stage":"ATTENTION","reason":"LOGIN_OR_PROFILE_REQUIRED"}),
                "LOGIN_OR_PROFILE_REQUIRED",
            ),
            (
                json!({"stage":"ATTENTION","reason":"BROWSER_SESSION_START_TIMEOUT"}),
                "BROWSER_SESSION_START_TIMEOUT",
            ),
            (
                json!({"stage":"ATTENTION","reason":"RESPONSE_NETWORK_ERROR"}),
                "RESPONSE_NETWORK_ERROR",
            ),
            (
                json!({"stage":"ATTENTION","reason":"RESPONSE_TARGET_DRIFT"}),
                "SCOPED_RECONCILE_TARGET_DRIFT",
            ),
            (
                json!({"stage":"ATTENTION","reason":"SUBMIT_RECEIPT_SEQUENCE_DRIFT"}),
                "SUBMIT_RECEIPT_SEQUENCE_DRIFT",
            ),
            (
                json!({"stage":"ATTENTION","reason":"SUBMIT_RECEIPT_QUERY_FAILED"}),
                "SUBMIT_RECEIPT_QUERY_FAILED",
            ),
            (
                json!({"stage":"ATTENTION","reason":"SUBMIT_RECEIPT_UNPROVEN"}),
                "SUBMIT_RECEIPT_UNPROVEN",
            ),
            (
                json!({"stage":"ATTENTION","reason":"SUBMIT_RECEIPT_ROUND_TRIP_FAILED"}),
                "SUBMIT_RECEIPT_ROUND_TRIP_FAILED",
            ),
            (
                json!({"stage":"ATTENTION","reason":"LOGIN_OR_PROFILE_REQUIRED: private-fixture-value"}),
                "LOGIN_OR_PROFILE_REQUIRED",
            ),
            (
                json!({"stage":"ATTENTION","reason":"private-fixture-value /private/path"}),
                "SCOPED_RECONCILE_RECEIPT_UNPROVEN",
            ),
            (
                json!({"stage":"ATTENTION","reason":false}),
                "SCOPED_RECONCILE_RECEIPT_UNPROVEN",
            ),
            (
                json!({"stage":"ATTENTION","reason":"LOGIN_OR_PROFILE_REQUIRED","receipt":{"evidence":"EXACT_USER_MESSAGE_APPENDED"}}),
                "SCOPED_RECONCILE_RECEIPT_UNPROVEN",
            ),
        ] {
            let (store, delivery, _) = fixture();
            let control = std::fs::read(store.root().join("control.json")).unwrap();
            let fake = reader(vec![frame]);
            let requests = fake.requests.clone();
            let finished = fake.finished.clone();
            let authority_checks = Cell::new(0);
            let error = reconcile_with_adapter(
                &store,
                "alpha",
                &delivery.target,
                &delivery.event.event_id,
                &|| Ok(()),
                |_, commit| {
                    authority_checks.set(authority_checks.get() + 1);
                    commit()
                },
                Duration::from_secs(1),
                |_, _| Ok(fake),
            )
            .unwrap_err();
            assert_eq!(error, expected);
            assert!(!error.contains("private-fixture-value"));
            assert!(!error.contains("/private/path"));
            preserved(&store, &delivery, &control);
            assert!(finished.get());
            assert_eq!(
                authority_checks.get(),
                1,
                "negative evidence must not reach receipt commit"
            );
            assert_eq!(requests.borrow().len(), 1);
            assert_eq!(requests.borrow()[0]["reconcile"], true);
            assert!(requests.borrow()[0].get("submit").is_none());
        }
    }

    #[test]
    fn wrong_target_and_denied_dispatch_never_open_the_browser() {
        let (store, d, _) = fixture();
        let control = std::fs::read(store.root().join("control.json")).unwrap();
        let wrong = Target::new(2, "https://chatgpt.com/c/wrong".into()).unwrap();
        assert!(
            reconcile_with_adapter::<Reader, _>(
                &store,
                "alpha",
                &wrong,
                &d.event.event_id,
                &|| Ok(()),
                |_, _| Ok(()),
                Duration::from_secs(1),
                |_, _| panic!("wrong target")
            )
            .is_err()
        );
        assert_eq!(
            reconcile_with_adapter::<Reader, _>(
                &store,
                "alpha",
                &d.target,
                &d.event.event_id,
                &|| Ok(()),
                |_, _| Err("DISPATCH_MISSING".into()),
                Duration::from_secs(1),
                |_, _| panic!("missing dispatch")
            )
            .unwrap_err(),
            "DISPATCH_MISSING"
        );
        preserved(&store, &d, &control);
    }
    #[test]
    fn cancellation_and_cleanup_deadline_cannot_commit_a_positive_receipt() {
        for timed in [false, true] {
            let (store, d, r) = fixture();
            let control = std::fs::read(store.root().join("control.json")).unwrap();
            let mut fake = reader(receipt_frames(&r));
            let cancelled = Cell::new(false);
            if timed {
                fake.cleanup_delay = Duration::from_millis(20)
            };
            let finished = fake.finished.clone();
            let result = reconcile_with_adapter(
                &store,
                "alpha",
                &d.target,
                &d.event.event_id,
                &|| {
                    if cancelled.get() {
                        Err("CANCELLED".into())
                    } else {
                        Ok(())
                    }
                },
                |_, commit| commit(),
                if timed {
                    Duration::from_millis(10)
                } else {
                    Duration::from_secs(1)
                },
                |_, _| {
                    if !timed {
                        cancelled.set(true)
                    };
                    Ok(fake)
                },
            );
            assert!(result.is_err());
            assert!(finished.get());
            preserved(&store, &d, &control);
        }
    }

    fn diagnosis(delivery: &Delivery) -> Value {
        json!({"stage":"SUBMISSION_DIAGNOSED","projectId":delivery.event.project_id,
            "eventId":delivery.event.event_id,"targetGeneration":delivery.target.generation,
            "targetDigest":delivery.target.digest,"messageDigest":delivery.message_digest,
            "observation":{"composerClass":"OTHER","composerBytes":23,"legacyAvailable":true,
                "readersAgree":false,"legacyMatchesExpected":false,"expectedUserCount":0,
                "lastUserMatches":false,"trustedMatches":0,"turnsAfter":0,
                "stable":true,"coverage":"VISIBLE_BOUNDED_ONLY"}})
    }

    #[test]
    fn diagnosis_structure_metadata_is_optional_closed_and_bounded() {
        let (_, delivery, _) = fixture();
        let legacy = diagnosis_frame(diagnosis(&delivery), &delivery).unwrap();
        assert!(
            serde_json::to_value(legacy)
                .unwrap()
                .get("composerStructure")
                .is_none()
        );
        for reason in [
            "PLAIN",
            "UNSUPPORTED_NODE",
            "UNSUPPORTED_TAG",
            "NONEMPTY_EMPTY_MARKER",
            "ATTRIBUTE_STYLE",
            "ATTRIBUTE_CONTENTEDITABLE",
            "ATTRIBUTE_DATA_OTHER",
            "ATTRIBUTE_OTHER",
            "INVALID_DIRECTION",
            "HIDDEN_NODE",
            "NODE_LIMIT",
            "EDITOR_UNAVAILABLE",
            "EDITOR_AMBIGUOUS",
            "DOCUMENT_LOADING",
            "UNAVAILABLE",
        ] {
            let count = match reason {
                "NODE_LIMIT" => 256,
                "EDITOR_UNAVAILABLE" | "EDITOR_AMBIGUOUS" | "DOCUMENT_LOADING" | "UNAVAILABLE" => 0,
                _ => 2,
            };
            let mut frame = diagnosis(&delivery);
            frame["observation"]["composerStructure"] =
                json!({"schemaVersion":1,"reason":reason,"nodesExamined":count});
            let parsed = diagnosis_frame(frame, &delivery).unwrap();
            let value = serde_json::to_value(parsed).unwrap();
            assert_eq!(value["composerStructure"]["reason"], reason);
            assert_eq!(value["composerStructure"].as_object().unwrap().len(), 3);
        }
        // An oversized placeholder can hit the budget from its child count
        // before traversal, so retain the actual smaller examined count.
        let mut frame = diagnosis(&delivery);
        frame["observation"]["composerStructure"] =
            json!({"schemaVersion":1,"reason":"NODE_LIMIT","nodesExamined":2});
        assert!(diagnosis_frame(frame, &delivery).is_ok());
    }

    #[test]
    fn diagnosis_structure_rejects_private_unknown_or_inconsistent_frames() {
        let (_, delivery, _) = fixture();
        let valid = json!({"schemaVersion":1,"reason":"ATTRIBUTE_STYLE","nodesExamined":2});
        let mut cases = vec![
            json!({"schemaVersion":1,"reason":"private detail","nodesExamined":2}),
            json!({"schemaVersion":true,"reason":"PLAIN","nodesExamined":2}),
            json!({"schemaVersion":1,"reason":"PLAIN","nodesExamined":257}),
            json!({"schemaVersion":1,"reason":"PLAIN","nodesExamined":true}),
            json!({"schemaVersion":1,"reason":"PLAIN","nodesExamined":0}),
            json!({"schemaVersion":1,"reason":"NODE_LIMIT","nodesExamined":0}),
            json!({"schemaVersion":1,"reason":"UNAVAILABLE","nodesExamined":2}),
        ];
        let mut private = valid;
        private["attributeValue"] = json!("private value");
        cases.push(private);
        for structure in cases {
            let mut frame = diagnosis(&delivery);
            frame["observation"]["composerStructure"] = structure;
            assert!(
                matches!(diagnosis_frame(frame, &delivery), Err(reason) if reason == "SCOPED_DIAGNOSE_FRAME_INVALID")
            );
        }
    }

    #[test]
    fn diagnosis_returns_only_metadata_and_keeps_original_unknown_state() {
        let (store, d, _) = fixture();
        let control = std::fs::read(store.root().join("control.json")).unwrap();
        let queued = store.events().unwrap();
        let fake = reader(vec![diagnosis(&d)]);
        let requests = fake.requests.clone();
        let checks = Cell::new(0);
        let result = diagnose_with_adapter(
            &store,
            "alpha",
            &d.target,
            &d.event.event_id,
            &|| Ok(()),
            |_, commit| {
                checks.set(checks.get() + 1);
                commit()
            },
            Duration::from_secs(1),
            |_, _| Ok(fake),
        )
        .unwrap();
        assert_eq!(checks.get(), 2);
        assert_eq!(result["stateChanged"], false);
        assert_eq!(result["receiptCreated"], false);
        assert_eq!(result["observation"]["composerClass"], "OTHER");
        assert_eq!(requests.borrow().len(), 1);
        assert_eq!(
            requests.borrow()[0],
            json!({"diagnoseSubmission":true,"event":d.event,"target":d.target})
        );
        preserved(&store, &d, &control);
        assert_eq!(store.events().unwrap(), queued);
    }

    #[test]
    fn claimed_diagnosis_is_read_only_and_does_not_authorize_receipt_or_resend() {
        let (store, d, _) = fixture_at_phase(Phase::Claimed);
        let control = std::fs::read(store.root().join("control.json")).unwrap();
        let queued = store.events().unwrap();
        let fake = reader(vec![diagnosis(&d)]);
        let requests = fake.requests.clone();
        let finished = fake.finished.clone();
        let checks = Cell::new(0);
        let result = diagnose_with_adapter(
            &store,
            "alpha",
            &d.target,
            &d.event.event_id,
            &|| Ok(()),
            |delivery, commit| {
                assert_eq!(delivery, &d);
                checks.set(checks.get() + 1);
                commit()
            },
            Duration::from_secs(1),
            |_, _| Ok(fake),
        )
        .unwrap();
        assert_eq!(checks.get(), 2);
        assert!(finished.get());
        assert_eq!(result["deliveryPhase"], "CLAIMED");
        assert_eq!(result["retryAuthorized"], false);
        assert_eq!(result["sendAttempted"], false);
        assert_eq!(result["receiptCreated"], false);
        assert_eq!(result["stateChanged"], false);
        assert_eq!(requests.borrow().len(), 1);
        assert_eq!(
            requests.borrow()[0],
            json!({"diagnoseSubmission":true,"event":d.event,"target":d.target})
        );
        preserved(&store, &d, &control);
        assert_eq!(store.events().unwrap(), queued);
        assert_eq!(
            reconcile_with_adapter::<Reader, _>(
                &store,
                "alpha",
                &d.target,
                &d.event.event_id,
                &|| Ok(()),
                |_, _| Ok(()),
                Duration::from_secs(1),
                |_, _| panic!("CLAIMED cannot enter receipt reconciliation")
            )
            .unwrap_err(),
            "SCOPED_RECONCILE_DELIVERY_INVALID"
        );
        preserved(&store, &d, &control);
    }

    #[test]
    fn claimed_diagnosis_requires_dispatch_authority_before_and_after_browser() {
        for fail_at in [1, 2] {
            let (store, d, _) = fixture_at_phase(Phase::Claimed);
            let control = std::fs::read(store.root().join("control.json")).unwrap();
            let fake = reader(vec![diagnosis(&d)]);
            let requests = fake.requests.clone();
            let finished = fake.finished.clone();
            let checks = Cell::new(0);
            let opened = Cell::new(false);
            assert_eq!(
                diagnose_with_adapter(
                    &store,
                    "alpha",
                    &d.target,
                    &d.event.event_id,
                    &|| Ok(()),
                    |_, commit| {
                        checks.set(checks.get() + 1);
                        if checks.get() == fail_at {
                            Err("DISPATCH_AUTHORITY_UNAVAILABLE".into())
                        } else {
                            commit()
                        }
                    },
                    Duration::from_secs(1),
                    |_, _| {
                        opened.set(true);
                        Ok(fake)
                    },
                )
                .unwrap_err(),
                "DISPATCH_AUTHORITY_UNAVAILABLE"
            );
            assert_eq!(opened.get(), fail_at == 2);
            assert_eq!(finished.get(), fail_at == 2);
            assert_eq!(requests.borrow().len(), usize::from(fail_at == 2));
            assert!(requests.borrow().iter().all(|v| v.get("submit").is_none()));
            preserved(&store, &d, &control);
        }
    }

    #[test]
    fn diagnosis_rejects_old_adapter_foreign_frames_and_unbounded_or_private_fields() {
        assert_eq!(
            require_diagnosis_adapter(b"def reconcile_submission(): pass").unwrap_err(),
            "SCOPED_DIAGNOSE_PACKAGE_UNSUPPORTED"
        );
        require_diagnosis_adapter(b"def diagnose_submission(bridge, sb, request): pass").unwrap();
        for phase in [Phase::Claimed, Phase::Submitting] {
            let (store, d, _) = fixture_at_phase(phase);
            let control = std::fs::read(store.root().join("control.json")).unwrap();
            for kind in ["scope", "private", "count", "submit"] {
                let mut frame = diagnosis(&d);
                match kind {
                    "scope" => frame["projectId"] = json!("beta"),
                    "private" => frame["observation"]["rawText"] = json!("private draft"),
                    "count" => frame["observation"]["composerBytes"] = json!(16385),
                    _ => frame = json!({"stage":"BEFORE_SUBMIT"}),
                }
                let fake = reader(vec![frame]);
                let requests = fake.requests.clone();
                let result = diagnose_with_adapter(
                    &store,
                    "alpha",
                    &d.target,
                    &d.event.event_id,
                    &|| Ok(()),
                    |_, commit| commit(),
                    Duration::from_secs(1),
                    |_, _| Ok(fake),
                );
                assert_eq!(result.unwrap_err(), "SCOPED_DIAGNOSE_FRAME_INVALID");
                assert!(requests.borrow().iter().all(|v| v.get("submit").is_none()));
                preserved(&store, &d, &control);
            }
        }
    }

    #[test]
    fn diagnosis_scope_cancellation_and_cleanup_timeout_never_write_state() {
        for phase in [Phase::Claimed, Phase::Submitting] {
            let (store, d, _) = fixture_at_phase(phase);
            let control = std::fs::read(store.root().join("control.json")).unwrap();
            let wrong = Target::new(2, "https://chatgpt.com/c/wrong".into()).unwrap();
            assert!(
                diagnose_with_adapter::<Reader, _>(
                    &store,
                    "alpha",
                    &wrong,
                    &d.event.event_id,
                    &|| Ok(()),
                    |_, _| Ok(()),
                    Duration::from_secs(1),
                    |_, _| panic!("wrong scope opened browser")
                )
                .is_err()
            );
            assert!(
                diagnose_with_adapter::<Reader, _>(
                    &store,
                    "alpha",
                    &d.target,
                    &d.event.event_id,
                    &|| Err("CANCELLED".into()),
                    |_, _| Ok(()),
                    Duration::from_secs(1),
                    |_, _| panic!("cancelled browser")
                )
                .is_err()
            );
            let mut fake = reader(vec![diagnosis(&d)]);
            fake.cleanup_delay = Duration::from_millis(20);
            assert_eq!(
                diagnose_with_adapter(
                    &store,
                    "alpha",
                    &d.target,
                    &d.event.event_id,
                    &|| Ok(()),
                    |_, commit| commit(),
                    Duration::from_millis(10),
                    |_, _| Ok(fake)
                )
                .unwrap_err(),
                "SCOPED_DIAGNOSE_TIMEOUT"
            );
            preserved(&store, &d, &control);
        }
    }
    #[test]
    fn diagnosed_submission_retains_startup_timeout_phase_without_authorizing_send() {
        for phase in [Phase::Claimed, Phase::Submitting] {
            let (store, d, _) = fixture_at_phase(phase);
            let control = std::fs::read(store.root().join("control.json")).unwrap();
            let outcome = diagnose_monitored_with_adapter::<Reader, _>(
                &store,
                "alpha",
                &d.target,
                &d.event.event_id,
                &|| Ok(()),
                |_, commit| commit(),
                Duration::from_millis(10),
                |_, guard, progress| {
                    progress(AdapterStartPhase::AdapterReadyWait);
                    thread::sleep(Duration::from_millis(20));
                    guard()?;
                    panic!("elapsed startup unexpectedly authorized a browser");
                },
            );
            let report = outcome.report();
            assert_eq!(report.failure.as_deref(), Some("SCOPED_DIAGNOSE_TIMEOUT"));
            assert_eq!(report.diagnostic.phase, SnapshotReadPhase::AdapterReadyWait);
            assert_eq!(report.diagnostic.budget_millis, 10);
            assert!(report.diagnosis.is_none());
            let serialized = serde_json::to_string(&report).unwrap();
            assert!(!serialized.contains(&d.event.message));
            assert!(!serialized.contains("chatgpt.com"));
            preserved(&store, &d, &control);
        }
    }

    #[test]
    fn diagnosed_submission_sanitizes_adapter_errors_without_losing_phase() {
        let (store, d, _) = fixture();
        let control = std::fs::read(store.root().join("control.json")).unwrap();
        let report = diagnose_monitored_with_adapter::<Reader, _>(
            &store,
            "alpha",
            &d.target,
            &d.event.event_id,
            &|| Ok(()),
            |_, commit| commit(),
            Duration::from_secs(1),
            |_, _, progress| {
                progress(AdapterStartPhase::AdapterStart);
                Err("private draft https://private.invalid/opaque Bearer confidential".into())
            },
        )
        .report();
        assert_eq!(report.failure.as_deref(), Some("SCOPED_DIAGNOSE_FAILED"));
        assert_eq!(report.diagnostic.phase, SnapshotReadPhase::AdapterStart);
        assert!(report.diagnosis.is_none());
        let serialized = serde_json::to_string(&report).unwrap();
        for text in [
            "private",
            "private.invalid",
            "Bearer",
            "confidential",
            &d.event.message,
        ] {
            assert!(!serialized.contains(text));
        }
        preserved(&store, &d, &control);
    }

    #[test]
    fn diagnosed_submission_separates_cleanup_timeout_from_valid_observation() {
        let (store, d, _) = fixture();
        let control = std::fs::read(store.root().join("control.json")).unwrap();
        let mut fake = reader(vec![diagnosis(&d)]);
        fake.cleanup_delay = Duration::from_millis(20);
        let requests = fake.requests.clone();
        let finished = fake.finished.clone();
        let report = diagnose_monitored_with_adapter(
            &store,
            "alpha",
            &d.target,
            &d.event.event_id,
            &|| Ok(()),
            |_, commit| commit(),
            Duration::from_millis(10),
            |_, _, _| Ok(fake),
        )
        .report();
        assert_eq!(report.failure.as_deref(), Some("SCOPED_DIAGNOSE_TIMEOUT"));
        assert_eq!(report.diagnostic.phase, SnapshotReadPhase::Cleanup);
        assert!(report.diagnosis.is_none());
        assert!(finished.get());
        assert_eq!(requests.borrow().len(), 1);
        assert!(
            requests.borrow()[0]["diagnoseSubmission"]
                .as_bool()
                .unwrap()
        );
        assert!(requests.borrow()[0].get("submit").is_none());
        preserved(&store, &d, &control);
    }
}
