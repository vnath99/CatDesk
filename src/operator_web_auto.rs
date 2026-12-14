//! Small periodic driver for the existing exact-target Web operator steps.
//! One project can wait on its browser without holding up another project.

use super::{paired_key, review::AutomaticObservation, rollover};
use crate::{
    delegated::autonomy_projects::AutonomousProjectRegistryStoreV1,
    state::SharedState,
    web_conversation_context::{ConversationKey, PressureStatus, WebContextStore},
    web_work_state::WorkLedger,
};
use catdesk_wake::{
    protocol::{Target, valid_id},
    runtime,
    store::{Phase, ResponseState, Store, now, read},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

const AUTO_INTERVAL: Duration = Duration::from_secs(120);
const MAX_ACTIVE_PROJECTS: usize = 8;

struct CancelOnExit(Arc<AtomicBool>);
impl Drop for CancelOnExit {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

fn require_scheduler_running(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("WEB_AUTO_OWNER_STOPPED".into())
    } else {
        Ok(())
    }
}

fn after_observation_with(
    meter: &WebContextStore,
    key: &ConversationKey,
    observed: Value,
    request: impl FnOnce(&PressureStatus) -> Result<(&'static str, Value), String>,
) -> Result<(&'static str, Value), String> {
    let (pressure, due) = meter.rollover_readiness(key)?;
    if !due {
        return Ok(("OBSERVED", observed));
    }
    request(&pressure)
}

fn after_observation(
    workspace: &Path,
    key: &ConversationKey,
    observed: Value,
    request: impl FnOnce(&PressureStatus) -> Result<(&'static str, Value), String>,
) -> Result<(&'static str, Value), String> {
    let meter = WebContextStore::open_read_only(workspace.join(".catdesk/web-context"))?;
    after_observation_with(&meter, key, observed, request)
}

fn completed_task_anchor(
    wake: &Store,
    project: &str,
    source: &Target,
) -> Result<Option<String>, String> {
    let mut latest = None;
    let timers = wake.timers_for_project(project)?;
    if timers.len() > 10_000 {
        return Err("WEB_AUTO_TIMER_LIMIT".into());
    }
    for timer in timers {
        if timer.project_id != project
            || timer.target_generation != source.generation
            || timer.target_digest != source.digest
            || timer.response_state != ResponseState::Complete
            || timer.completed_utc.is_none()
            || timer.event_id.starts_with("web-handoff-")
            || timer.event_id.starts_with("web-continue-")
        {
            continue;
        }
        let Some(delivery) = wake.delivery(&timer.event_id)? else {
            continue;
        };
        if delivery.phase != Phase::Sent
            || delivery.target != *source
            || delivery.receipt.is_none()
            || delivery.event.event_id != timer.event_id
            || delivery.event.project_id != project
            || delivery.event.target_generation != source.generation
        {
            continue;
        }
        let candidate = (delivery.event.created_utc, delivery.event.event_id.clone());
        if latest.as_ref().is_none_or(|current| candidate > *current) {
            latest = Some(candidate);
        }
    }
    Ok(latest.map(|(_, event_id)| event_id))
}

pub(super) fn source_task_anchor(
    workspace: &Path,
    wake: &Store,
    project: &str,
    source: &Target,
    key: &ConversationKey,
    pressure: &PressureStatus,
) -> Result<Option<String>, String> {
    let work = WorkLedger::status(workspace, project);
    match work["status"].as_str() {
        Some("UNOBSERVED" | "DURABLE_SNAPSHOT") => {}
        _ => return Err("WEB_AUTO_WORK_INTENT_UNAVAILABLE".into()),
    }
    if !work["active"].is_null() {
        let event_id = work["active"]["eventId"]
            .as_str()
            .filter(|id| valid_id(id))
            .ok_or("WEB_AUTO_WORK_INTENT_INVALID")?;
        let generation = work["active"]["targetGeneration"]
            .as_u64()
            .ok_or("WEB_AUTO_WORK_INTENT_INVALID")?;
        let target_digest = work["active"]["targetSha256"]
            .as_str()
            .ok_or("WEB_AUTO_WORK_INTENT_INVALID")?;
        let message_digest = work["active"]["messageSha256"]
            .as_str()
            .ok_or("WEB_AUTO_WORK_INTENT_INVALID")?;
        if generation != source.generation || target_digest != source.digest {
            return match rollover::completed_continuation_task_anchor(
                workspace, wake, project, source,
            )? {
                Some(task_id) if task_id == event_id => Ok(Some(task_id)),
                Some(_) => Err("WEB_AUTO_WORK_INTENT_LINEAGE_CHANGED".into()),
                None => Ok(None),
            };
        }
        let Some(delivery) = wake.delivery(event_id)? else {
            return Ok(None);
        };
        let Some(timer) = wake.timer(event_id)? else {
            return Ok(None);
        };
        if delivery.phase != Phase::Sent
            || delivery.receipt.is_none()
            || delivery.event.event_id != event_id
            || delivery.event.project_id != project
            || delivery.event.event_type != "engineering_attention"
            || delivery.event.target_generation != source.generation
            || delivery.target != *source
            || delivery.message_digest != message_digest
            || timer.event_id != event_id
            || timer.project_id != project
            || timer.target_generation != source.generation
            || timer.target_digest != source.digest
            || timer.response_state != ResponseState::Complete
            || timer.completed_utc.is_none()
        {
            return Ok(None);
        }
        return Ok(rollover::source_task_after_disposition(
            workspace, wake, project, source, event_id,
        )?
        .then(|| event_id.into()));
    }
    if let Some(intent) = &pressure.rollover_intent
        && intent.status == "REQUESTED"
        && intent.key == *key
        && valid_id(&intent.source_task_id)
        && rollover::source_task_after_disposition(
            workspace,
            wake,
            project,
            source,
            &intent.source_task_id,
        )?
    {
        return Ok(Some(intent.source_task_id.clone()));
    }
    if let Some(task_id) = completed_task_anchor(wake, project, source)?
        && rollover::source_task_after_disposition(workspace, wake, project, source, &task_id)?
    {
        return Ok(Some(task_id));
    }
    let task = rollover::completed_continuation_task_anchor(workspace, wake, project, source)?;
    match task {
        Some(task)
            if rollover::source_task_after_disposition(
                workspace, wake, project, source, &task,
            )? =>
        {
            Ok(Some(task))
        }
        _ => Ok(None),
    }
}

fn is_pending_handoff(reason: &str) -> bool {
    matches!(
        reason,
        "WEB_HANDOFF_EXACT_USER_RECEIPT_REQUIRED" | "WEB_HANDOFF_COMPLETED_TIMER_REQUIRED"
    )
}

pub(super) fn running_wake_state(
    wake: &Store,
    project: &str,
    source: &Target,
) -> Result<&'static str, String> {
    let control: runtime::Control = read(&wake.root().join("control.json"))?;
    if control.schema_version != 1 {
        return Err("WEB_AUTO_WAKE_CONTROL_INVALID".into());
    }
    match control.desired.as_str() {
        "STOPPED" => return Ok("WAKE_STOPPED"),
        "PAUSED" => return Ok("WAKE_PAUSED"),
        "RUNNING" => {}
        _ => return Err("WEB_AUTO_WAKE_CONTROL_INVALID".into()),
    }
    let status = runtime::status_for_project(wake, project)?;
    if status.host != "RUNNING" || status.pid == 0 {
        return Ok("WAKE_HOST_NOT_RUNNING");
    }
    if status.targets.get(project) != Some(source) {
        return Ok("WAKE_TARGET_CHANGED");
    }
    Ok("RUNNING")
}

fn background_observation_enabled(workspace: &Path, key: &ConversationKey) -> Result<bool, String> {
    let root = workspace.join(".catdesk/web-context");
    if !root.exists() {
        return Ok(false);
    }
    let meter = WebContextStore::open_read_only(root)?;
    if meter.active_key(&key.project_id)?.as_ref() != Some(key) {
        return Ok(false);
    }
    let pressure = meter.pressure(key)?;
    Ok(pressure.automatic_observation_enabled || pressure.automatic_rollover_enabled)
}

fn automatic_manual_wake_enabled(workspace: &Path, key: &ConversationKey) -> Result<bool, String> {
    let root = workspace.join(".catdesk/web-context");
    if !root.exists() {
        return Ok(false);
    }
    let meter = WebContextStore::open_read_only(root)?;
    // Consent and active target belong to one sample, not two store locks.
    Ok(meter
        .active_pressure(&key.project_id)?
        .is_some_and(|pressure| pressure.key == *key && pressure.automatic_manual_wake_enabled))
}

fn run_automatic_manual_wake_with(
    workspace: &Path,
    key: &ConversationKey,
    keep_running: &dyn Fn() -> Result<(), String>,
    work: &Value,
    send: impl FnOnce(&dyn Fn() -> Result<(), String>) -> Result<Value, String>,
) -> Result<Option<Value>, String> {
    keep_running()?;
    if !automatic_manual_wake_enabled(workspace, key)? {
        return Ok(None);
    }
    match work["status"].as_str() {
        Some("UNOBSERVED") => return Ok(None),
        Some("DURABLE_SNAPSHOT") => {}
        _ => return Err("WEB_AUTO_WORK_INTENT_UNAVAILABLE".into()),
    }
    if work["active"].is_null() || work["active"]["taskAssignment"].is_null() {
        return Ok(None);
    }
    // This snapshot only skips idle work. The shared sender remains authority
    // for the live assignment/key, journal, lane, checkpoint, target and expiry.
    let guard = || {
        keep_running()?;
        if !automatic_manual_wake_enabled(workspace, key)? {
            return Err("WEB_AUTO_MANUAL_WAKE_DISABLED".into());
        }
        Ok(())
    };
    guard()?;
    match send(&guard) {
        Ok(value) => Ok(Some(value)),
        Err(reason) if reason == "WEB_TASK_MANUAL_WAKE_NO_PENDING_INTENT" => Ok(None),
        Err(reason) => Err(reason),
    }
}

fn require_manual_observation(
    workspace: &Path,
    key: &ConversationKey,
    keep_running: &dyn Fn() -> Result<(), String>,
) -> Result<(), String> {
    keep_running()?;
    let meter = WebContextStore::open_read_only(workspace.join(".catdesk/web-context"))?;
    if !meter.active_pressure(&key.project_id)?.is_some_and(|p| {
        p.key == *key && p.automatic_manual_wake_enabled && p.automatic_observation_enabled
    }) {
        return Err("WEB_AUTO_OBSERVATION_DISABLED".into());
    }
    Ok(())
}

/// A busy prior timer is not a send failure. Only the active task's exact
/// coding receipt may be observed, and only while its journaled self-Wake
/// is still waiting. Leave delivery to a fresh admission on the next tick.
fn observe_waiting_coding_turn(
    workspace: &Path,
    key: &ConversationKey,
    work: &Value,
    keep_running: &dyn Fn() -> Result<(), String>,
    observe: impl FnOnce(&str, &super::review::WaitingGuard<'_>) -> Result<Value, String>,
) -> Option<Value> {
    require_manual_observation(workspace, key, keep_running).ok()?;
    let project = key.project_id.as_str();
    let target = Target::new(key.target_generation, key.conversation_url.clone()).ok()?;
    let root = crate::wake_protocol_client::wake_root_for_workspace(workspace).ok()?;
    let view = Store::open_read_only(&root).ok()?;
    let timers = view.timers_for_project(project).ok()?;
    let mut busy = timers
        .iter()
        .filter(|timer| timer.response_state != ResponseState::Complete);
    let timer = busy.next()?;
    if busy.next().is_some()
        || timer.response_state != ResponseState::Observing
        || timer.target_generation != target.generation
        || timer.target_digest != target.digest
        || timer.completed_utc.is_some()
    {
        return None;
    }
    let event = timer.event_id.as_str();
    let prior = view.delivery(event).ok()??;
    let meta = prior.event.wake_metadata().ok()??;
    if prior.phase != Phase::Sent
        || prior.receipt.is_none()
        || prior.reason.is_some()
        || prior.target != target
        || prior.event.project_id != project
        || meta.purpose != catdesk_wake::protocol::WakePurpose::NewTask
        || !meta.source_turn_id.starts_with("initial-context-")
        || work["active"]["eventId"] != meta.source_event_id
    {
        return None;
    }
    let ledger = WorkLedger::open_read_only(workspace, project).ok()?;
    let record = ledger.active_record().ok()??;
    ledger.require_ordinary_request(&record.request_id).ok()?;
    if record.target != target
        || record.event_id != meta.source_event_id
        || record.task_assignment.is_none()
        || work["active"] != WorkLedger::status(workspace, project)["active"]
    {
        return None;
    }
    // No paired-target mutex here. This also runs under the registration
    // lock before the existing timer CAS. Do not extend the original budget.
    let check = || {
        require_manual_observation(workspace, key, keep_running)?;
        if !matches!(now().checked_sub(timer.started_utc), Some(0..=5400))
            || view.timer(event)?.as_ref() != Some(timer)
            || view.delivery(event)?.as_ref() != Some(&prior)
            || ledger.active_record()?.as_ref() != Some(&record)
        {
            return Err("WEB_WORK_DELIVERY_SELECTION_CHANGED".into());
        }
        crate::web_work_state::execution_lane::require_owner(workspace, project, &record)
    };
    check().ok()?;
    let observed = observe(event, &|store, pending| {
        check()?;
        if store.root() != view.root()
            || pending.project_id != project
            || pending.target_generation != target.generation
            || pending.is_expired_at(now())?
            || pending.wake_metadata()?.is_none_or(|m| {
                m.source_event_id != record.event_id
                    || m.purpose != catdesk_wake::protocol::WakePurpose::ManualEndTurn
            })
            || view.delivery(&pending.event_id)?.is_some()
        {
            return Err("WEB_WORK_DELIVERY_SELECTION_CHANGED".into());
        }
        Ok(())
    })
    .ok()?;
    let state = observed["observation"]["responseState"].as_str()?;
    if observed["sendAttempted"] != false
        || observed["eventId"] != event
        || observed["projectId"] != project
        || observed["target"] != json!(target)
        || observed["observation"]["sendAttempted"] != false
        || !matches!(state, "PENDING" | "COMPLETE")
    {
        return None;
    }
    Some(json!({"status":"AWAITING_QUIESCENCE","codingEventId":event,
        "responseState":state,"sendAttempted":false,"taskCompletionVerified":false}))
}

/// Only the sender's current return value may enter this path. A later
/// tick cannot select a historical timeout. Observation has its own opt-in
/// and bounded owner. Any failed check retains the original no-retry frame.
fn reconcile_fresh_manual_timeout(
    workspace: &Path,
    key: &ConversationKey,
    work: &Value,
    keep_running: &dyn Fn() -> Result<(), String>,
    timeout: &Value,
    read_receipt: &super::ReceiptReader<'_>,
    observe: impl FnOnce(
        &str,
        &crate::web_work_state::WorkRecord,
        &super::review::SentGuard<'_>,
    ) -> Result<Value, String>,
) -> Option<Value> {
    let project = key.project_id.as_str();
    let target = Target::new(key.target_generation, key.conversation_url.clone()).ok()?;
    let diagnosis = &timeout["diagnosis"];
    if !runtime::is_scoped_work_timeout(timeout)
        || timeout["action"] != "scoped_manual_end_turn_run"
        || timeout["projectId"] != project
        || timeout["targetGeneration"] != target.generation
        || timeout["targetDigest"] != target.digest
        || timeout["deliveryPhase"] != "SUBMITTING"
        || diagnosis["lastAdapterStage"] != "GENERATION_ACTIVE"
        || diagnosis["beforeSubmitCalls"] != 1
        || diagnosis["timingCapped"] != false
        || diagnosis["maximumSeconds"] != 180
        || diagnosis["elapsedMs"].as_u64()? < 180_000
    {
        return None;
    }
    let id = timeout["eventId"].as_str()?;
    let consent = || require_manual_observation(workspace, key, keep_running);
    consent().ok()?;
    let original = std::cell::OnceCell::new();
    let (proof, prepared) = super::inspect_review_response_with(
        workspace,
        project,
        id,
        super::TaskObservation::ReconcileSubmission,
        |wake, delivery, record| {
            // Also runs under the short registry commit lock. Do not
            // reacquire paired_key here or invoke the sender's target guard.
            consent()?;
            let record = record.ok_or("WEB_REVIEW_TASK_BINDING_REQUIRED")?;
            // A writer racing this proof must not stall browser cancellation
            // or the short registration lock. The final CAS owns its own lock.
            let view = Store::open_read_only(wake.root())?;
            let timer = view.timer(id)?.ok_or("TIMER_EVENT_MISSING")?;
            if delivery.event.event_id != id
                || delivery.event.project_id != project
                || !delivery.event.wake_metadata()?.is_some_and(|meta| {
                    meta.purpose == catdesk_wake::protocol::WakePurpose::ManualEndTurn
                        && meta.source_event_id == record.event_id
                })
                || delivery.target != target
                || timeout["messageSha256"] != delivery.message_digest
                || delivery.reason.as_deref() != Some("SCOPED_REVIEW_TIMEOUT")
                || timer.project_id != project
                || timer.event_id != id
                || timer.target_generation != target.generation
                || timer.target_digest != target.digest
                || timer.response_state != ResponseState::Observing
                || timer.completed_utc.is_some()
                || timer.started_utc < view.require_submitting_witness(delivery)?
                || record.phase != "OPEN"
                || record.task_assignment.is_none()
                || work["active"]["eventId"] != record.event_id
                || work["active"]["requestId"] != record.request_id
                || work["active"] != WorkLedger::status(workspace, project)["active"]
            {
                return Err("WEB_WORK_DELIVERY_SELECTION_CHANGED".into());
            }
            WorkLedger::open_read_only(workspace, project)?
                .require_ordinary_request(&record.request_id)?;
            crate::web_work_state::execution_lane::require_owner(workspace, project, record)?;
            original.get_or_init(|| {
                (
                    wake.root().to_owned(),
                    delivery.clone(),
                    timer,
                    record.clone(),
                )
            });
            Ok(())
        },
        read_receipt,
    )
    .ok()?;
    if proof["receiptCommitState"] != "COMMITTED" || proof["deliveryPhase"] != "SENT" {
        return None;
    }
    // Do not lose a committed USER receipt if the separate response owner
    // cannot start, loses consent or fails its CAS. No later tick retries it.
    let response = (|| -> Option<&'static str> {
        let (root, prior, timer, record) = original.into_inner()?;
        let view = Store::open_read_only(&root).ok()?;
        let sent = view.delivery(id).ok()??;
        if sent.phase != Phase::Sent
            || sent.event != prior.event
            || sent.target != target
            || sent.owner != prior.owner
            || sent.reason.is_some()
            || sent.message_digest != prior.message_digest
            || sent.receipt.is_none()
            || json!(sent.receipt) != proof["receipt"]
        {
            return None;
        }
        let ledger = WorkLedger::open_read_only(workspace, project).ok()?;
        let check = |store: &Store| {
            consent()?;
            prepared
                .revalidate_registration()
                .map_err(|_| "WEB_REVIEW_PROJECT_CHANGED")?;
            if store.root() != root
                || !matches!(now().checked_sub(timer.started_utc), Some(0..=5400))
                || view.delivery(id)?.as_ref() != Some(&sent)
                || view.timer(id)?.as_ref() != Some(&timer)
                || ledger.active_record()?.as_ref() != Some(&record)
            {
                return Err("WEB_WORK_DELIVERY_SELECTION_CHANGED".into());
            }
            ledger.require_ordinary_request(&record.request_id)?;
            crate::web_work_state::execution_lane::require_owner(workspace, project, &record)
        };
        check(&view).ok()?;
        let result = observe(id, &record, &check).ok()?;
        consent().ok()?;
        if ledger.active_record().ok()?? != record {
            return None;
        }
        verified_response_state(
            &result,
            &sent,
            &view.delivery(id).ok()??,
            timer,
            view.timer(id).ok()??,
        )
    })();
    Some(json!({"phase":"SENT","projectId":project,"eventId":id,
        "requestId":work["active"]["requestId"],"receipt":proof["receipt"],
        "receiptCommitState":"COMMITTED","originalTimeout":timeout,
        "responseState":response.unwrap_or("UNVERIFIED"),
        "responseCompletionVerified":response==Some("COMPLETE"),"taskCompletionVerified":false,
        "retryAuthorized":false,"nativeSessionAction":"NONE"}))
}

/// The reader frame alone cannot close even the response timer. Require the
/// exact post-CAS readback and keep task closure separate from both proofs.
fn verified_response_state(
    result: &Value,
    sent: &catdesk_wake::store::Delivery,
    current: &catdesk_wake::store::Delivery,
    mut timer: catdesk_wake::store::TurnTimer,
    after: catdesk_wake::store::TurnTimer,
) -> Option<&'static str> {
    let id = sent.event.event_id.as_str();
    let project = sent.event.project_id.as_str();
    let target = &sent.target;
    let observed = &result["observation"];
    if result["eventId"] != id
        || result["projectId"] != project
        || result["target"] != json!(target)
        || result["sendAttempted"] != false
        || observed["sendAttempted"] != false
        || observed["alreadyComplete"] != false
        || observed["browserStarted"] != true
        || current != sent
    {
        return None;
    }

    match observed["responseState"].as_str()? {
        "PENDING" if after == timer => Some("PENDING"),
        "COMPLETE"
            if after
                .completed_utc
                .is_some_and(|end| (timer.started_utc..=now()).contains(&end)) =>
        {
            timer.response_state = ResponseState::Complete;
            timer.completed_utc = after.completed_utc;
            (after == timer).then_some("COMPLETE")
        }
        _ => None,
    }
}

fn gated_browser_step<F>(
    wake_state: &'static str,
    action: F,
) -> Result<(&'static str, Value), String>
where
    F: FnOnce() -> Result<(&'static str, Value), String>,
{
    if wake_state != "RUNNING" {
        return Ok((wake_state, json!({"browserAction":"NONE"})));
    }
    action()
}

fn execute_after_live_recheck_with(
    wake: &Store,
    project: &str,
    source: &Target,
    execute: impl FnOnce() -> Result<Value, String>,
) -> Result<(&'static str, Value), String> {
    let state = running_wake_state(wake, project, source)?;
    if state != "RUNNING" {
        return Ok((
            state,
            json!({"reason":"WAKE_CONTROL_CHANGED","browserAction":"NONE"}),
        ));
    }
    let result = execute()?;
    let stage = if result["phase"] == "RESPONSE_PENDING" {
        "AWAITING_RESPONSE"
    } else {
        "ROLLOVER_ADVANCED"
    };
    Ok((stage, result))
}

fn execute_after_live_recheck(
    workspace: &Path,
    project: &str,
    source: &Target,
    keep_running: &dyn Fn() -> Result<(), String>,
) -> Result<(&'static str, Value), String> {
    keep_running()?;
    let root = crate::wake_protocol_client::wake_root_for_workspace(workspace)?;
    let wake = Store::open(&root)?;
    execute_after_live_recheck_with(&wake, project, source, || {
        rollover::execute_automatic(workspace, project, keep_running)
    })
}

fn error_stage(reason: &str) -> &'static str {
    if reason == "WAKE_STOPPED" {
        "WAKE_STOPPED"
    } else if reason == "WAKE_PAUSED" {
        "WAKE_PAUSED"
    } else if reason == "WAKE_HOST_NOT_RUNNING" {
        "WAKE_HOST_NOT_RUNNING"
    } else if reason == "WAKE_TARGET_CHANGED" {
        "WAKE_TARGET_CHANGED"
    } else if matches!(
        reason,
        "BROWSER_SESSION_BUSY" | "WEB_ROLLOVER_CREATION_QUEUED" | "WEB_ROLLOVER_ADMISSION_BUSY"
    ) {
        "AWAITING_BROWSER"
    } else if reason == "WEB_CONTEXT_BUSY" {
        "AWAITING_CONTEXT"
    } else if reason == "WEB_TARGET_WAKE_CONFIG_BUSY" {
        "AWAITING_TARGET"
    } else if matches!(
        reason,
        // The scoped sender checks earlier project timers before claim and
        // before connecting. Preserve this wait without compounding a failure
        // delay. The normal tick must still revalidate every delivery fence.
        "SCOPED_REVIEW_PROJECT_BUSY"
            | "SOURCE_SNAPSHOT_SCOPE_INVALID"
            | "BOOTSTRAP_SOURCE_QUEUE_PENDING"
            | "BOOTSTRAP_SOURCE_TURN_PENDING"
            | "CHATGPT_NOT_IDLE"
    ) {
        "AWAITING_QUIESCENCE"
    } else {
        "ATTENTION"
    }
}

fn run_step(
    workspace: &Path,
    project: &str,
    key: &ConversationKey,
    source: &Target,
    keep_running: &dyn Fn() -> Result<(), String>,
) -> Result<(&'static str, Value), String> {
    run_step_with_capture(workspace, project, key, source, keep_running, || {
        super::capture_context_guarded(workspace, project, keep_running)
    })
}

pub(super) fn run_step_with_capture(
    workspace: &Path,
    project: &str,
    key: &ConversationKey,
    source: &Target,
    keep_running: &dyn Fn() -> Result<(), String>,
    capture: impl FnOnce() -> Result<Value, String>,
) -> Result<(&'static str, Value), String> {
    keep_running()?;
    // Receipt storage is best-effort; the caller's cancellation/ownership guard
    // is not. Preserve even a one-shot guard failure rather than swallowing it
    // as a counter error and allowing a later successful check to start capture.
    let guard_failed = std::cell::Cell::new(false);
    let accounting = super::receipts::reconcile(workspace, project, &|| {
        keep_running().inspect_err(|_| guard_failed.set(true))
    });
    let accounting = match accounting {
        Err(reason) if guard_failed.get() => return Err(reason),
        result => result.unwrap_or_else(|reason| {
            json!({"status":if reason == "WEB_CONTEXT_BUSY" {"BUSY"} else {"UNAVAILABLE"},
            "browserAction":"NONE","rolloverRequested":false})
        }),
    };
    keep_running()?;
    run_step_after_accounting(workspace, project, key, source, keep_running, capture).map(
        |(stage, mut output)| {
            output["receiptAccounting"] = accounting;
            (stage, output)
        },
    )
}

fn run_step_after_accounting(
    workspace: &Path,
    project: &str,
    key: &ConversationKey,
    source: &Target,
    keep_running: &dyn Fn() -> Result<(), String>,
    capture: impl FnOnce() -> Result<Value, String>,
) -> Result<(&'static str, Value), String> {
    keep_running()?;
    match rollover::auto_stage(workspace, project, source)? {
        rollover::AutoStage::AwaitContinuation => Ok((
            "AWAITING_RESPONSE",
            json!({"reason":"WEB_TASK_CONTINUATION_RESPONSE_PENDING","browserAction":"NONE"}),
        )),
        rollover::AutoStage::SourceWitnessRequired => Ok((
            "SOURCE_WITNESS_REQUIRED",
            json!({"reason":"WEB_AUTO_SOURCE_WITNESS_REQUIRED"}),
        )),
        stage @ (rollover::AutoStage::SubmissionUnknown | rollover::AutoStage::Quarantined) => {
            // Held submissions and quarantine block writes and rollover advancement,
            // not separately opted-in observation of the canonical conversation.
            // Never run after_observation here, even if pressure exceeds its trigger.
            let root = workspace.join(".catdesk/web-context");
            let enabled = if root.exists() {
                let meter = WebContextStore::open_read_only(root)?;
                key.project_id == project
                    && key.target_generation == source.generation
                    && key.conversation_url == source.url
                    && key.target_sha256() == source.digest
                    && meter.active_key(project)?.as_ref() == Some(key)
                    && meter.pressure(key)?.automatic_observation_enabled
            } else {
                false
            };
            let observation = if enabled {
                keep_running()?;
                let observed = capture()?;
                keep_running()?;
                Some(observed)
            } else {
                None
            };
            let (stage, reason) = if stage == rollover::AutoStage::SubmissionUnknown {
                (
                    "SUBMISSION_UNKNOWN",
                    "WEB_BOOTSTRAP_OUTCOME_UNKNOWN_NO_RESEND",
                )
            } else {
                ("QUARANTINED", "WEB_ROLLOVER_QUARANTINED_NO_REPLAY")
            };
            Ok((
                stage,
                json!({
                    "reason":reason,
                    "contextObservation":observation,"rolloverAdvanced":false
                }),
            ))
        }
        rollover::AutoStage::Execute => {
            execute_after_live_recheck(workspace, project, source, keep_running)
        }
        rollover::AutoStage::CollectHandoff => {
            // Crash recovery may find the request saved before queue
            // publication. Republishing the same event ID is idempotent and
            // cannot resend a submitted browser turn.
            rollover::resume_saved_handoff_request_guarded(workspace, project, keep_running)?;
            match rollover::collect_handoff_guarded(workspace, project, keep_running) {
                Ok(_) => execute_after_live_recheck(workspace, project, source, keep_running),
                Err(reason) if is_pending_handoff(&reason) => {
                    Ok(("AWAITING_HANDOFF", json!({"reason":reason})))
                }
                Err(reason) => Err(reason),
            }
        }
        rollover::AutoStage::Observe => {
            let observed = capture()?;
            keep_running()?;
            after_observation(workspace, key, observed, |pressure| {
                let wake = Store::open(&crate::wake_protocol_client::wake_root_for_workspace(
                    workspace,
                )?)?;
                let wake_state = running_wake_state(&wake, project, source)?;
                if wake_state != "RUNNING" {
                    return Ok((
                        wake_state,
                        json!({"reason":"WAKE_CONTROL_CHANGED","browserAction":"NONE"}),
                    ));
                }
                let Some(task_id) =
                    source_task_anchor(workspace, &wake, project, source, key, pressure)?
                else {
                    return Ok((
                        "TASK_ANCHOR_REQUIRED",
                        json!({"reason":"WEB_AUTO_COMPLETED_WAKE_TASK_REQUIRED"}),
                    ));
                };
                let request =
                    rollover::request_handoff_guarded(workspace, project, &task_id, keep_running)?;
                Ok(("HANDOFF_REQUESTED", request))
            })
        }
    }
}

fn tick_project_mode(
    workspace: &Path,
    project: &str,
    background: bool,
    keep_running: &dyn Fn() -> Result<(), String>,
) -> Result<Value, String> {
    tick_project_mode_using(
        workspace,
        project,
        background,
        keep_running,
        |key, keep, work| {
            run_automatic_manual_wake_with(workspace, key, keep, work, |guard| {
                let result = match crate::web_work::deliver_next_manual_wake_guarded(
                    workspace, project, guard,
                ) {
                    Err(reason) if reason == "SCOPED_REVIEW_PROJECT_BUSY" => {
                        return observe_waiting_coding_turn(
                            workspace,
                            key,
                            work,
                            keep,
                            |event, check| {
                                super::review::reobserve_guarded(
                                    workspace,
                                    project,
                                    event,
                                    Some(AutomaticObservation::Waiting(check)),
                                )
                            },
                        )
                        .ok_or(reason);
                    }
                    other => other?,
                };
                Ok(reconcile_fresh_manual_timeout(
                    workspace,
                    key,
                    work,
                    keep,
                    &result,
                    &runtime::read_registered_delivery_receipt,
                    |event, record, check| {
                        super::review::reobserve_guarded(
                            workspace,
                            project,
                            event,
                            Some(AutomaticObservation::FreshManual(record, check)),
                        )
                    },
                )
                .unwrap_or(result))
            })
        },
    )
}

fn tick_project_mode_using(
    workspace: &Path,
    project: &str,
    background: bool,
    keep_running: &dyn Fn() -> Result<(), String>,
    manual_send: impl FnOnce(
        &ConversationKey,
        &dyn Fn() -> Result<(), String>,
        &Value,
    ) -> Result<Option<Value>, String>,
) -> Result<Value, String> {
    keep_running()?;
    let (key, source) = match paired_key(workspace, project) {
        Ok(key) => {
            let source = Target::new(key.target_generation, key.conversation_url.clone())?;
            (key, source)
        }
        Err(reason) => match if reason == "WEB_TARGET_WAKE_CONFIG_BUSY" {
            // A live Wake transaction is not evidence of a split target pair.
            // Recovery opens a writer-capable store and could wait on that same
            // transaction. Keep this admission nonblocking and retry locally.
            Ok(None)
        } else {
            rollover::automatic_recovery_authority(workspace, project)
        } {
            Ok(Some(authority)) => authority,
            Ok(None) | Err(_) => {
                keep_running()?;
                let _ = rollover::record_auto_status(
                    workspace,
                    project,
                    error_stage(crate::operator_web_error_code(&reason)),
                    None,
                    Some(crate::operator_web_error_code(&reason)),
                );
                return Err(reason);
            }
        },
    };
    let selected_stage =
        rollover::auto_stage(workspace, project, &source).inspect_err(|reason| {
            if keep_running().is_ok() {
                let _ = rollover::record_auto_status(
                    workspace,
                    project,
                    "ATTENTION",
                    Some(source.generation),
                    Some(reason),
                );
            }
        })?;
    keep_running()?;
    let manual_wake_enabled = background
        && selected_stage == rollover::AutoStage::Observe
        && automatic_manual_wake_enabled(workspace, &key)?;
    let mut observation_enabled = true;
    if background && selected_stage == rollover::AutoStage::Observe {
        let enabled = background_observation_enabled(workspace, &key).inspect_err(|reason| {
            if keep_running().is_ok() {
                let _ = rollover::record_auto_status(
                    workspace,
                    project,
                    error_stage(reason),
                    Some(source.generation),
                    Some(reason),
                );
            }
        })?;
        observation_enabled = enabled;
        if !enabled && !manual_wake_enabled {
            rollover::record_auto_status(
                workspace,
                project,
                "OBSERVATION_DISABLED",
                Some(source.generation),
                None,
            )?;
            return Ok(
                json!({"action":"web_auto_tick","projectId":project,"stage":"OBSERVATION_DISABLED"}),
            );
        }
    }
    let retry_after = if background {
        rollover::automatic_retry_after(workspace, project, source.generation)?
    } else {
        None
    };
    keep_running()?;
    run_after_retry_gate(project, retry_after, now(), || {
        rollover::record_auto_status(
            workspace,
            project,
            "IN_PROGRESS",
            Some(source.generation),
            None,
        )?;
        let result = (|| {
            if manual_wake_enabled {
                let work = WorkLedger::status(workspace, project);
                if let Some(value) = manual_send(&key, keep_running, &work)? {
                    if value["status"] == "AWAITING_TASK_JOURNAL" {
                        return Ok(("AWAITING_TASK_JOURNAL", value));
                    }
                    if value["status"] == "AWAITING_QUIESCENCE" {
                        return Ok(("AWAITING_QUIESCENCE", value));
                    }
                    // A timeout/refusal may be an Ok JSON frame. Only the exact
                    // durable USER receipt proves sending, never response/task completion.
                    let stage = if value["phase"] == "SENT"
                        && value["receipt"]["evidence"] == "EXACT_USER_MESSAGE_APPENDED"
                    {
                        "MANUAL_WAKE_SENT"
                    } else {
                        "MANUAL_WAKE_ATTENTION"
                    };
                    return Ok((stage, value));
                }
                if !observation_enabled {
                    return Ok(("MANUAL_WAKE_IDLE", json!({"browserAction":"NONE"})));
                }
            }
            let wake = Store::open(&crate::wake_protocol_client::wake_root_for_workspace(
                workspace,
            )?)?;
            let wake_state = running_wake_state(&wake, project, &source)?;
            if wake_state == "RUNNING" {
                catdesk_wake::development_runtime::validate_selected_target_isolation(
                    workspace,
                    wake.root(),
                    &source.url,
                )?;
            }
            gated_browser_step(wake_state, || {
                run_step(workspace, project, &key, &source, keep_running)
            })
        })();
        // A replaced/stopped owner must not overwrite the next run's status.
        keep_running()?;
        match result {
            Ok((stage, value)) => {
                let reason = (stage == "MANUAL_WAKE_ATTENTION").then(|| {
                    crate::operator_web_error_code(
                        value["errorCode"]
                            .as_str()
                            .unwrap_or("WEB_AUTO_MANUAL_WAKE_UNVERIFIED"),
                    )
                });
                rollover::record_auto_status(
                    workspace,
                    project,
                    if reason.is_some() { "ATTENTION" } else { stage },
                    Some(source.generation),
                    reason,
                )?;
                Ok(
                    json!({"action":"web_auto_tick","projectId":project,"stage":stage,"result":value}),
                )
            }
            Err(reason) => {
                let stage = error_stage(&reason);
                let _ = rollover::record_auto_status(
                    workspace,
                    project,
                    stage,
                    Some(source.generation),
                    Some(&reason),
                );
                Err(reason)
            }
        }
    })
}

fn run_after_retry_gate(
    project: &str,
    retry_after: Option<u64>,
    observed_utc: u64,
    action: impl FnOnce() -> Result<Value, String>,
) -> Result<Value, String> {
    if let Some(deadline) = retry_after.filter(|deadline| *deadline > observed_utc) {
        return Ok(json!({"action":"web_auto_tick","projectId":project,
            "stage":"RETRY_DEFERRED","nextAttemptUtc":deadline,"browserAction":"NONE"}));
    }
    action()
}

pub(super) fn tick_project(workspace: &Path, project: &str) -> Result<Value, String> {
    tick_project_mode(workspace, project, false, &|| Ok(()))
}

fn tick_background_project(
    workspace: &Path,
    project: &str,
    cancel: &AtomicBool,
) -> Result<Value, String> {
    tick_project_mode(workspace, project, true, &|| {
        require_scheduler_running(cancel)
    })
}

fn retry_transient_admission(
    cancel: &AtomicBool,
    mut step: impl FnMut() -> Result<Value, String>,
    mut wait: impl FnMut() -> Result<(), String>,
) -> Result<Value, String> {
    // Retain this project's owner for two bounded local retries on shared
    // browser admission or a live Wake target transaction. Neither represents
    // broken authority or warrants an ATTENTION failure cooldown. Sibling
    // projects keep their own slots; actual invalid state is never retried here.
    for attempt in 0..3 {
        require_scheduler_running(cancel)?;
        match step() {
            Err(reason)
                if matches!(
                    reason.as_str(),
                    "BROWSER_SESSION_BUSY" | "WEB_TARGET_WAKE_CONFIG_BUSY"
                ) && attempt < 2 =>
            {
                wait()?
            }
            result => return result,
        }
    }
    unreachable!()
}

fn wait_for_browser_retry(cancel: &AtomicBool) -> Result<(), String> {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while std::time::Instant::now() < deadline {
        require_scheduler_running(cancel)?;
        std::thread::sleep(Duration::from_millis(100));
    }
    require_scheduler_running(cancel)
}

fn registered_projects(workspace: &Path) -> Result<Vec<String>, String> {
    let registry =
        AutonomousProjectRegistryStoreV1::open_read_only(workspace.join(".catdesk/projects"))
            .and_then(|store| store.load_registry())
            .map_err(|_| "WEB_AUTO_REGISTRY_UNAVAILABLE")?;
    Ok(registry
        .projects
        .into_iter()
        .filter(|project| project.chatgpt_target_url.is_some())
        .map(|project| project.project_id)
        .collect())
}

fn startable_projects(
    projects: &[String],
    active: &BTreeSet<String>,
    capacity: usize,
    cursor: usize,
) -> Vec<String> {
    if projects.is_empty() || capacity == 0 {
        return Vec::new();
    }
    (0..projects.len())
        .map(|offset| &projects[(cursor + offset) % projects.len()])
        .filter(|project| !active.contains(*project))
        .take(capacity)
        .cloned()
        .collect()
}

async fn drain_project_tasks(
    cancel: &AtomicBool,
    active: BTreeMap<String, tokio::task::JoinHandle<()>>,
) {
    cancel.store(true, Ordering::Release);
    for (_, task) in active {
        let _ = task.await;
    }
}

pub(crate) fn start_scheduler(state: SharedState) {
    start_scheduler_scoped(state, None);
}

pub(crate) fn start_scheduler_scoped(state: SharedState, projects: Option<BTreeSet<String>>) {
    tokio::spawn(async move {
        let mut app = state.lock().await;
        if !app.server_running || app.server_handle.as_ref().is_some_and(|h| h.is_finished()) {
            app.server_running = false;
            let tasks = app.cancel_web_auto_scheduler();
            drop(app);
            super::join_auto_schedulers(tasks).await;
            return;
        }
        if let Some(previous) = app.web_auto_cancel.take() {
            previous.store(true, Ordering::Release);
        }
        app.web_auto_tasks.retain(|task| !task.is_finished());
        let cancel = Arc::new(AtomicBool::new(false));
        app.web_auto_cancel = Some(cancel.clone());
        let workspace = PathBuf::from(&app.workspace_root);
        let driver_state = state.clone();
        let driver = tokio::spawn(async move {
            let _lifetime = CancelOnExit(cancel.clone());
            let mut watch = tokio::time::interval(AUTO_INTERVAL);
            watch.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            watch.tick().await; // Allow service startup to settle before browser reads.
            let mut lifecycle = tokio::time::interval(Duration::from_millis(250));
            let mut active = BTreeMap::<String, tokio::task::JoinHandle<()>>::new();
            let mut cursor = 0usize;
            loop {
                let tick_due =
                    tokio::select! { _ = watch.tick() => true, _ = lifecycle.tick() => false };
                let listener_live = {
                    let mut app = driver_state.lock().await;
                    let live = app.server_running
                        && app.server_handle.as_ref().is_none_or(|h| !h.is_finished());
                    if !live
                        && app
                            .web_auto_cancel
                            .as_ref()
                            .is_some_and(|current| Arc::ptr_eq(current, &cancel))
                    {
                        app.server_running = false;
                    }
                    live
                };
                if require_scheduler_running(&cancel).is_err() || !listener_live {
                    cancel.store(true, Ordering::Release);
                    break;
                }
                active.retain(|_, handle| !handle.is_finished());
                if !tick_due {
                    continue;
                }
                let Ok(registered) = registered_projects(&workspace) else {
                    continue;
                };
                let projects: Vec<_> = registered
                    .into_iter()
                    .filter(|project| {
                        projects
                            .as_ref()
                            .is_none_or(|scope| scope.contains(project))
                    })
                    .collect();
                let running: BTreeSet<_> = active.keys().cloned().collect();
                let capacity = MAX_ACTIVE_PROJECTS.saturating_sub(active.len());
                for project in startable_projects(&projects, &running, capacity, cursor) {
                    let workspace = workspace.clone();
                    let project_for_task = project.clone();
                    let task_cancel = cancel.clone();
                    let handle = tokio::task::spawn_blocking(move || {
                        let _ = retry_transient_admission(
                            &task_cancel,
                            || tick_background_project(&workspace, &project_for_task, &task_cancel),
                            || wait_for_browser_retry(&task_cancel),
                        );
                    });
                    active.insert(project, handle);
                }
                if !projects.is_empty() {
                    cursor = (cursor + 1) % projects.len();
                }
            }
            // Dropping a blocking JoinHandle does not cancel its work. Retain each
            // handle until guarded browser I/O unwinds and its private Job closes.
            drain_project_tasks(&cancel, active).await;
        });
        app.web_auto_tasks.push(driver);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use catdesk_wake::{protocol::digest, store::Receipt};

    fn automatic_manual_wake_fixture(enabled: bool) -> (PathBuf, WebContextStore, ConversationKey) {
        let root =
            std::env::temp_dir().join(format!("catdesk-auto-manual-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let meter = WebContextStore::open(root.join(".catdesk/web-context")).unwrap();
        let key = ConversationKey {
            project_id: "alpha".into(),
            conversation_url: "https://chatgpt.com/c/alpha".into(),
            target_generation: 1,
        };
        meter.bind_observed_target(key.clone(), None).unwrap();
        meter
            .configure_policy(
                "alpha",
                crate::web_conversation_context::ContextPressurePolicy {
                    automatic_manual_wake_enabled: enabled,
                    ..Default::default()
                },
            )
            .unwrap();
        (root, meter, key)
    }

    #[cfg(windows)]
    fn automatic_manual_wake_tick_fixture() -> (PathBuf, Store, ConversationKey) {
        let (root, _, wake, _, _) = crate::web_work::tests::assignment_fixture_for("alpha");
        let key = enable_fixture_manual_wake(&root, &wake);
        (root, wake, key)
    }

    #[cfg(windows)]
    fn enable_fixture_manual_wake(root: &Path, wake: &Store) -> ConversationKey {
        let key = paired_key(root, "alpha").unwrap();
        let meter = WebContextStore::open(root.join(".catdesk/web-context")).unwrap();
        meter.bind_observed_target(key.clone(), None).unwrap();
        meter
            .configure_policy(
                "alpha",
                crate::web_conversation_context::ContextPressurePolicy {
                    automatic_manual_wake_enabled: true,
                    ..Default::default()
                },
            )
            .unwrap();
        runtime::control(wake, "STOPPED").unwrap();
        key
    }

    #[cfg(windows)]
    #[test]
    fn automatic_manual_wake_waits_for_first_call_without_backoff_or_replay() {
        let (root, assignment, wake, pins, event) =
            crate::web_work::tests::assignment_fixture_for("alpha");
        let key = enable_fixture_manual_wake(&root, &wake);
        wake.publish(&event).unwrap();
        crate::web_work::associate(&root, pins, &assignment).unwrap();
        let directory = root.join(".catdesk/project-mcp-tasks/alpha/task-fixture");
        let wait = || {
            let tick = tick_project_mode(&root, "alpha", true, &|| Ok(())).unwrap();
            assert_eq!(tick["stage"], "AWAITING_TASK_JOURNAL");
            assert_eq!(tick["result"]["browserAction"], "NONE");
            assert_eq!(
                rollover::automatic_retry_after(&root, "alpha", 1).unwrap(),
                None
            );
            assert!(!directory.join("journal").exists());
        };
        wait();
        assert!(wake.delivery(&event.event_id).unwrap().is_none());
        assert_eq!(
            crate::web_work::deliver_next_manual_wake(&root, "alpha").unwrap_err(),
            "WEB_WORK_SOURCE_SENT_REQUIRED"
        );
        let host = wake.host_lock().unwrap();
        let claimed = wake.claim(&event, &host).unwrap();
        wake.transition(
            &event.event_id,
            &claimed.owner,
            Phase::Submitting,
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            crate::web_work::deliver_next_manual_wake_guarded(&root, "alpha", &|| Ok(()))
                .unwrap_err(),
            "WEB_WORK_SOURCE_SENT_REQUIRED"
        );
        let receipt = Receipt {
            schema_version: 1,
            event_id: event.event_id.clone(),
            target_generation: key.target_generation,
            target_digest: key.target_sha256(),
            message_digest: digest(&event.message),
            sent_utc: now(),
            evidence: "EXACT_USER_MESSAGE_APPENDED".into(),
        };
        wake.transition(
            &event.event_id,
            &claimed.owner,
            Phase::Sent,
            Some(receipt.clone()),
            None,
        )
        .unwrap();
        drop(host);
        wait();
        assert_eq!(
            wake.delivery(&event.event_id).unwrap().unwrap().receipt,
            Some(receipt)
        );
        let archive = directory.join("assignment.json");
        std::fs::write(&archive, b"changed").unwrap();
        assert_eq!(
            tick_project_mode(&root, "alpha", true, &|| Ok(())).unwrap_err(),
            "PROJECT_TASK_CONTRACT_CHANGED"
        );
        assert!(
            rollover::automatic_retry_after(&root, "alpha", 1)
                .unwrap()
                .is_some()
        );
        std::fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn automatic_manual_wake_tick_uses_opted_sender_before_global_host_gate() {
        let (root, wake, expected) = automatic_manual_wake_tick_fixture();
        let calls = std::cell::Cell::new(0);
        let result = tick_project_mode_using(&root, "alpha", true, &|| Ok(()), |key, keep, _| {
            keep()?;
            assert_eq!(key, &expected);
            calls.set(calls.get() + 1);
            // Inert result: exercises routing/classification, not browser authority.
            Ok(Some(
                json!({"phase":"SENT","receipt":{"evidence":"EXACT_USER_MESSAGE_APPENDED"}}),
            ))
        })
        .unwrap();
        assert_eq!(calls.get(), 1);
        assert_eq!(result["stage"], "MANUAL_WAKE_SENT");
        let control: runtime::Control = read(&wake.root().join("control.json")).unwrap();
        assert_eq!(control.desired, "STOPPED");
        std::fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn automatic_manual_wake_second_target_read_waits_without_failure_or_send() {
        let (root, assignment, wake, pins, event) =
            crate::web_work::tests::assignment_fixture_for("alpha");
        let expected = enable_fixture_manual_wake(&root, &wake);
        wake.publish(&event).unwrap();
        crate::web_work::associate(&root, pins, &assignment).unwrap();
        let status_path = root.join(".catdesk/web-rollovers/alpha/auto-status.json");
        let config = wake.root().join("config.json");
        let original = std::fs::read(&config).unwrap();
        let mut calls = 0;
        let mut waits = 0;
        let result = retry_transient_admission(
            &AtomicBool::new(false),
            || {
                tick_project_mode_using(&root, "alpha", true, &|| Ok(()), |key, keep, work| {
                    assert_eq!(key, &expected);
                    calls += 1;
                    // Race only the delivery read, after the first paired read.
                    let _writer = (calls == 1).then(|| {
                        let lock = std::fs::OpenOptions::new()
                            .read(true)
                            .write(true)
                            .open(wake.root().join("transaction.lock"))
                            .unwrap();
                        lock.lock().unwrap();
                        lock
                    });
                    run_automatic_manual_wake_with(&root, key, keep, work, |guard| {
                        crate::web_work::deliver_next_manual_wake_guarded(&root, "alpha", guard)
                    })
                })
            },
            || {
                waits += 1;
                let status: Value = read(&status_path).unwrap();
                assert_eq!(status["stage"], "AWAITING_TARGET");
                assert_eq!(status["reason"], "WEB_TARGET_WAKE_CONFIG_BUSY");
                assert!(status["lastFailure"].is_null() && status["retry"].is_null());
                Ok(())
            },
        )
        .unwrap();
        assert_eq!((calls, waits), (2, 1));
        assert_eq!(result["stage"], "AWAITING_TASK_JOURNAL");
        assert_eq!(result["result"]["browserAction"], "NONE");
        assert!(wake.delivery(&event.event_id).unwrap().is_none());
        assert_eq!(std::fs::read(&config).unwrap(), original);
        assert!(
            rollover::automatic_retry_after(&root, "alpha", expected.target_generation)
                .unwrap()
                .is_none()
        );
        // A genuine config failure at the same boundary must stay held.
        let refused = retry_transient_admission(
            &AtomicBool::new(false),
            || {
                tick_project_mode_using(&root, "alpha", true, &|| Ok(()), |key, keep, work| {
                    std::fs::write(&config, b"invalid").unwrap();
                    run_automatic_manual_wake_with(&root, key, keep, work, |guard| {
                        crate::web_work::deliver_next_manual_wake_guarded(&root, "alpha", guard)
                    })
                })
            },
            || panic!("invalid config is not lock contention"),
        );
        assert_eq!(refused.unwrap_err(), "WEB_WORK_PAIRED_TARGET_REQUIRED");
        let status: Value = read(&status_path).unwrap();
        assert_eq!(status["stage"], "ATTENTION");
        assert_eq!(status["retry"]["consecutiveFailures"], 1);
        assert_eq!(std::fs::read(&config).unwrap(), b"invalid");
        assert!(wake.delivery(&event.event_id).unwrap().is_none());
        std::fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn automatic_manual_wake_observes_only_the_queued_tasks_coding_timer() {
        crate::project_mcp_task::with_waiting_coding_turn(|root, wake, event, pending| {
            let key = enable_fixture_manual_wake(root,wake);
            let meter = WebContextStore::open(root.join(".catdesk/web-context")).unwrap();
            let consent = |enabled| meter.configure_policy("alpha",
                crate::web_conversation_context::ContextPressurePolicy {
                    automatic_manual_wake_enabled:true,
                    automatic_observation_enabled:enabled,
                    ..Default::default()
                }).unwrap();
            let work = WorkLedger::status(root,"alpha");
            let envelope = wake.root().join("queue").join(format!("{}.json",pending.event_id));
            let bytes = std::fs::read(&envelope).unwrap();
            let delivery = wake.delivery(event).unwrap().unwrap();
            let timer = wake.timer(event).unwrap().unwrap();
            let refused = |key,work| {
                assert!(observe_waiting_coding_turn(root,key,work,&||Ok(()),|_,_|panic!("unadmitted observation")).is_none());
            };
            refused(&key,&work);
            consent(true);
            let mut drift = key.clone();
            drift.target_generation += 1;
            refused(&drift,&work);
            let mut replaced = work.clone();
            replaced["active"]["taskAssignment"]["taskId"]=json!("other-task");
            refused(&key,&replaced);
            let cancelled=std::cell::Cell::new(false);
            let result=observe_waiting_coding_turn(root,&key,&work,&|| {
                if cancelled.get() {return Err("WEB_AUTO_OWNER_STOPPED".into())}
                Ok(())
            },|id,guard| {
                assert_eq!(id,event);
                // Drive the real journal, checkpoint and lease preflight.
                // Interrupt the owner at the last boundary before browser I/O.
                let refusal=super::super::review::reobserve_guarded(root,"alpha",id,Some(AutomaticObservation::Waiting(&|store,actual|{
                    assert_eq!(actual,pending);
                    guard(store,actual)?;
                    cancelled.set(true);
                    guard(store,actual)
                })));
                assert_eq!(refusal.unwrap_err(),"WEB_AUTO_OWNER_STOPPED");
                Err("WEB_AUTO_OWNER_STOPPED".into())
            });
            assert!(result.is_none() && cancelled.get());
            let held=observe_waiting_coding_turn(root,&key,&work,&||Ok(()),|_,guard| {
                let mut wrong=pending.clone();
                wrong.project_id="beta".into();
                assert!(guard(wake,&wrong).is_err());
                consent(false);
                guard(wake,pending)?;
                panic!("revoked observation")
            });
            assert!(held.is_none());
            consent(true);
            let result=observe_waiting_coding_turn(root,&key,&work,&||Ok(()),|id,guard| {
                guard(wake,pending)?;
                Ok(json!({"projectId":"alpha","eventId":id,"target":delivery.target,
                    "sendAttempted":false,"observation":{"responseState":"PENDING","sendAttempted":false}}))
            }).unwrap();
            assert_eq!(result["status"],"AWAITING_QUIESCENCE");
            assert_eq!(result["sendAttempted"],false);
            assert_eq!(result["responseState"],"PENDING");
            assert_eq!(wake.timer(event).unwrap().as_ref(),Some(&timer));
            let path=wake.root().join("turns").join(format!("{event}.json"));
            let mut aged=timer.clone();
            aged.started_utc=now()-5401;
            std::fs::write(&path,serde_json::to_vec(&aged).unwrap()).unwrap();
            refused(&key,&work);
            std::fs::write(&path,serde_json::to_vec(&timer).unwrap()).unwrap();
            wake.set_timer_response_state(event,ResponseState::Attention).unwrap();
            refused(&key,&work);
            assert_eq!(wake.delivery(event).unwrap(),Some(delivery));
            assert_eq!(std::fs::read(envelope).unwrap(),bytes);
            assert!(wake.delivery(&pending.event_id).unwrap().is_none());
            assert!(wake.timer(&pending.event_id).unwrap().is_none());
            assert_eq!(WorkLedger::status(root,"alpha"),work);
        }).await;
    }

    #[cfg(windows)]
    #[test]
    fn automatic_manual_wake_waits_for_prior_timer_without_penalizing_or_retrying() {
        let (root, wake, expected) = automatic_manual_wake_tick_fixture();
        let status_path = root.join(".catdesk/web-rollovers/alpha/auto-status.json");
        let cancel = AtomicBool::new(false);
        let calls = std::cell::Cell::new(0);
        for count in 1..=2 {
            let result = retry_transient_admission(
                &cancel,
                || {
                    tick_project_mode_using(&root, "alpha", true, &|| Ok(()), |key, keep, _| {
                        keep()?;
                        assert_eq!(key, &expected);
                        calls.set(calls.get() + 1);
                        Err("SCOPED_REVIEW_PROJECT_BUSY".into())
                    })
                },
                || panic!("a pending timer never authorizes a local retry"),
            );
            assert_eq!(result.unwrap_err(), "SCOPED_REVIEW_PROJECT_BUSY");
            assert_eq!(calls.get(), count);
            let status: Value = read(&status_path).unwrap();
            assert_eq!(status["stage"], "AWAITING_QUIESCENCE");
            assert_eq!(status["reason"], "SCOPED_REVIEW_PROJECT_BUSY");
            assert!(status["lastFailure"].is_null());
            assert!(
                rollover::automatic_retry_after(&root, "alpha", expected.target_generation)
                    .unwrap()
                    .is_none()
            );
        }
        // No previous result is evidence of permission: the next fresh tick
        // can still find a fence and must persist that specific refusal.
        let refused = tick_project_mode_using(&root, "alpha", true, &|| Ok(()), |_, _, _| {
            Err("SCOPED_REVIEW_REPLAY_REFUSED".into())
        });
        assert_eq!(refused.unwrap_err(), "SCOPED_REVIEW_REPLAY_REFUSED");
        let status: Value = read(&status_path).unwrap();
        assert_eq!(status["stage"], "ATTENTION");
        assert_eq!(status["retry"]["consecutiveFailures"], 1);
        let control: runtime::Control = read(&wake.root().join("control.json")).unwrap();
        assert_eq!(control.desired, "STOPPED");
        std::fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    #[cfg(windows)]
    fn manual_timeout_frame(prior: &catdesk_wake::store::Delivery) -> Value {
        let id = &prior.event.event_id;
        json!({"action":"scoped_manual_end_turn_run", "status":"attention",
                "errorCode":"SCOPED_REVIEW_TIMEOUT", "projectId":"alpha","eventId":id,
                "targetGeneration":prior.target.generation,"targetDigest":prior.target.digest,
                "messageSha256":prior.message_digest,"deliveryPhase":"SUBMITTING",
                "receiptPresent":false,"submissionOutcome":"UNKNOWN","retryAuthorized":false,
                "nativeGrantCreatedBySender":false,"workResolved":false,
                "diagnosis":{"schemaVersion":1,"lastAdapterStage":"GENERATION_ACTIVE",
                    "elapsedMs":180100,"maximumSeconds":180,"guardCheckCalls":5,
                    "guardCheckMaxMs":2,"beforeSubmitCalls":1,"beforeSubmitMaxMs":4,
                    "timingCapped":false}})
    }

    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn automatic_manual_wake_response_requires_durable_timer_and_same_receipt() {
        for case in [
            "complete",
            "pending",
            "claim_only",
            "wrong_event",
            "cancel",
            "changed_timer",
        ] {
            crate::web_task_dispatch::tests::with_fenced_manual_wake(|root, wake, id| {
                let key = enable_fixture_manual_wake(root, wake);
                WebContextStore::open(root.join(".catdesk/web-context"))
                    .unwrap()
                    .configure_policy("alpha", crate::web_conversation_context::ContextPressurePolicy {
                        automatic_manual_wake_enabled: true,
                        automatic_observation_enabled: true,
                        ..Default::default()
                    })
                    .unwrap();
                let work = WorkLedger::status(root, "alpha");
                let prior = wake.delivery(id).unwrap().unwrap();
                let input = manual_timeout_frame(&prior);
                let stopped = std::cell::Cell::new(false);
                let calls = std::cell::Cell::new(0);
                let proof = json!({"ownedTreeExited":true,"sendAttempted":false,
                    "persistedReceipt":{"schemaVersion":1,"eventId":id,"targetGeneration":prior.target.generation,
                    "targetDigest":prior.target.digest,"messageDigest":prior.message_digest,
                    "sentUtc":now(),"evidence":"EXACT_USER_MESSAGE_APPENDED"}});
                let result = reconcile_fresh_manual_timeout(
                    root, &key, &work,
                    &|| if stopped.get() { Err("WEB_AUTO_OWNER_STOPPED".into()) } else { Ok(()) },
                    &input,
                    &|_, _, _, _, _| Ok(proof.clone()),
                    |event, _, guard| {
                        calls.set(calls.get() + 1);
                        assert_eq!(event, id);
                        guard(wake)?;
                        match case {
                            "complete" | "wrong_event" => wake.complete_timer(id)?,
                            "cancel" => {
                                stopped.set(true);
                                guard(wake)?;
                                panic!("cancel ignored")
                            }
                            "changed_timer" => {
                                wake.set_timer_response_state(id, ResponseState::Attention)?;
                                guard(wake)?;
                                panic!("changed timer ignored")
                            }
                            _ => {}
                        }
                        Ok(json!({"eventId":if case == "wrong_event" {"wrong"} else {id},"projectId":"alpha",
                            "target":prior.target,"sendAttempted":false,"observation":{"sendAttempted":false,
                            "browserStarted":true,"alreadyComplete":false,
                            "responseState":if case == "pending" {"PENDING"} else {"COMPLETE"}}}))
                    },
                ).unwrap();
                assert_eq!(calls.get(), 1);
                let expected = match case {
                    "complete" => "COMPLETE",
                    "pending" => "PENDING",
                    _ => "UNVERIFIED",
                };
                assert_eq!(result["responseState"], expected);
                assert_eq!(result["responseCompletionVerified"], case == "complete");
                assert_eq!(result["phase"], "SENT");
                assert_eq!(result["retryAuthorized"], false);
                assert_eq!(result["taskCompletionVerified"], false);
                assert_eq!(WorkLedger::status(root, "alpha"), work);
                assert!(reconcile_fresh_manual_timeout(
                    root, &key, &work, &|| Ok(()), &input,
                    &|_, _, _, _, _| panic!("second receipt read"),
                    |_, _, _| panic!("second observation"),
                ).is_none());
            }).await;
        }
    }

    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn automatic_manual_wake_generation_timeout_requires_fresh_bound_receipt() {
        crate::web_task_dispatch::tests::with_fenced_manual_wake(|root, wake, id| {
            let key = enable_fixture_manual_wake(root, wake);
            let work = WorkLedger::status(root, "alpha");
            let prior = wake.delivery(id).unwrap().unwrap();
            let timer = wake.timer(id).unwrap().unwrap();
            let frame = manual_timeout_frame(&prior);
            let policy = |manual, observe, rollover| {
                WebContextStore::open(root.join(".catdesk/web-context"))
                    .unwrap()
                    .configure_policy(
                        "alpha",
                        crate::web_conversation_context::ContextPressurePolicy {
                            automatic_manual_wake_enabled: manual,
                            automatic_observation_enabled: observe,
                            automatic_rollover_enabled: rollover,
                            ..Default::default()
                        },
                    )
                    .unwrap();
            };
            let attempt =
                |input: &Value, snapshot: &Value, reader: &super::super::ReceiptReader<'_>| {
                    reconcile_fresh_manual_timeout(
                        root,
                        &key,
                        snapshot,
                        &|| Ok(()),
                        input,
                        reader,
                        |event, record, guard| {
                            assert_eq!(event, id);
                            assert_eq!(record.event_id, work["active"]["eventId"]);
                            guard(wake)?;
                            // Real lease, target and journal. Cancel before acquiring the browser.
                            let checked = std::cell::Cell::new(false);
                            let observation = super::super::review::reobserve_guarded(
                                root,
                                "alpha",
                                event,
                                Some(AutomaticObservation::FreshManual(record, &|store| {
                                    guard(store)?;
                                    if checked.replace(true) {
                                        return Err("WEB_AUTO_OWNER_STOPPED".into());
                                    }
                                    Ok(())
                                })),
                            );
                            assert_eq!(observation.unwrap_err(), "WEB_AUTO_OWNER_STOPPED");
                            Err("WEB_AUTO_OWNER_STOPPED".into())
                        },
                    )
                };
            let never: &super::super::ReceiptReader<'_> =
                &|_, _, _, _, _| panic!("unadmitted reader");
            for (manual, observe, rollover) in [
                (true, false, false),
                (false, true, false),
                (true, false, true),
            ] {
                policy(manual, observe, rollover);
                assert!(attempt(&frame, &work, never).is_none());
            }
            policy(true, true, false);
            for (path, bad) in [
                ("/action", json!("scoped_review_run")),
                ("/projectId", json!("beta")),
                ("/targetGeneration", json!(99)),
                ("/targetDigest", json!("0".repeat(64))),
                ("/eventId", json!("another-event")),
                ("/messageSha256", json!("f".repeat(64))),
                ("/retryAuthorized", json!(true)),
                ("/diagnosis/lastAdapterStage", json!("BEFORE_SUBMIT")),
                ("/diagnosis/beforeSubmitCalls", json!(2)),
                ("/diagnosis/elapsedMs", json!(140)),
            ] {
                let mut other = frame.clone();
                *other.pointer_mut(path).unwrap() = bad;
                assert!(attempt(&other, &work, never).is_none(), "{path}");
            }
            let mut changed = work.clone();
            changed["active"]["taskAssignment"]["taskId"] = json!("another-task");
            assert!(attempt(&frame, &changed, never).is_none());
            let proof = json!({"ownedTreeExited":true,"sendAttempted":false,"persistedReceipt":{
                "schemaVersion":1,"eventId":id,"targetGeneration":prior.target.generation,
                "targetDigest":prior.target.digest,"messageDigest":prior.message_digest,
                "sentUtc":now(),"evidence":"EXACT_USER_MESSAGE_APPENDED"}});
            let mut wrong = proof.clone();
            wrong["persistedReceipt"]["messageDigest"] = json!("a".repeat(64));
            for observation in [
                Err("BROWSER_SESSION_BUSY".to_string()),
                Ok(json!({"persistedReceipt":null})),
                Ok(wrong),
            ] {
                let calls = std::cell::Cell::new(0);
                assert!(
                    attempt(&frame, &work, &|_, _, _, _, _| {
                        calls.set(calls.get() + 1);
                        observation.clone()
                    })
                    .is_none()
                );
                assert_eq!(calls.get(), 1);
            }
            assert!(
                attempt(&frame, &work, &|_, _, _, _, _| {
                    policy(true, false, false);
                    Ok(proof.clone())
                })
                .is_none()
            );
            policy(true, true, false);
            let contended = std::cell::Cell::new(false);
            assert!(
                attempt(&frame, &work, &|store, _, _, _, guard| {
                    let writer = std::fs::OpenOptions::new()
                        .read(true)
                        .write(true)
                        .open(store.root().join("transaction.lock"))
                        .unwrap();
                    writer.lock().unwrap();
                    assert_eq!(guard().unwrap_err(), "CONFIG_LOCK_BUSY");
                    contended.set(true);
                    Err("BROWSER_SESSION_BUSY".into())
                })
                .is_none()
            );
            assert!(contended.get());
            let stopped = std::cell::Cell::new(false);
            assert!(
                reconcile_fresh_manual_timeout(
                    root,
                    &key,
                    &work,
                    &|| {
                        if stopped.get() {
                            return Err("WEB_AUTO_OWNER_STOPPED".into());
                        }
                        Ok(())
                    },
                    &frame,
                    &|_, _, _, _, _| {
                        stopped.set(true);
                        Ok(proof.clone())
                    },
                    |_, _, _| panic!("cancelled before receipt"),
                )
                .is_none()
            );
            assert!(stopped.get());
            assert_eq!(wake.delivery(id).unwrap().as_ref(), Some(&prior));
            assert_eq!(wake.timer(id).unwrap().as_ref(), Some(&timer));
            let result = attempt(&frame, &work, &|store, project, target, delivery, guard| {
                assert_eq!(store.root(), wake.root());
                assert_eq!(project, "alpha");
                assert_eq!(target, &prior.target);
                assert_eq!(delivery, &prior);
                guard()?;
                Ok(proof.clone())
            })
            .unwrap();
            assert_eq!(result["originalTimeout"], frame);
            assert_eq!(result["responseState"], "UNVERIFIED");
            assert_eq!(result["phase"], "SENT");
            assert_eq!(result["retryAuthorized"], false);
            assert_eq!(result["responseCompletionVerified"], false);
            assert_eq!(result["taskCompletionVerified"], false);
            let sent = wake.delivery(id).unwrap().unwrap();
            assert_eq!(sent.phase, Phase::Sent);
            assert_eq!(json!(sent.receipt), proof["persistedReceipt"]);
            assert_eq!(wake.timer(id).unwrap().as_ref(), Some(&timer));
            assert_eq!(WorkLedger::status(root, "alpha"), work);
            assert!(attempt(&frame, &work, never).is_none());
        })
        .await;
    }

    #[cfg(windows)]
    #[test]
    fn automatic_manual_wake_tick_retains_timeout_instead_of_claiming_delivery() {
        let (root, _, _) = automatic_manual_wake_tick_fixture();
        let timeout = json!({"status":"attention","errorCode":"SCOPED_REVIEW_TIMEOUT",
            "deliveryPhase":"SUBMITTING","retryAuthorized":false});
        let result = tick_project_mode_using(&root, "alpha", true, &|| Ok(()), |_, _, _| {
            Ok(Some(timeout.clone()))
        })
        .unwrap();
        assert_eq!(result["stage"], "MANUAL_WAKE_ATTENTION");
        assert_eq!(result["result"], timeout);
        let status: Value =
            read(&root.join(".catdesk/web-rollovers/alpha/auto-status.json")).unwrap();
        assert_eq!(status["stage"], "ATTENTION");
        assert_eq!(status["reason"], "SCOPED_REVIEW_TIMEOUT");
        std::fs::remove_dir_all(root.parent().unwrap()).unwrap();
    }

    fn automatic_manual_wake_pending_fixture() -> Value {
        // Idle-selection metadata only: the production sender still validates
        // real authorization, journals and fences. This grants no authority.
        json!({"status":"DURABLE_SNAPSHOT","active":{"taskAssignment":{"synthetic":true}}})
    }

    #[test]
    fn automatic_manual_wake_legacy_is_inert_even_with_observation_enabled() {
        let (root, meter, key) = automatic_manual_wake_fixture(false);
        meter
            .configure_policy(
                "alpha",
                crate::web_conversation_context::ContextPressurePolicy {
                    automatic_observation_enabled: true,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(
            run_automatic_manual_wake_with(
                &root,
                &key,
                &|| Ok(()),
                &automatic_manual_wake_pending_fixture(),
                |_| panic!("legacy policy must not dispatch")
            )
            .unwrap(),
            None
        );
        assert!(!meter.pressure(&key).unwrap().automatic_manual_wake_enabled);
    }

    #[test]
    fn automatic_manual_wake_opt_in_delegates_once_without_requiring_global_host() {
        let (root, meter, key) = automatic_manual_wake_fixture(true);
        let count = std::cell::Cell::new(0);
        let result = run_automatic_manual_wake_with(
            &root,
            &key,
            &|| Ok(()),
            &automatic_manual_wake_pending_fixture(),
            |guard| {
                guard()?;
                count.set(count.get() + 1);
                Ok(json!({"state":"TEST_DELEGATED_NO_BROWSER"}))
            },
        )
        .unwrap();
        assert_eq!(count.get(), 1);
        assert!(result.is_some());
        assert!(!root.join(".catdesk/wake").exists());
        assert!(!meter.pressure(&key).unwrap().automatic_observation_enabled);
    }

    #[test]
    fn automatic_manual_wake_idle_and_corrupt_work_never_invent_tasks() {
        let (root, _, key) = automatic_manual_wake_fixture(true);
        for work in [
            json!({"status":"UNOBSERVED"}),
            json!({"status":"DURABLE_SNAPSHOT","active":null}),
            json!({"status":"DURABLE_SNAPSHOT","active":{"taskAssignment":null}}),
        ] {
            assert_eq!(
                run_automatic_manual_wake_with(&root, &key, &|| Ok(()), &work, |_| panic!(
                    "idle work must not dispatch"
                ))
                .unwrap(),
                None
            );
        }
        assert_eq!(
            run_automatic_manual_wake_with(
                &root,
                &key,
                &|| Ok(()),
                &json!({"status":"UNAVAILABLE"}),
                |_| panic!("invalid work must not dispatch")
            )
            .unwrap_err(),
            "WEB_AUTO_WORK_INTENT_UNAVAILABLE"
        );
    }

    #[test]
    fn automatic_manual_wake_current_target_and_project_are_required() {
        let (root, meter, key) = automatic_manual_wake_fixture(true);
        for other in [
            ConversationKey {
                target_generation: 2,
                ..key.clone()
            },
            ConversationKey {
                conversation_url: "https://chatgpt.com/c/other".into(),
                ..key.clone()
            },
            ConversationKey {
                project_id: "beta".into(),
                ..key.clone()
            },
        ] {
            assert_eq!(
                run_automatic_manual_wake_with(
                    &root,
                    &other,
                    &|| Ok(()),
                    &automatic_manual_wake_pending_fixture(),
                    |_| panic!("wrong target must not dispatch")
                )
                .unwrap(),
                None
            );
        }
        let outcome = run_automatic_manual_wake_with(
            &root,
            &key,
            &|| Ok(()),
            &automatic_manual_wake_pending_fixture(),
            |guard| {
                meter.bind_observed_target(
                    ConversationKey {
                        target_generation: 2,
                        conversation_url: "https://chatgpt.com/c/next".into(),
                        ..key.clone()
                    },
                    Some(&key),
                )?;
                guard()?;
                panic!("target drift must stop before native input")
            },
        );
        assert_eq!(outcome.unwrap_err(), "WEB_AUTO_MANUAL_WAKE_DISABLED");
    }

    #[test]
    fn automatic_manual_wake_revocation_is_checked_at_sender_boundary() {
        let (root, meter, key) = automatic_manual_wake_fixture(true);
        let result = run_automatic_manual_wake_with(
            &root,
            &key,
            &|| Ok(()),
            &automatic_manual_wake_pending_fixture(),
            |guard| {
                meter.configure_policy("alpha", Default::default())?;
                guard()?;
                panic!("revoked policy must stop before native input")
            },
        );
        assert_eq!(result.unwrap_err(), "WEB_AUTO_MANUAL_WAKE_DISABLED");
    }

    #[test]
    fn automatic_manual_wake_stopped_owner_cannot_start_or_continue_sender() {
        let (root, _, key) = automatic_manual_wake_fixture(true);
        let cancel = AtomicBool::new(true);
        let keep = || require_scheduler_running(&cancel);
        assert_eq!(
            run_automatic_manual_wake_with(
                &root,
                &key,
                &keep,
                &automatic_manual_wake_pending_fixture(),
                |_| panic!("stopped owner must not dispatch")
            )
            .unwrap_err(),
            "WEB_AUTO_OWNER_STOPPED"
        );
        cancel.store(false, Ordering::Release);
        let result = run_automatic_manual_wake_with(
            &root,
            &key,
            &keep,
            &automatic_manual_wake_pending_fixture(),
            |guard| {
                cancel.store(true, Ordering::Release);
                guard()?;
                panic!("cancelled owner must stop before native input")
            },
        );
        assert_eq!(result.unwrap_err(), "WEB_AUTO_OWNER_STOPPED");
    }

    #[test]
    fn automatic_manual_wake_unknown_is_not_retried_and_sibling_can_progress() {
        let (root, meter, key) = automatic_manual_wake_fixture(true);
        let beta = ConversationKey {
            project_id: "beta".into(),
            conversation_url: "https://chatgpt.com/c/beta".into(),
            ..key.clone()
        };
        meter.bind_observed_target(beta.clone(), None).unwrap();
        meter
            .configure_policy(
                "beta",
                crate::web_conversation_context::ContextPressurePolicy {
                    automatic_manual_wake_enabled: true,
                    ..Default::default()
                },
            )
            .unwrap();
        for reason in [
            "WEB_TASK_MANUAL_WAKE_DELIVERY_HELD",
            "WEB_TASK_OUTCOME_UNKNOWN_NO_REPLAY",
            "WEB_TASK_GRANT_INVALID",
        ] {
            let count = std::cell::Cell::new(0);
            let result = run_automatic_manual_wake_with(
                &root,
                &key,
                &|| Ok(()),
                &automatic_manual_wake_pending_fixture(),
                |guard| {
                    guard()?;
                    count.set(count.get() + 1);
                    Err(reason.into())
                },
            );
            assert_eq!(result.unwrap_err(), reason);
            assert_eq!(count.get(), 1);
        }
        assert_eq!(
            run_automatic_manual_wake_with(
                &root,
                &key,
                &|| Ok(()),
                &automatic_manual_wake_pending_fixture(),
                |_| Err("WEB_TASK_MANUAL_WAKE_NO_PENDING_INTENT".into())
            )
            .unwrap(),
            None
        );
        assert!(
            run_automatic_manual_wake_with(
                &root,
                &beta,
                &|| Ok(()),
                &automatic_manual_wake_pending_fixture(),
                |guard| {
                    guard()?;
                    Ok(json!({"state":"TEST_SIBLING_PROGRESS_NO_BROWSER"}))
                }
            )
            .unwrap()
            .is_some()
        );
    }

    fn lifecycle_fixture() -> SharedState {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("web-owner-{}", uuid::Uuid::new_v4()));
        let mut app = crate::state::AppState::new_isolated_fixture(
            0,
            root.display().to_string(),
            root.join("config.toml"),
        )
        .unwrap();
        app.server_running = true;
        Arc::new(tokio::sync::Mutex::new(app))
    }

    async fn owner_after_start(
        state: &SharedState,
        previous: Option<&Arc<AtomicBool>>,
    ) -> Arc<AtomicBool> {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Some(owner) = state.lock().await.web_auto_cancel.clone()
                    && previous.is_none_or(|old| !Arc::ptr_eq(old, &owner))
                {
                    return owner;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("scheduler owner registration")
    }

    #[tokio::test]
    async fn stopped_or_replaced_scheduler_never_revives_after_restart() {
        let state = lifecycle_fixture();
        start_scheduler(state.clone());
        let first = owner_after_start(&state, None).await;
        start_scheduler(state.clone());
        let second = owner_after_start(&state, Some(&first)).await;
        assert!(require_scheduler_running(&first).is_err());
        assert!(require_scheduler_running(&second).is_ok());
        tokio::time::timeout(
            Duration::from_secs(2),
            super::super::stop_auto_scheduler(state.clone()),
        )
        .await
        .unwrap();
        assert!(require_scheduler_running(&second).is_err());
        assert!(state.lock().await.web_auto_tasks.is_empty());
        state.lock().await.server_running = true;
        start_scheduler(state.clone());
        let third = owner_after_start(&state, None).await;
        assert!(!Arc::ptr_eq(&second, &third));
        assert!(require_scheduler_running(&second).is_err());
        super::super::stop_auto_scheduler(state).await;
        assert!(require_scheduler_running(&third).is_err());
    }

    #[tokio::test]
    async fn finished_listener_retires_owner_without_waiting_for_next_browser_tick() {
        let state = lifecycle_fixture();
        let (finish, wait) = tokio::sync::oneshot::channel::<()>();
        state.lock().await.server_handle = Some(tokio::spawn(async move {
            let _ = wait.await;
        }));
        start_scheduler(state.clone());
        let owner = owner_after_start(&state, None).await;
        finish.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while require_scheduler_running(&owner).is_ok() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(
            !state.lock().await.server_running,
            "finished listener must also correct the stale UI flag"
        );
        super::super::stop_auto_scheduler(state).await;
    }

    #[tokio::test]
    async fn listener_that_exits_during_startup_never_registers_a_scheduler() {
        let state = lifecycle_fixture();
        let listener = tokio::spawn(async {});
        while !listener.is_finished() {
            tokio::task::yield_now().await;
        }
        state.lock().await.server_handle = Some(listener);
        start_scheduler(state.clone());
        tokio::time::timeout(Duration::from_secs(2), async {
            while state.lock().await.server_running {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let app = state.lock().await;
        assert!(app.web_auto_cancel.is_none());
        assert!(app.web_auto_tasks.is_empty());
    }

    #[tokio::test]
    async fn shutdown_drains_every_owned_blocking_task() {
        let cancel = Arc::new(AtomicBool::new(false));
        let completed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut active = BTreeMap::new();
        for project in ["alpha", "beta"] {
            let cancelled = cancel.clone();
            let finished = completed.clone();
            active.insert(
                project.into(),
                tokio::task::spawn_blocking(move || {
                    let _ = wait_for_browser_retry(&cancelled);
                    finished.fetch_add(1, Ordering::Release);
                }),
            );
        }
        tokio::time::timeout(Duration::from_secs(2), drain_project_tasks(&cancel, active))
            .await
            .unwrap();
        assert_eq!(completed.load(Ordering::Acquire), 2);
    }

    #[test]
    fn cancelled_background_owner_refuses_before_filesystem_or_browser_work() {
        let root =
            std::env::temp_dir().join(format!("web-cancel-no-create-{}", uuid::Uuid::new_v4()));
        assert_eq!(
            tick_background_project(&root, "alpha", &AtomicBool::new(true)).unwrap_err(),
            "WEB_AUTO_OWNER_STOPPED"
        );
        assert!(!root.exists());
    }

    #[test]
    fn scheduler_keeps_other_projects_startable_when_one_is_busy() {
        let projects = vec!["alpha".into(), "beta".into(), "gamma".into()];
        let active = BTreeSet::from(["alpha".into()]);
        assert_eq!(
            startable_projects(&projects, &active, 2, 0),
            vec!["beta", "gamma"]
        );
        assert_eq!(startable_projects(&projects, &active, 1, 2), vec!["gamma"]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn online_meter_contention_does_not_strand_workers_or_request_handoff() {
        use crate::web_conversation_context::{
            ContextPressurePolicy, Observation, VisibleSourceKind,
        };
        let root =
            std::env::temp_dir().join(format!("web-auto-meter-drain-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let meter_root = root.join(".catdesk/web-context");
        let meter = WebContextStore::open(&meter_root).unwrap();
        let key = ConversationKey {
            project_id: "alpha".into(),
            conversation_url: "https://chatgpt.com/c/alpha".into(),
            target_generation: 1,
        };
        meter.bind_observed_target(key.clone(), None).unwrap();
        meter
            .configure_policy(
                "alpha",
                ContextPressurePolicy {
                    configured_budget_tokens: 10,
                    safety_headroom_tokens: 8,
                    unknown_source_reserve_tokens: 0,
                    automatic_observation_enabled: true,
                    automatic_rollover_enabled: true,
                    incomplete_history_rollover: false,
                    ..Default::default()
                },
            )
            .unwrap();
        meter
            .record_observation(
                &key,
                Observation {
                    event_id: "growth",
                    revision: 1,
                    dedup_key: "growth",
                    source_kind: VisibleSourceKind::UserMessage,
                    visible_text: Some("visible context ".repeat(20).as_str()),
                    observed_at_unix: 1,
                },
            )
            .unwrap();
        let before = meter.project_history("alpha").unwrap();
        let held = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(meter_root.join("ledger.lock"))
            .unwrap();
        held.lock().unwrap();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release = std::thread::spawn(move || {
            let _ = release_rx.recv_timeout(Duration::from_secs(10));
            drop(held);
        });
        let cancel = Arc::new(AtomicBool::new(false));
        let requested = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (outcome_tx, mut outcome_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut active = BTreeMap::new();
        let mut started = Vec::new();
        for policy_check in [true, false] {
            let workspace = root.clone();
            let key = key.clone();
            let requested = requested.clone();
            let outcome_tx = outcome_tx.clone();
            let (started_tx, started_rx) = tokio::sync::oneshot::channel();
            started.push(started_rx);
            active.insert(
                if policy_check { "alpha" } else { "beta" }.into(),
                tokio::task::spawn_blocking(move || {
                    let _ = started_tx.send(());
                    let result = if policy_check {
                        background_observation_enabled(&workspace, &key).map(|_| ())
                    } else {
                        after_observation(&workspace, &key, json!({}), |_| {
                            requested.fetch_add(1, Ordering::Release);
                            Ok(("HANDOFF_REQUESTED", json!({})))
                        })
                        .map(|_| ())
                    };
                    let _ = outcome_tx.send(result);
                }),
            );
        }
        for ready in started {
            tokio::time::timeout(Duration::from_secs(2), ready)
                .await
                .unwrap()
                .unwrap();
        }
        assert_eq!(
            startable_projects(
                &["alpha".into(), "beta".into(), "gamma".into()],
                &active.keys().cloned().collect(),
                1,
                0
            ),
            vec!["gamma"]
        );
        rollover::record_auto_status(
            &root,
            "alpha",
            error_stage("WEB_CONTEXT_BUSY"),
            Some(1),
            Some("WEB_CONTEXT_BUSY"),
        )
        .unwrap();
        let waiting: Value = serde_json::from_slice(
            &std::fs::read(root.join(".catdesk/web-rollovers/alpha/auto-status.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(waiting["stage"], "AWAITING_CONTEXT");
        assert_eq!(waiting["reason"], "WEB_CONTEXT_BUSY");
        assert!(waiting["lastFailure"].is_null());
        let drain_cancel = cancel.clone();
        let mut drain = tokio::spawn(async move {
            drain_project_tasks(&drain_cancel, active).await;
        });
        let completed_while_locked = tokio::time::timeout(Duration::from_secs(2), &mut drain).await;
        let released_before_timeout = release_tx.send(()).is_ok();
        release.join().unwrap();
        if completed_while_locked.is_err() {
            drain.await.unwrap();
        }
        assert!(
            completed_while_locked.is_ok(),
            "stop/drain waited on the metadata writer"
        );
        assert!(released_before_timeout);
        for _ in 0..2 {
            assert_eq!(
                outcome_rx.recv().await.unwrap().unwrap_err(),
                "WEB_CONTEXT_BUSY"
            );
        }
        assert!(cancel.load(Ordering::Acquire));
        assert_eq!(requested.load(Ordering::Acquire), 0);
        assert_eq!(meter.project_history("alpha").unwrap(), before);
        // The central status reader must preserve the durable worker wait,
        // not turn a normal metadata contention into an unknown stage.
        let central = super::super::registry_rollover_status(&root, "alpha");
        assert_eq!(central["automation"]["stage"], "AWAITING_CONTEXT");
        assert_eq!(central["automation"]["reason"], "WEB_CONTEXT_BUSY");
        assert!(central["automation"]["lastFailure"].is_null());
        assert!(background_observation_enabled(&root, &key).unwrap());
        assert_eq!(
            after_observation(&root, &key, json!({}), |_| Ok((
                "HANDOFF_REQUESTED",
                json!({})
            )))
            .unwrap()
            .0,
            "HANDOFF_REQUESTED"
        );
        let cleanup = root.canonicalize().unwrap();
        assert_eq!(
            cleanup.parent(),
            Some(std::env::temp_dir().canonicalize().unwrap().as_path())
        );
        assert!(
            cleanup
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("web-auto-meter-drain-")
        );
        std::fs::remove_dir_all(cleanup).unwrap();
    }

    #[test]
    fn opted_out_policy_still_allows_observation_but_not_request() {
        use crate::web_conversation_context::{
            ContextPressurePolicy, Observation, VisibleSourceKind,
        };
        let root = std::env::temp_dir().join(format!("web-auto-opt-out-{}", uuid::Uuid::new_v4()));
        let meter = WebContextStore::open(&root).unwrap();
        let key = ConversationKey {
            project_id: "alpha".into(),
            conversation_url: "https://chatgpt.com/c/alpha-old".into(),
            target_generation: 1,
        };
        meter.bind_observed_target(key.clone(), None).unwrap();
        let mut policy = ContextPressurePolicy {
            configured_budget_tokens: 100,
            safety_headroom_tokens: 40,
            unknown_source_reserve_tokens: 8,
            ..Default::default()
        };
        meter.configure_policy("alpha", policy.clone()).unwrap();
        let text = "observed context ".repeat(100);
        meter
            .record_observation(
                &key,
                Observation {
                    event_id: "growth",
                    revision: 1,
                    dedup_key: "growth",
                    source_kind: VisibleSourceKind::UserMessage,
                    visible_text: Some(&text),
                    observed_at_unix: 100,
                },
            )
            .unwrap();
        let observed = json!({"recordedMessages":1});
        let result = after_observation_with(&meter, &key, observed.clone(), |_| {
            panic!("opted-out request")
        })
        .unwrap();
        assert_eq!(result, ("OBSERVED", observed));
        assert!(meter.pressure(&key).unwrap().near_capacity);
        policy.automatic_rollover_enabled = true;
        meter.configure_policy("alpha", policy).unwrap();
        let mut requests = 0;
        assert_eq!(
            after_observation_with(&meter, &key, json!({}), |_| {
                requests += 1;
                Ok(("HANDOFF_REQUESTED", json!({})))
            })
            .unwrap()
            .0,
            "HANDOFF_REQUESTED"
        );
        assert_eq!(requests, 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn spent_history_guard_skips_handoff_while_other_projects_and_pressure_progress() {
        use crate::web_conversation_context::{
            BrowserCoverageObservation, ContextPressurePolicy, Observation, VisibleSourceKind,
        };
        let root =
            std::env::temp_dir().join(format!("web-auto-spent-guard-{}", uuid::Uuid::new_v4()));
        let meter = WebContextStore::open(&root).unwrap();
        let mut keys = Vec::new();
        for project in ["alpha", "beta", "gamma"] {
            let key = ConversationKey {
                project_id: project.into(),
                conversation_url: format!("https://chatgpt.com/c/{project}-old"),
                target_generation: 1,
            };
            meter.bind_observed_target(key.clone(), None).unwrap();
            meter
                .configure_policy(
                    project,
                    ContextPressurePolicy {
                        configured_budget_tokens: 100,
                        safety_headroom_tokens: 40,
                        unknown_source_reserve_tokens: 8,
                        automatic_rollover_enabled: true,
                        incomplete_history_rollover: true,
                        ..Default::default()
                    },
                )
                .unwrap();
            meter
                .record_browser_coverage(
                    &key,
                    BrowserCoverageObservation {
                        observed_at_unix: 1,
                        initial_history_gap: true,
                        identity_gap: false,
                        text_gap: false,
                        overflow_gap: false,
                    },
                )
                .unwrap();
            keys.push(key);
        }
        let first = meter
            .request_rollover_if_due(&keys[0], &keys[0].target_sha256(), "alpha-task", true, 100)
            .unwrap()
            .unwrap();
        assert_eq!(first.trigger_reason, "INCOMPLETE_HISTORY_GUARD");
        let replacement = ConversationKey {
            project_id: "alpha".into(),
            conversation_url: "https://chatgpt.com/c/alpha-new".into(),
            target_generation: 2,
        };
        meter
            .bind_observed_target(replacement.clone(), Some(&keys[0]))
            .unwrap();
        meter
            .record_browser_coverage(
                &replacement,
                BrowserCoverageObservation {
                    observed_at_unix: 1,
                    initial_history_gap: true,
                    identity_gap: false,
                    text_gap: false,
                    overflow_gap: false,
                },
            )
            .unwrap();
        let observed = json!({"projectId":"alpha","recordedMessages":0});
        for key in [&keys[0], &replacement] {
            assert_eq!(
                after_observation_with(&meter, key, observed.clone(), |_| panic!(
                    "stale or spent guard must not prepare a handoff"
                ))
                .unwrap(),
                ("OBSERVED", observed.clone())
            );
        }
        let mut requested = Vec::new();
        for key in &keys[1..] {
            after_observation_with(&meter, key, json!({}), |pressure| {
                requested.push(pressure.key.project_id.clone());
                Ok(("HANDOFF_REQUESTED", json!({})))
            })
            .unwrap();
        }
        assert_eq!(requested, ["beta", "gamma"]);
        let text = "observed growth ".repeat(100);
        meter
            .record_observation(
                &replacement,
                Observation {
                    event_id: "growth",
                    revision: 1,
                    dedup_key: "growth",
                    source_kind: VisibleSourceKind::UserMessage,
                    visible_text: Some(&text),
                    observed_at_unix: 101,
                },
            )
            .unwrap();
        after_observation_with(&meter, &replacement, json!({}), |pressure| {
            assert!(pressure.near_capacity);
            requested.push(pressure.key.project_id.clone());
            Ok(("HANDOFF_REQUESTED", json!({})))
        })
        .unwrap();
        assert_eq!(requested, ["beta", "gamma", "alpha"]);
        assert!(
            meter
                .pressure(&replacement)
                .unwrap()
                .rollover_intent
                .is_none(),
            "readiness did not create an intent"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn stopped_wake_never_enters_browser_step() {
        let root = std::env::temp_dir().join(format!("web-auto-stopped-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let wake = Store::open_scoped_for_test(&root.join("wake"), &root).unwrap();
        wake.initialize().unwrap();
        let source = wake
            .set_target("alpha", 0, "https://chatgpt.com/c/old")
            .unwrap();
        runtime::control(&wake, "STOPPED").unwrap();
        let state = running_wake_state(&wake, "alpha", &source).unwrap();
        assert_eq!(state, "WAKE_STOPPED");
        let result = gated_browser_step(state, || -> Result<(&'static str, Value), String> {
            panic!("stopped host must never call the browser action")
        })
        .unwrap();
        assert_eq!(result.0, "WAKE_STOPPED");
        assert_eq!(result.1["browserAction"], "NONE");
    }

    #[test]
    fn stop_after_handoff_collection_refuses_automatic_execute() {
        let root =
            std::env::temp_dir().join(format!("web-auto-collected-stop-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let wake = Store::open_scoped_for_test(&root.join("wake"), &root).unwrap();
        wake.initialize().unwrap();
        let source = wake
            .set_target("alpha", 0, "https://chatgpt.com/c/old")
            .unwrap();
        runtime::control(&wake, "STOPPED").unwrap();
        let (stage, result) = execute_after_live_recheck_with(&wake, "alpha", &source, || {
            panic!("STOPPED after collection must not invoke rollover execution")
        })
        .unwrap();
        assert_eq!(stage, "WAKE_STOPPED");
        assert_eq!(result["browserAction"], "NONE");
    }

    #[test]
    fn retained_attention_defers_background_io_without_blocking_siblings_or_manual_retry() {
        use std::cell::Cell;
        let root = std::env::temp_dir().join(format!("web-auto-retry-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        rollover::record_auto_status(&root, "alpha", "ATTENTION", Some(7), Some("EXISTING_DRAFT"))
            .unwrap();
        let path = root.join(".catdesk/web-rollovers/alpha/auto-status.json");
        let bytes = std::fs::read(&path).unwrap();
        let deadline = rollover::automatic_retry_after(&root, "alpha", 7)
            .unwrap()
            .unwrap();
        let result = run_after_retry_gate("alpha", Some(deadline), deadline - 1, || {
            panic!("a deferred background project must not enter browser or status mutation")
        })
        .unwrap();
        assert_eq!(result["stage"], "RETRY_DEFERRED");
        assert_eq!(result["browserAction"], "NONE");
        assert_eq!(result["nextAttemptUtc"], deadline);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        let calls = Cell::new(0);
        for (project, gate, observed) in [
            (
                "beta",
                rollover::automatic_retry_after(&root, "beta", 7).unwrap(),
                deadline - 1,
            ),
            ("alpha", None, deadline - 1), // Explicit ticks bypass automatic pacing.
            (
                "alpha",
                rollover::automatic_retry_after(&root, "alpha", 8).unwrap(),
                deadline - 1,
            ),
            ("alpha", Some(deadline), deadline),
        ] {
            run_after_retry_gate(project, gate, observed, || {
                calls.set(calls.get() + 1);
                Ok(json!({"admitted":true}))
            })
            .unwrap();
        }
        assert_eq!(calls.get(), 4);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn target_transaction_contention_retries_without_retrying_invalid_authority() {
        use std::cell::Cell;
        let cancel = AtomicBool::new(false);
        let calls = Cell::new(0);
        let waits = Cell::new(0);
        let result = retry_transient_admission(
            &cancel,
            || {
                calls.set(calls.get() + 1);
                if calls.get() == 1 {
                    Err("WEB_TARGET_WAKE_CONFIG_BUSY".into())
                } else {
                    Ok(json!({"paired":true}))
                }
            },
            || {
                waits.set(waits.get() + 1);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(result["paired"], true);
        assert_eq!((calls.get(), waits.get()), (2, 1));
        calls.set(0);
        assert_eq!(
            retry_transient_admission(
                &cancel,
                || {
                    calls.set(calls.get() + 1);
                    Err("WEB_TARGET_WAKE_CONFIG_BUSY".into())
                },
                || Ok(())
            )
            .unwrap_err(),
            "WEB_TARGET_WAKE_CONFIG_BUSY"
        );
        assert_eq!(calls.get(), 3);
        for reason in [
            "WEB_TARGET_WAKE_CONFIG_UNAVAILABLE",
            "WEB_TARGET_PAIRING_CHANGED",
        ] {
            assert_eq!(
                retry_transient_admission(
                    &cancel,
                    || Err(reason.into()),
                    || panic!("invalid or unavailable authority must not be retried locally")
                )
                .unwrap_err(),
                reason
            );
        }
    }

    #[test]
    fn busy_shared_browser_is_retryable_per_project() {
        use std::cell::Cell;
        let cancel = AtomicBool::new(false);
        let calls = Cell::new(0);
        let waits = Cell::new(0);
        let result = retry_transient_admission(
            &cancel,
            || {
                calls.set(calls.get() + 1);
                if calls.get() < 3 {
                    Err("BROWSER_SESSION_BUSY".into())
                } else {
                    Ok(json!({"observed":true}))
                }
            },
            || {
                waits.set(waits.get() + 1);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(result["observed"], true);
        assert_eq!((calls.get(), waits.get()), (3, 2));
        calls.set(0);
        assert_eq!(
            retry_transient_admission(
                &cancel,
                || {
                    calls.set(calls.get() + 1);
                    Err("BROWSER_SESSION_BUSY".into())
                },
                || Ok(())
            )
            .unwrap_err(),
            "BROWSER_SESSION_BUSY"
        );
        assert_eq!(calls.get(), 3);
        for reason in ["WEB_CONTEXT_BUSY", "COOPERATIVE_HOST_PROTOCOL_REQUIRED"] {
            assert_eq!(
                retry_transient_admission(
                    &cancel,
                    || Err(reason.into()),
                    || panic!("only local browser contention is retried")
                )
                .unwrap_err(),
                reason
            );
        }
        calls.set(0);
        assert_eq!(
            retry_transient_admission(
                &cancel,
                || {
                    calls.set(calls.get() + 1);
                    Err("BROWSER_SESSION_BUSY".into())
                },
                || {
                    cancel.store(true, Ordering::Release);
                    Ok(())
                }
            )
            .unwrap_err(),
            "WEB_AUTO_OWNER_STOPPED"
        );
        assert_eq!(calls.get(), 1);
        assert_eq!(error_stage("WAKE_STOPPED"), "WAKE_STOPPED");
        assert_eq!(error_stage("WAKE_TARGET_CHANGED"), "WAKE_TARGET_CHANGED");
        assert_eq!(error_stage("BROWSER_SESSION_BUSY"), "AWAITING_BROWSER");
        assert_eq!(error_stage("WEB_CONTEXT_BUSY"), "AWAITING_CONTEXT");
        assert_eq!(
            error_stage("WEB_TARGET_WAKE_CONFIG_BUSY"),
            "AWAITING_TARGET"
        );
        assert_eq!(
            error_stage("BOOTSTRAP_SOURCE_QUEUE_PENDING"),
            "AWAITING_QUIESCENCE"
        );
        assert_eq!(
            error_stage("COOPERATIVE_HOST_PROTOCOL_REQUIRED"),
            "ATTENTION"
        );
    }

    #[test]
    fn background_observation_requires_explicit_project_policy() {
        let root = std::env::temp_dir().join(format!("web-auto-policy-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let key = ConversationKey {
            project_id: "alpha".into(),
            conversation_url: "https://chatgpt.com/c/old".into(),
            target_generation: 1,
        };
        assert!(!background_observation_enabled(&root, &key).unwrap());
        let meter = WebContextStore::open(root.join(".catdesk/web-context")).unwrap();
        meter.bind_observed_target(key.clone(), None).unwrap();
        assert!(!background_observation_enabled(&root, &key).unwrap());
        let policy = crate::web_conversation_context::ContextPressurePolicy {
            automatic_observation_enabled: true,
            ..Default::default()
        };
        meter.configure_policy("alpha", policy).unwrap();
        assert!(background_observation_enabled(&root, &key).unwrap());
    }

    #[test]
    fn completed_task_anchor_isolates_invalid_sibling_timer() {
        let root =
            std::env::temp_dir().join(format!("web-auto-timer-isolation-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let wake = Store::open_scoped_for_test(&root.join("wake"), &root).unwrap();
        wake.initialize().unwrap();
        let alpha = wake
            .set_target("alpha", 0, "https://chatgpt.com/c/alpha")
            .unwrap();
        let beta = wake
            .set_target("beta", 0, "https://chatgpt.com/c/beta")
            .unwrap();
        let lease = wake.host_lock().unwrap();
        for (id, project, target) in [
            ("alpha-task", "alpha", &alpha),
            ("beta-task", "beta", &beta),
        ] {
            let event = wake
                .produce(id, project, "review_ready", "review work")
                .unwrap();
            wake.claim(&event, &lease).unwrap();
            wake.transition(id, lease.owner(), Phase::Submitting, None, None)
                .unwrap();
            let receipt = Receipt {
                schema_version: 1,
                event_id: id.into(),
                target_generation: target.generation,
                target_digest: target.digest.clone(),
                message_digest: digest(&event.message),
                sent_utc: catdesk_wake::store::now(),
                evidence: "EXACT_USER_MESSAGE_APPENDED".into(),
            };
            wake.record_exact_receipt_timer(id, &receipt).unwrap();
            wake.transition(id, lease.owner(), Phase::Sent, Some(receipt), None)
                .unwrap();
            wake.complete_timer(id).unwrap();
        }
        let beta_path = wake.root().join("turns/beta-task.json");
        let mut timer: catdesk_wake::store::TurnTimer = read(&beta_path).unwrap();
        timer.completed_utc = Some(timer.started_utc - 1);
        catdesk_wake::store::atomic(&beta_path, &timer).unwrap();
        assert!(
            wake.timers().is_err(),
            "global diagnostics must still report damaged state"
        );
        assert!(runtime::status(&wake).is_err());
        let scoped = runtime::status_for_project(&wake, "alpha").unwrap();
        assert_eq!(scoped.turn_timers.len(), 1);
        assert_eq!(scoped.turn_timers[0].event_id, "alpha-task");
        assert!(runtime::status_for_project(&wake, "beta").is_err());
        assert_eq!(
            completed_task_anchor(&wake, "alpha", &alpha).unwrap(),
            Some("alpha-task".into())
        );
        assert!(
            completed_task_anchor(&wake, "beta", &beta).is_err(),
            "the affected project must retain its error"
        );
    }

    #[test]
    fn web_work_pending_overrides_older_completed_anchor_and_completed_work_wins() {
        let root = std::env::temp_dir().join(format!("web-auto-anchor-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let wake = Store::open_scoped_for_test(&root.join("wake"), &root).unwrap();
        wake.initialize().unwrap();
        let source = wake
            .set_target("alpha", 0, "https://chatgpt.com/c/old")
            .unwrap();
        let lease = wake.host_lock().unwrap();
        for id in ["task-review", "web-continue-lineage"] {
            let event = wake
                .produce(id, "alpha", "review_ready", "review work")
                .unwrap();
            let delivery = wake.claim(&event, &lease).unwrap();
            wake.transition(id, lease.owner(), Phase::Submitting, None, None)
                .unwrap();
            let receipt = Receipt {
                schema_version: 1,
                event_id: id.into(),
                target_generation: source.generation,
                target_digest: source.digest.clone(),
                message_digest: digest(&event.message),
                sent_utc: catdesk_wake::store::now(),
                evidence: "EXACT_USER_MESSAGE_APPENDED".into(),
            };
            wake.record_exact_receipt_timer(id, &receipt).unwrap();
            wake.transition(
                id,
                delivery.owner.as_str(),
                Phase::Sent,
                Some(receipt),
                None,
            )
            .unwrap();
            wake.complete_timer(id).unwrap();
        }
        assert_eq!(
            completed_task_anchor(&wake, "alpha", &source).unwrap(),
            Some("task-review".into())
        );
        assert_eq!(completed_task_anchor(&wake, "beta", &source).unwrap(), None);
        std::fs::create_dir(root.join(".catdesk")).unwrap();
        let key = ConversationKey {
            project_id: "alpha".into(),
            conversation_url: source.url.clone(),
            target_generation: source.generation,
        };
        let meter = WebContextStore::open(root.join(".catdesk/web-context")).unwrap();
        meter.bind_observed_target(key.clone(), None).unwrap();
        let pressure = meter.pressure(&key).unwrap();
        assert_eq!(
            source_task_anchor(&root, &wake, "alpha", &source, &key, &pressure).unwrap(),
            Some("task-review".into())
        );

        let request_id = "central-task";
        let event_id = format!("web-work-{}", digest("alpha\0central-task"));
        let message = "Continue the registered project task";
        let ledger = WorkLedger::open(&root, "alpha").unwrap();
        ledger
            .prepare(request_id, &event_id, &digest(message), &source)
            .unwrap();
        let event = wake
            .produce_expected(
                &event_id,
                "alpha",
                "engineering_attention",
                message,
                &source,
            )
            .unwrap();
        assert_eq!(
            source_task_anchor(&root, &wake, "alpha", &source, &key, &pressure).unwrap(),
            None,
            "pending Web work must not inherit an older completed task anchor"
        );
        let delivery = wake.claim(&event, &lease).unwrap();
        wake.transition(&event_id, lease.owner(), Phase::Submitting, None, None)
            .unwrap();
        let receipt = Receipt {
            schema_version: 1,
            event_id: event_id.clone(),
            target_generation: source.generation,
            target_digest: source.digest.clone(),
            message_digest: digest(message),
            sent_utc: catdesk_wake::store::now(),
            evidence: "EXACT_USER_MESSAGE_APPENDED".into(),
        };
        wake.record_exact_receipt_timer(&event_id, &receipt)
            .unwrap();
        wake.transition(
            &event_id,
            delivery.owner.as_str(),
            Phase::Sent,
            Some(receipt),
            None,
        )
        .unwrap();
        wake.complete_timer(&event_id).unwrap();
        assert_eq!(
            source_task_anchor(&root, &wake, "alpha", &source, &key, &pressure).unwrap(),
            Some(event_id),
            "the active completed work request must replace older anchors"
        );
    }
}
