//! Central ChatGPT work requests use the existing durable, paired Wake queue.
//! Publication neither claims a native writer nor proves task completion.

use crate::{
    delegated::autonomy_projects::{
        AutonomousProjectRegistryStoreV1, PreparedProjectScopeV1,
        resolve_registered_project_from_control_root,
    },
    mcp, wake_protocol_client,
    web_work_state::{WorkLedger, execution_lane},
};
use catdesk_wake::{protocol, store::now};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

#[path = "web_review_work.rs"]
mod review;
pub(crate) use review::action as review_action;
#[cfg(all(test, windows))]
pub(crate) use review::review_fixture;
pub(crate) use review::route_preflight as review_route_preflight;
#[path = "web_work_delivery.rs"]
mod delivery;
pub(crate) use delivery::deliver;
pub(crate) use delivery::inspect as inspect_delivery;
pub(crate) use delivery::reconcile as reconcile_delivery;
pub(crate) use delivery::response as observe_response;
pub(crate) use delivery::retry_pre_submit;
pub(crate) use delivery::retry_pre_submit_with_timeout;
#[path = "web_work_manual_delivery.rs"]
mod manual_delivery;
pub(crate) use manual_delivery::deliver as deliver_manual_wake;
pub(crate) use manual_delivery::deliver_next as deliver_next_manual_wake;
pub(crate) use manual_delivery::deliver_next_guarded as deliver_next_manual_wake_guarded;
#[cfg(all(test, windows))]
pub(crate) use manual_delivery::fixture_manual_submission_fence;
pub(crate) use manual_delivery::retire_expired as retire_expired_manual_wake;
pub(crate) use manual_delivery::retry_startup as retry_manual_wake_startup;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AssignmentRequest {
    project_id: String,
    request_id: String,
    source_event_id: String,
    expected_target_generation: u64,
    expected_target_sha256: String,
    assignment_sha256: String,
}

impl AssignmentRequest {
    fn parse(args: Value) -> Result<Self, String> {
        let request: Self =
            serde_json::from_value(args).map_err(|_| "WEB_WORK_ARGUMENTS_INVALID")?;
        WorkRequest::parse(
            json!({"projectId":request.project_id,"requestId":request.request_id,
            "expectedTargetGeneration":request.expected_target_generation,
            "expectedTargetSha256":request.expected_target_sha256,"taskText":"Assignment admission"}),
        )?;
        if request.source_event_id
            != format!(
                "web-work-{}",
                protocol::digest(&format!("{}\0{}", request.project_id, request.request_id))
            )
            || request.assignment_sha256.len() != 64
            || !request
                .assignment_sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err("WEB_WORK_ARGUMENTS_INVALID".into());
        }
        Ok(request)
    }
}

/// Operator-only association of an explicitly opted-in, exact local assignment.
/// This neither publishes work nor starts its endpoint or isolated writer turn.
pub(crate) fn associate(
    workspace: &Path,
    args: Value,
    assignment_file: &Path,
) -> Result<Value, String> {
    assigned_action(
        workspace,
        args,
        AssignmentAction::Associate(assignment_file),
    )
}

pub(crate) fn resume_prepare(workspace: &Path, args: Value) -> Result<Value, String> {
    assigned_action(workspace, args, AssignmentAction::Prepare)
}

pub(crate) fn context_action(
    workspace: &Path,
    args: Value,
    operation: &str,
) -> Result<Value, String> {
    context_action_using(
        workspace,
        args,
        operation,
        crate::project_mcp_task::run_initial_context_handoff,
    )
}

fn context_action_using(
    workspace: &Path,
    args: Value,
    operation: &str,
    send: impl FnOnce(
        &crate::delegated::autonomy_projects::ResolvedProjectScopeV1,
        &crate::web_work_state::WorkRecord,
        &protocol::Target,
        crate::project_mcp_task::InitialContextAction,
        &dyn Fn() -> Result<(), String>,
        &mut dyn FnMut(&protocol::Event, &protocol::Target) -> Result<(), String>,
    ) -> Result<Value, String>,
) -> Result<Value, String> {
    if operation == "context-prepare" {
        return assigned_action(workspace, args, AssignmentAction::PrepareContext);
    }
    if operation == "context-retry-prepare" {
        return assigned_action(workspace, args, AssignmentAction::RetryContext);
    }
    let action = match operation {
        "context-send" => crate::project_mcp_task::InitialContextAction::Send,
        "context-reconcile" => crate::project_mcp_task::InitialContextAction::Reconcile,
        "context-continue" => crate::project_mcp_task::InitialContextAction::Continue,
        "context-deliver-continuation" => {
            crate::project_mcp_task::InitialContextAction::DeliverContinuation
        }
        "context-clarify-identity" => {
            crate::project_mcp_task::InitialContextAction::ClarifyIdentity
        }
        "context-deliver-clarification" => {
            crate::project_mcp_task::InitialContextAction::DeliverClarification
        }
        "context-clarify-transport" => {
            crate::project_mcp_task::InitialContextAction::ClarifyTransport
        }
        "context-deliver-transport-clarification" => {
            crate::project_mcp_task::InitialContextAction::DeliverTransportClarification
        }
        "context-resume-serving" => crate::project_mcp_task::InitialContextAction::ResumeServing,
        "context-deliver-serving-recovery" => {
            crate::project_mcp_task::InitialContextAction::DeliverServingRecovery
        }
        "context-prepare-route-probe" => {
            crate::project_mcp_task::InitialContextAction::PrepareRouteProbe
        }
        "context-deliver-route-probe" => {
            crate::project_mcp_task::InitialContextAction::DeliverRouteProbe
        }
        _ => return Err("WEB_TASK_CONTEXT_OPERATION_INVALID".into()),
    };
    let request = AssignmentRequest::parse(args)?;
    let workspace = workspace
        .canonicalize()
        .map_err(|_| "WEB_WORK_CONTROL_UNAVAILABLE")?;
    let prepared = PreparedProjectScopeV1::resolve(&workspace, &request.project_id)
        .map_err(|_| "WEB_WORK_PROJECT_UNAVAILABLE")?;
    let lease = crate::operator_facade::acquire_web_work_lease(&workspace, &request.project_id)?;
    // Only this short admission owns the paired-target/registry locks. The
    // browser transaction retains its per-project fence, not a global lock.
    let (record, target) = mcp::with_current_project_web_target(
        &workspace,
        &request.project_id,
        request.expected_target_generation,
        &request.expected_target_sha256,
        |workspace, paired| {
            prepared
                .revalidate_registration()
                .map_err(|_| "WEB_WORK_PROJECT_REGISTRATION_CHANGED")?;
            let target = protocol::Target::new(paired.generation, paired.url.clone())?;
            let record = WorkLedger::open(workspace, &request.project_id)?
                .record(&request.request_id)?
                .ok_or("WEB_WORK_REQUEST_MISSING")?;
            if record.phase != "OPEN"
                || record.event_id != request.source_event_id
                || record
                    .task_assignment
                    .as_ref()
                    .is_none_or(|a| a.assignment_sha256 != request.assignment_sha256)
            {
                return Err("WEB_WORK_ASSIGNMENT_CONFLICT".into());
            }
            lease.check_source_task(&record.target, &target, &record.event_id)?;
            require_assignment_source(
                workspace,
                &request.project_id,
                &record,
                record.target == target,
            )?;
            Ok((record, target))
        },
    )?;
    let held = std::cell::RefCell::new(Some(lease));
    let check = || {
        // Only a busy read can be repeated. Never retry the sender, its
        // submission callback, a missing target or a changed registration.
        let mut retries = 2;
        let paired = loop {
            prepared
                .revalidate_registration()
                .map_err(|_| "WEB_WORK_PROJECT_REGISTRATION_CHANGED")?;
            match mcp::operator_read_project_web_target_diagnosed(&workspace, &request.project_id) {
                Ok(Some(paired)) => break paired,
                Ok(None) => return Err("WEB_TARGET_UNBOUND".into()),
                Err(failure) if failure.code == "WEB_TARGET_WAKE_CONFIG_BUSY" && retries > 0 => {
                    retries -= 1;
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(failure) => return Err(failure.code.to_owned()),
            }
        };
        if paired.generation != target.generation
            || paired.url != target.url
            || protocol::digest(&paired.url) != target.digest
        {
            return Err("WEB_WORK_TARGET_CHANGED".into());
        }
        let current = WorkLedger::open(&workspace, &request.project_id)?
            .record(&request.request_id)?
            .ok_or("WEB_WORK_REQUEST_MISSING")?;
        if current.phase != "OPEN"
            || current.event_id != record.event_id
            || current.task_assignment != record.task_assignment
            || current.target != record.target
        {
            return Err("WEB_WORK_ASSIGNMENT_CONFLICT".into());
        }
        if let Some(lease) = held.borrow().as_ref() {
            lease.check_target(&target)?;
        }
        Ok(())
    };
    let mut handoff = |event: &protocol::Event, actual_target: &protocol::Target| {
        if !matches!(
            action,
            crate::project_mcp_task::InitialContextAction::DeliverContinuation
                | crate::project_mcp_task::InitialContextAction::DeliverClarification
                | crate::project_mcp_task::InitialContextAction::DeliverTransportClarification
                | crate::project_mcp_task::InitialContextAction::DeliverServingRecovery
                | crate::project_mcp_task::InitialContextAction::DeliverRouteProbe
        ) {
            return Err("WEB_TASK_CONTEXT_HANDOFF_INVALID".into());
        }
        let metadata = event
            .wake_metadata()?
            .ok_or("WEB_TASK_CONTEXT_HANDOFF_INVALID")?;
        if actual_target != &target
            || event.project_id != request.project_id
            || metadata.purpose != protocol::WakePurpose::NewTask
            || metadata.source_event_id != record.event_id
            || !metadata
                .source_turn_id
                .strip_prefix("initial-context-")
                .is_some_and(|id| {
                    id.len() == 64
                        && id
                            .bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                })
        {
            return Err("WEB_TASK_CONTEXT_HANDOFF_INVALID".into());
        }
        let wake = catdesk_wake::store::Store::open(
            &wake_protocol_client::wake_root_for_workspace(&workspace)?,
        )?;
        let delivery = wake
            .delivery(&event.event_id)?
            .ok_or("WEB_TASK_CONTEXT_HANDOFF_UNPROVEN")?;
        if delivery.event != *event || delivery.target != target {
            return Err("WEB_TASK_CONTEXT_HANDOFF_UNPROVEN".into());
        }
        wake.require_submitting_witness(&delivery)?;
        check()?;
        held.borrow_mut()
            .take()
            .ok_or("WEB_TASK_CONTEXT_HANDOFF_INVALID")?;
        Ok(())
    };
    send(
        prepared.scope(),
        &record,
        &target,
        action,
        &check,
        &mut handoff,
    )
}

pub(crate) fn execution_permission(
    workspace: &Path,
    args: Value,
    revoke: bool,
) -> Result<Value, String> {
    execution_permission_with_manual_wake(workspace, args, revoke, false)
}

pub(crate) fn execution_permission_with_manual_wake(
    workspace: &Path,
    args: Value,
    revoke: bool,
    allow_manual_wake: bool,
) -> Result<Value, String> {
    execution_permission_with_capabilities(workspace, args, revoke, allow_manual_wake, None)
}

pub(crate) fn execution_permission_with_capabilities(
    workspace: &Path,
    args: Value,
    revoke: bool,
    allow_manual_wake: bool,
    native_queue_task_id: Option<&str>,
) -> Result<Value, String> {
    execution_permission_with_git_capabilities(
        workspace,
        args,
        revoke,
        allow_manual_wake,
        native_queue_task_id,
        false,
        false,
    )
}

pub(crate) fn execution_permission_with_git_capabilities(
    workspace: &Path,
    args: Value,
    revoke: bool,
    allow_manual_wake: bool,
    native_queue_task_id: Option<&str>,
    allow_git_checkpoint: bool,
    allow_git_sync: bool,
) -> Result<Value, String> {
    if (revoke
        && (allow_manual_wake
            || native_queue_task_id.is_some()
            || allow_git_checkpoint
            || allow_git_sync))
        || (allow_git_sync && !allow_git_checkpoint)
    {
        return Err("WEB_TASK_GRANT_ARGUMENTS_INVALID".into());
    }
    assigned_action(
        workspace,
        args,
        AssignmentAction::Permission {
            revoke,
            allow_manual_wake,
            allow_git_checkpoint,
            allow_git_sync,
            native_queue_task_id,
        },
    )
}

pub(crate) struct NativeDispatchAdmission {
    _lease: crate::operator_facade::WebWorkLease,
    pub(crate) control: std::path::PathBuf,
    pub(crate) project_id: String,
    pub(crate) call: crate::project_mcp_task::NativeTaskCall,
}

impl NativeDispatchAdmission {
    pub(crate) fn finish(self, result: &Result<Value, String>) -> Result<(), String> {
        // Consume the complete admission so its project lease remains held
        // until the exact journal outcome has been durably recorded.
        self.call.finish(result)
    }
}

pub(crate) fn prepare_native_dispatch(
    workspace: &Path,
    pins: Value,
    key: &str,
    task_id: &str,
    call_id: &str,
) -> Result<NativeDispatchAdmission, String> {
    prepare_native_dispatch_with_inspection(
        workspace,
        pins,
        key,
        task_id,
        call_id,
        crate::project_mcp_task::inspect_native_task_call,
    )
}

pub(crate) fn prepare_native_dispatch_with_inspection(
    workspace: &Path,
    pins: Value,
    key: &str,
    task_id: &str,
    call_id: &str,
    inspect: impl FnOnce(
        &crate::delegated::autonomy_projects::ResolvedProjectScopeV1,
        &crate::web_work_state::WorkRecord,
        &str,
        &str,
    ) -> Result<crate::project_mcp_task::PreparedNativeTaskCall, String>,
) -> Result<NativeDispatchAdmission, String> {
    let request = AssignmentRequest::parse(pins)?;
    let prepared = PreparedProjectScopeV1::resolve(workspace, &request.project_id)
        .map_err(|_| "WEB_WORK_PROJECT_UNAVAILABLE")?;
    let control = prepared.scope().control_workspace.clone();
    let lease = crate::operator_facade::acquire_web_work_lease(&control, &request.project_id)?;
    let record =
        with_native_dispatch_record(&prepared, &request, key, task_id, &lease, |record, _| {
            Ok(record.clone())
        })?;
    // No shared registry/Wake lock spans Git/worktree inspection. This project's
    // lease remains held; the second transaction rechecks authority before any
    // continuation mutation or EXECUTING journal record.
    let inspected = inspect(prepared.scope(), &record, key, task_id)?;
    let call = with_native_dispatch_record(
        &prepared,
        &request,
        key,
        task_id,
        &lease,
        |record, current| inspected.commit(&prepared, record, key, call_id, &lease, current),
    )?;
    Ok(NativeDispatchAdmission {
        _lease: lease,
        control,
        project_id: request.project_id,
        call,
    })
}

fn with_native_dispatch_record<T>(
    prepared: &PreparedProjectScopeV1,
    request: &AssignmentRequest,
    key: &str,
    task_id: &str,
    lease: &crate::operator_facade::WebWorkLease,
    operation: impl FnOnce(&crate::web_work_state::WorkRecord, &protocol::Target) -> Result<T, String>,
) -> Result<T, String> {
    mcp::with_current_project_web_target(
        &prepared.scope().control_workspace,
        &request.project_id,
        request.expected_target_generation,
        &request.expected_target_sha256,
        |workspace, paired| {
            let current = protocol::Target::new(paired.generation, paired.url.clone())?;
            prepared
                .revalidate_registration()
                .map_err(|_| "WEB_WORK_PROJECT_REGISTRATION_CHANGED")?;
            let scope = prepared.scope();
            let record = WorkLedger::open(workspace, &request.project_id)?
                .record(&request.request_id)?
                .ok_or("WEB_WORK_REQUEST_MISSING")?;
            if record.phase != "OPEN"
                || record.event_id != request.source_event_id
                || record.task_assignment.as_ref().is_none_or(|link| {
                    link.task_id != task_id || link.assignment_sha256 != request.assignment_sha256
                })
            {
                return Err("WEB_TASK_GRANT_SCOPE_MISMATCH".into());
            }
            lease.check_source_task(&record.target, &current, &record.event_id)?;
            require_assignment_source(
                workspace,
                &request.project_id,
                &record,
                record.target == current,
            )?;
            crate::project_mcp_task::native_status_selection(scope, &record, key)?;
            operation(&record, &current)
        },
    )
}

pub(crate) struct NativeStatusAdmission {
    prepared: PreparedProjectScopeV1,
    request: AssignmentRequest,
    key: String,
    task_id: String,
    selection: crate::operator_codex_cli::NativeQueueSelection,
}

impl NativeStatusAdmission {
    /// Slow Git/queue inspection occurs only after the shared admission locks
    /// end. This remains a snapshot, not a writer/lease/liveness assertion.
    pub(crate) fn snapshot(self) -> Result<Value, String> {
        let result = crate::operator_codex_cli::native_queue_selection_status(
            &self.prepared.scope().control_workspace,
            &self.request.project_id,
            &self.selection,
        );
        // An in-flight read is not durable permission: recheck bounded exact
        // metadata before releasing data if authority changed during lookup.
        let current =
            authorize_native_status(&self.prepared, &self.request, &self.key, &self.task_id)?;
        if current != self.selection {
            return Err("WEB_TASK_NATIVE_REQUEST_CHANGED".into());
        }
        result
    }
}

/// Authorize bounded metadata while retaining the paired target. Status takes
/// no project writer/lease and changes no task journal. Queue inspection is a
/// separate read, so a slow/missing queue cannot hold sibling admission locks.
pub(crate) fn native_status(
    workspace: &Path,
    pins: Value,
    key: &str,
    task_id: &str,
) -> Result<NativeStatusAdmission, String> {
    native_status_with_preparation(workspace, pins, key, task_id, |root, project| {
        PreparedProjectScopeV1::resolve(root, project)
            .map_err(|_| "WEB_WORK_PROJECT_UNAVAILABLE".into())
    })
}

pub(crate) fn native_status_with_preparation(
    workspace: &Path,
    pins: Value,
    key: &str,
    task_id: &str,
    prepare: impl FnOnce(&Path, &str) -> Result<PreparedProjectScopeV1, String>,
) -> Result<NativeStatusAdmission, String> {
    let request = AssignmentRequest::parse(pins)?;
    let prepared = prepare(workspace, &request.project_id)?;
    let selection = authorize_native_status(&prepared, &request, key, task_id)?;
    Ok(NativeStatusAdmission {
        prepared,
        request,
        key: key.into(),
        task_id: task_id.into(),
        selection,
    })
}

fn authorize_native_status(
    prepared: &PreparedProjectScopeV1,
    request: &AssignmentRequest,
    key: &str,
    task_id: &str,
) -> Result<crate::operator_codex_cli::NativeQueueSelection, String> {
    mcp::with_current_project_web_target(
        &prepared.scope().control_workspace,
        &request.project_id,
        request.expected_target_generation,
        &request.expected_target_sha256,
        |workspace, paired| {
            prepared
                .revalidate_registration()
                .map_err(|_| "WEB_WORK_PROJECT_REGISTRATION_CHANGED")?;
            let scope = prepared.scope();
            let record = WorkLedger::open(workspace, &request.project_id)?
                .record(&request.request_id)?
                .ok_or("WEB_WORK_REQUEST_MISSING")?;
            if record.phase != "OPEN"
                || record.event_id != request.source_event_id
                || record.task_assignment.as_ref().is_none_or(|link| {
                    link.task_id != task_id || link.assignment_sha256 != request.assignment_sha256
                })
            {
                return Err("WEB_TASK_GRANT_SCOPE_MISMATCH".into());
            }
            let current = protocol::Target::new(paired.generation, paired.url.clone())?;
            require_assignment_source(
                workspace,
                &request.project_id,
                &record,
                record.target == current,
            )?;
            crate::project_mcp_task::native_status_selection(scope, &record, key)
        },
    )
}

#[cfg(all(test, windows))]
pub(crate) fn authorized_assignment(
    workspace: &Path,
    args: Value,
    key: &str,
) -> Result<Value, String> {
    authorized_assignment_for_tool(workspace, args, key, None)
}

pub(crate) fn authorized_assignment_for_tool(
    workspace: &Path,
    args: Value,
    key: &str,
    lane_call: Option<(&str, &str)>,
) -> Result<Value, String> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let result = assigned_action(
            workspace,
            args.clone(),
            AssignmentAction::Authorize { key, lane_call },
        );
        if matches!(
            result.as_ref().map_err(String::as_str),
            Err("WEB_CONTEXT_REGISTRATION_BUSY" | "WEB_TARGET_WAKE_CONFIG_BUSY")
        ) && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(10));
        } else {
            return result;
        }
    }
}

/// Explicit granted manual continuation. Uses the publication lock order from
/// request(), not with_current_project_web_target (which holds Wake's lock).
/// No new work record, browser, endpoint or native writer is created here.
pub(crate) fn manual_wake(
    workspace: &Path,
    pins: Value,
    key: &str,
    task_id: &str,
    call_id: &str,
    arguments: Value,
) -> Result<Value, String> {
    let request = AssignmentRequest::parse(pins)?;
    let intent = crate::project_mcp_task::ManualWakeRequest::parse(arguments)?;
    let workspace = workspace
        .canonicalize()
        .map_err(|_| "WEB_WORK_CONTROL_UNAVAILABLE")?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let result = manual_wake_once(&workspace, &request, &intent, key, task_id, call_id);
        // Only pre-effect admission contention is retryable. Journaled,
        // submitted, unknown and arbitrary publisher errors never enter here.
        if matches!(
            result.as_ref().map_err(String::as_str),
            Err("WEB_TASK_MANUAL_WAKE_ADMISSION_BUSY")
        ) && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(10));
        } else {
            return result;
        }
    }
}

fn manual_wake_once(
    workspace: &Path,
    request: &AssignmentRequest,
    intent: &crate::project_mcp_task::ManualWakeRequest,
    key: &str,
    task_id: &str,
    call_id: &str,
) -> Result<Value, String> {
    manual_wake_once_with_preparation(
        workspace,
        request,
        intent,
        key,
        task_id,
        call_id,
        |root, project| {
            PreparedProjectScopeV1::resolve(root, project)
                .map_err(|_| "WEB_WORK_PROJECT_UNAVAILABLE".into())
        },
    )
}

fn manual_wake_once_with_preparation(
    workspace: &Path,
    request: &AssignmentRequest,
    intent: &crate::project_mcp_task::ManualWakeRequest,
    key: &str,
    task_id: &str,
    call_id: &str,
    prepare: impl FnOnce(&Path, &str) -> Result<PreparedProjectScopeV1, String>,
) -> Result<Value, String> {
    let prepared = prepare(workspace, &request.project_id)?;
    let lease = crate::operator_facade::acquire_web_work_lease(workspace, &request.project_id)?;
    let paired = mcp::operator_read_project_web_target_diagnosed(workspace, &request.project_id)
        .map_err(|failure| {
            if failure.code == "WEB_TARGET_WAKE_CONFIG_BUSY" {
                "WEB_TASK_MANUAL_WAKE_ADMISSION_BUSY"
            } else {
                "WEB_WORK_PAIRED_TARGET_REQUIRED"
            }
        })?
        .ok_or("WEB_WORK_PAIRED_TARGET_REQUIRED")?;
    if paired.generation != request.expected_target_generation
        || paired.sha256 != request.expected_target_sha256
    {
        return Err("WEB_WORK_TARGET_CHANGED".into());
    }
    let expected = protocol::Target::new(paired.generation, paired.url)?;
    let registry =
        AutonomousProjectRegistryStoreV1::open_read_only(workspace.join(".catdesk/projects"))
            .map_err(|_| "WEB_WORK_REGISTRY_UNAVAILABLE")?;
    let mut entered = false;
    registry
        .with_registration_lock(|| {
            entered = true;
            prepared
                .revalidate_registration()
                .map_err(|_| "WEB_WORK_PROJECT_REGISTRATION_CHANGED")?;
            let scope = prepared.scope();
            if scope.project.chatgpt_target_url.as_deref() != Some(expected.url.as_str())
                || scope.project.chatgpt_target_sha256.as_deref() != Some(expected.digest.as_str())
            {
                return Err("WEB_WORK_TARGET_CHANGED".into());
            }
            let record = WorkLedger::open(workspace, &request.project_id)?
                .record(&request.request_id)?
                .ok_or("WEB_WORK_REQUEST_MISSING")?;
            if record.phase != "OPEN"
                || record.event_id != request.source_event_id
                || record.task_assignment.as_ref().is_none_or(|link| {
                    link.task_id != task_id || link.assignment_sha256 != request.assignment_sha256
                })
            {
                return Err("WEB_TASK_GRANT_SCOPE_MISMATCH".into());
            }
            lease.check_source_task(&record.target, &expected, &record.event_id)?;
            require_assignment_source(
                workspace,
                &request.project_id,
                &record,
                record.target == expected,
            )?;
            crate::project_mcp_task::authorized_manual_wake_assignment(scope, &record, key)?;
            wake_protocol_client::preflight_prepared_invitation(&prepared, &expected)?;
            execution_lane::admit_owner(workspace, &request.project_id, &record, || {
                crate::project_mcp_task::require_fresh_lane_call(scope, &record, call_id)
            })?;
            crate::project_mcp_task::journal_manual_wake(
                scope,
                &record,
                key,
                call_id,
                intent,
                &expected,
                || {
                    wake_protocol_client::publish_registered_manual_wake(
                        &prepared,
                        &record.request_id,
                        task_id,
                        &expected,
                        catdesk_wake::store::WakeIntent {
                            purpose: protocol::WakePurpose::ManualEndTurn,
                            source_event_id: &record.event_id,
                            source_turn_id: &intent.source_turn_id,
                            priority: intent.priority,
                            ttl_seconds: intent.ttl_seconds,
                        },
                    )
                },
            )
        })
        .map_err(|reason| {
            if !entered && reason == "project registration is already in progress" {
                "WEB_TASK_MANUAL_WAKE_ADMISSION_BUSY".into()
            } else {
                reason
            }
        })
}

#[cfg(all(test, windows))]
pub(crate) fn manual_wake_with_preparation(
    workspace: &Path,
    pins: Value,
    key: &str,
    task_id: &str,
    call_id: &str,
    arguments: Value,
    prepare: impl FnOnce(&Path, &str) -> Result<PreparedProjectScopeV1, String>,
) -> Result<Value, String> {
    let request = AssignmentRequest::parse(pins)?;
    let intent = crate::project_mcp_task::ManualWakeRequest::parse(arguments)?;
    let root = workspace
        .canonicalize()
        .map_err(|_| "WEB_WORK_CONTROL_UNAVAILABLE")?;
    manual_wake_once_with_preparation(&root, &request, &intent, key, task_id, call_id, prepare)
}

#[derive(Clone, Copy)]
enum AssignmentAction<'a> {
    Associate(&'a Path),
    Prepare,
    PrepareContext,
    RetryContext,
    Permission {
        revoke: bool,
        allow_manual_wake: bool,
        allow_git_checkpoint: bool,
        allow_git_sync: bool,
        native_queue_task_id: Option<&'a str>,
    },
    Authorize {
        key: &'a str,
        lane_call: Option<(&'a str, &'a str)>,
    },
}

fn assigned_action(
    workspace: &Path,
    args: Value,
    action: AssignmentAction<'_>,
) -> Result<Value, String> {
    let request = AssignmentRequest::parse(args)?;
    let workspace = workspace
        .canonicalize()
        .map_err(|_| "WEB_WORK_CONTROL_UNAVAILABLE")?;
    let prepared = PreparedProjectScopeV1::resolve(&workspace, &request.project_id)
        .map_err(|_| "WEB_WORK_PROJECT_UNAVAILABLE")?;
    let lease = crate::operator_facade::acquire_web_work_lease(&workspace, &request.project_id)?;
    mcp::with_current_project_web_target(
        &workspace,
        &request.project_id,
        request.expected_target_generation,
        &request.expected_target_sha256,
        |workspace, paired| {
            let current = protocol::Target::new(paired.generation, paired.url.clone())?;
            prepared
                .revalidate_registration()
                .map_err(|_| "WEB_WORK_PROJECT_REGISTRATION_CHANGED")?;
            let scope = prepared.scope();
            let ledger = WorkLedger::open(workspace, &request.project_id)?;
            let record = ledger
                .record(&request.request_id)?
                .ok_or("WEB_WORK_REQUEST_MISSING")?;
            if record.phase != "OPEN" || record.event_id != request.source_event_id {
                return Err("WEB_WORK_ASSIGNMENT_SOURCE_CHANGED".into());
            }
            lease.check_source_task(&record.target, &current, &record.event_id)?;
            require_assignment_source(
                workspace,
                &request.project_id,
                &record,
                !matches!(action, AssignmentAction::Associate(_)) && record.target == current,
            )?;
            if let AssignmentAction::Associate(path) = action {
                let link = crate::project_mcp_task::archive_work_assignment(
                    scope,
                    path,
                    &request.assignment_sha256,
                    &request.request_id,
                    &request.source_event_id,
                )?;
                ledger.associate(&request.request_id, &request.source_event_id, &link)?;
                return Ok(json!({"status":"ASSOCIATED_ONLY","launchAuthorized":false,
                "projectId":request.project_id,"requestId":request.request_id,"sourceEventId":record.event_id,
                "taskAssignment":link,"nativeSessionAction":"NONE"}));
            }
            if record
                .task_assignment
                .as_ref()
                .is_none_or(|link| link.assignment_sha256 != request.assignment_sha256)
            {
                return Err("WEB_WORK_ASSIGNMENT_CONFLICT".into());
            }
            match action {
                AssignmentAction::Prepare => {
                    crate::project_mcp_task::prepare_work_resume(scope, &record, &current)
                }
                AssignmentAction::PrepareContext => {
                    crate::project_mcp_task::prepare_initial_context(scope, &record, &current)
                }
                AssignmentAction::RetryContext => {
                    crate::project_mcp_task::retry_initial_context(scope, &record, &current)
                }
                AssignmentAction::Permission {
                    revoke,
                    allow_manual_wake,
                    allow_git_checkpoint,
                    allow_git_sync,
                    native_queue_task_id,
                } => {
                    if allow_git_checkpoint || allow_git_sync {
                        crate::project_mcp_task::grant_web_execution_with_git_capabilities(
                            scope,
                            &record,
                            &current,
                            revoke,
                            allow_manual_wake,
                            native_queue_task_id,
                            crate::project_mcp_task::GitPermissions {
                                checkpoint: allow_git_checkpoint,
                                sync: allow_git_sync,
                            },
                        )
                    } else if native_queue_task_id.is_some() {
                        crate::project_mcp_task::grant_web_execution_with_capabilities(
                            scope,
                            &record,
                            &current,
                            revoke,
                            allow_manual_wake,
                            native_queue_task_id,
                        )
                    } else if allow_manual_wake {
                        crate::project_mcp_task::grant_web_execution_with_manual_wake(
                            scope, &record, &current, revoke, true,
                        )
                    } else {
                        crate::project_mcp_task::grant_web_execution(
                            scope, &record, &current, revoke,
                        )
                    }
                }
                AssignmentAction::Authorize { key, lane_call } => {
                    let archive =
                        crate::project_mcp_task::authorized_web_assignment(scope, &record, key)?;
                    if let Some((task_id, call_id)) = lane_call {
                        if record
                            .task_assignment
                            .as_ref()
                            .is_none_or(|link| link.task_id != task_id)
                        {
                            return Err("WEB_TASK_GRANT_SCOPE_MISMATCH".into());
                        }
                        execution_lane::admit_owner(
                            workspace,
                            &request.project_id,
                            &record,
                            || {
                                crate::project_mcp_task::require_fresh_lane_call(
                                    scope, &record, call_id,
                                )
                            },
                        )?;
                    }
                    // Do not acquire the task writer during authorization: stale or
                    // mismatched caller identity must refuse before task startup.
                    Ok(
                        json!({"assignmentFile":archive,"taskId":record.task_assignment.as_ref().expect("checked").task_id}),
                    )
                }
                AssignmentAction::Associate(_) => unreachable!(),
            }
        },
    )
}

/// Local operator only. Manage one existing assignment and prove quiescence
/// before it can release ownership. No task, browser, grant or worker starts.
pub(crate) fn transition_execution_lane(
    workspace: &Path,
    project: &str,
    request_id: &str,
    action: execution_lane::Transition,
) -> Result<Value, String> {
    let workspace = workspace
        .canonicalize()
        .map_err(|_| "WEB_WORK_CONTROL_UNAVAILABLE")?;
    let prepared = PreparedProjectScopeV1::resolve(&workspace, project)
        .map_err(|_| "WEB_WORK_PROJECT_UNAVAILABLE")?;
    let lease = crate::operator_facade::acquire_web_work_lease(&workspace, project)?;
    let ledger = WorkLedger::open_read_only(&workspace, project)?;
    let record = ledger
        .record(request_id)?
        .ok_or("WEB_WORK_REQUEST_MISSING")?;
    ledger.require_ordinary_request(request_id)?;
    if record.phase != "OPEN" || record.task_assignment.is_none() {
        return Err("WEB_WORK_ASSIGNMENT_REQUIRED".into());
    }
    let paired = mcp::operator_read_project_web_target(&workspace, project)
        .map_err(|_| "WEB_WORK_PAIRED_TARGET_REQUIRED")?
        .ok_or("WEB_WORK_PAIRED_TARGET_REQUIRED")?;
    use execution_lane::Transition;
    let active = execution_lane::owns_active_lane(&workspace, project, &record)?;
    if action == Transition::Yield && !active {
        return Err("WEB_WORK_LANE_OWNER_CHANGED".into());
    }
    if active && matches!(action, Transition::Yield | Transition::Pause) {
        let wake = catdesk_wake::store::Store::open_read_only(
            &wake_protocol_client::wake_root_for_workspace(&workspace)?,
        )?;
        if action == Transition::Pause {
            let current = protocol::Target::new(paired.generation, paired.url.clone())?;
            crate::project_mcp_task::require_pause_safe_task_continuations(
                prepared.scope(),
                &record,
                &wake,
                &current,
            )?;
        } else {
            crate::project_mcp_task::require_completed_task_continuations(
                prepared.scope(),
                &record,
                &wake,
            )?;
        }
    }
    mcp::with_current_project_web_target(
        &workspace,
        project,
        paired.generation,
        &paired.sha256,
        |workspace, paired| {
            prepared
                .revalidate_registration()
                .map_err(|_| "WEB_WORK_PROJECT_REGISTRATION_CHANGED")?;
            if ledger.record(request_id)?.as_ref() != Some(&record) {
                return Err("WEB_WORK_ASSIGNMENT_SOURCE_CHANGED".into());
            }
            let current = protocol::Target::new(paired.generation, paired.url.clone())?;
            lease.check_source_task(&record.target, &current, &record.event_id)?;
            if action == Transition::Select && !execution_lane::is_enabled(workspace)? {
                let registry = AutonomousProjectRegistryStoreV1::open_read_only(
                    workspace.join(".catdesk/projects"),
                )
                .and_then(|store| store.load_registry())
                .map_err(|_| "WEB_WORK_REGISTRY_UNAVAILABLE")?;
                for registered in registry.projects {
                    let other_id = &registered.project_id;
                    if let Some(open) =
                        WorkLedger::open_read_only(workspace, other_id)?.active_record()?
                        && let Some(link) = open.task_assignment
                    {
                        let scope =
                            resolve_registered_project_from_control_root(workspace, other_id)
                                .map_err(|_| "WEB_WORK_PROJECT_UNAVAILABLE")?;
                        crate::project_mcp_task::require_unstarted_lane_task(
                            &scope,
                            &link.task_id,
                        )?;
                    }
                }
            }
            execution_lane::transition(workspace, project, &record, action)
        },
    )
}

pub(crate) fn require_assignment_source(
    workspace: &Path,
    project: &str,
    record: &crate::web_work_state::WorkRecord,
    require_sent: bool,
) -> Result<(), String> {
    use catdesk_wake::store::{Phase, Store};
    let wake = Store::open_read_only(&wake_protocol_client::wake_root_for_workspace(workspace)?)?;
    let matches = |event: &protocol::Event| {
        event.event_id == record.event_id
            && event.project_id == project
            && event.event_type == "engineering_attention"
            && event.target_generation == record.target.generation
            && protocol::digest(&event.message) == record.message_sha256
    };
    if let Some(delivery) = wake.delivery(&record.event_id)? {
        if delivery.target != record.target
            || delivery.message_digest != record.message_sha256
            || !matches(&delivery.event)
        {
            return Err("WEB_WORK_SOURCE_PUBLICATION_REQUIRED".into());
        }
        if delivery.phase == Phase::Sent
            && delivery.target == record.target
            && delivery.message_digest == record.message_sha256
            && matches(&delivery.event)
            && delivery.receipt.as_ref().is_some_and(|receipt| {
                receipt.event_id == record.event_id
                    && receipt.target_generation == record.target.generation
                    && receipt.target_digest == record.target.digest
                    && receipt.message_digest == record.message_sha256
            })
        {
            return Ok(());
        }
    }
    if !require_sent && wake.events()?.iter().any(matches) {
        return Ok(());
    }
    Err(if require_sent {
        "WEB_WORK_SOURCE_SENT_REQUIRED"
    } else {
        "WEB_WORK_SOURCE_PUBLICATION_REQUIRED"
    }
    .into())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WorkRequest {
    project_id: String,
    request_id: String,
    expected_target_generation: u64,
    expected_target_sha256: String,
    task_text: String,
}

impl WorkRequest {
    fn parse(args: Value) -> Result<Self, String> {
        let mut request: Self =
            serde_json::from_value(args).map_err(|_| "WEB_WORK_ARGUMENTS_INVALID")?;
        if [&request.project_id, &request.request_id]
            .iter()
            .any(|id| id.len() > 128 || !protocol::valid_id(id))
            || request.expected_target_generation == 0
            || request.expected_target_sha256.len() != 64
            || !request
                .expected_target_sha256
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
            || request.task_text.is_empty()
            || request.task_text.len() > 1024
            || request
                .task_text
                .chars()
                .any(|value| value.is_control() && !matches!(value, '\n' | '\r' | '\t'))
        {
            return Err("WEB_WORK_ARGUMENTS_INVALID".into());
        }
        request.task_text = request
            .task_text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if request.task_text.is_empty() {
            return Err("WEB_WORK_ARGUMENTS_INVALID".into());
        }
        Ok(request)
    }

    fn event_id(&self) -> String {
        Self::event_id_for(&self.project_id, &self.request_id)
    }

    fn event_id_for(project: &str, request: &str) -> String {
        format!(
            "web-work-{}",
            protocol::digest(&format!("{project}\0{request}"))
        )
    }

    fn message(&self) -> Result<String, String> {
        let message = format!(
            "CatDesk central work request {} for project {}. Requested task: {} Review current project state and existing task ownership first. Continue only work assigned to this conversation; preserve ongoing Codex sessions and avoid duplicate execution. Report completed artifacts, verification, and remaining blockers. Browser response completion alone is not project task completion.",
            self.request_id, self.project_id, self.task_text
        );
        if message.len() > 2048 {
            return Err("WEB_WORK_MESSAGE_TOO_LARGE".into());
        }
        Ok(message)
    }
}

pub(crate) fn request(workspace: &Path, args: Value) -> Result<Value, String> {
    // Validate all caller input before any state creation or publication.
    let request = WorkRequest::parse(args)?;
    let message = request.message()?;
    let workspace = workspace
        .canonicalize()
        .map_err(|_| "WEB_WORK_CONTROL_UNAVAILABLE")?;
    resolve_registered_project_from_control_root(&workspace, &request.project_id)
        .map_err(|_| "WEB_WORK_PROJECT_UNAVAILABLE")?;
    // Match the existing rollover -> paired target -> registry lock order,
    // retaining the project lease until publication and intent persistence end.
    let rollover_lease =
        crate::operator_facade::acquire_web_work_lease(&workspace, &request.project_id)?;
    let paired = mcp::operator_read_project_web_target(&workspace, &request.project_id)
        .map_err(|_| "WEB_WORK_PAIRED_TARGET_REQUIRED")?
        .ok_or("WEB_WORK_PAIRED_TARGET_REQUIRED")?;
    if paired.generation != request.expected_target_generation
        || paired.sha256 != request.expected_target_sha256
    {
        return Err("WEB_WORK_TARGET_CHANGED".into());
    }
    let expected = protocol::Target::new(paired.generation, paired.url)?;
    let registry =
        AutonomousProjectRegistryStoreV1::open_read_only(workspace.join(".catdesk/projects"))
            .map_err(|_| "WEB_WORK_REGISTRY_UNAVAILABLE")?;
    let event_id = request.event_id();
    // Read the paired target before taking the registry lock: paired binding
    // uses the global target mutex followed by this registry lock. We then
    // recheck the registration under its lock and let Wake CAS the exact target
    // and generation atomically with publication. Never reverse that lock order.
    registry.with_registration_lock(|| {
        let scope = resolve_registered_project_from_control_root(&workspace, &request.project_id)
            .map_err(|_| "WEB_WORK_PROJECT_UNAVAILABLE")?;
        if scope.project.chatgpt_target_url.as_deref() != Some(expected.url.as_str())
            || scope.project.chatgpt_target_sha256.as_deref() != Some(expected.digest.as_str())
        {
            return Err("WEB_WORK_TARGET_CHANGED".into());
        }
        rollover_lease.check_target(&expected)?;
        let ledger = WorkLedger::open(&workspace, &request.project_id)?;
        ledger.require_ordinary_request(&request.request_id)?;
        let phase = ledger.prepare(&request.request_id, &event_id, &protocol::digest(&message), &expected)?;
        if phase == "IDEMPOTENT_CLOSED" {
            return Ok(json!({"action":"web_work_request","status":"REQUEST_ALREADY_CLOSED",
                "projectId":request.project_id,"requestId":request.request_id,"eventId":event_id,
                "nativeSessionAction":"NONE","deliveryProved":false,"taskCompletionVerified":false}));
        }
        // The existing publisher verifies activation, the current generation's
        // acceptance cutoff and development/installed root isolation. The Wake
        // event is the durable transport record; the OPEN intent is saved first
        // so publication failure can only resume this same request. A distinct
        // task cannot replace it before explicit resolution.
        let event = wake_protocol_client::publish_registered_invitation(
            &workspace,
            &request.project_id,
            &event_id,
            now(),
            &message,
            &expected,
        )?;
        Ok(json!({
        "action":"web_work_request", "status":"REQUEST_RECORDED",
        "projectId":request.project_id, "requestId":request.request_id,
        "eventId":event.event_id, "createdUtc":event.created_utc,
        "targetGeneration":event.target_generation, "targetSha256":expected.digest,
        "taskTextSha256":protocol::digest(&request.task_text),
        "nativeSessionAction":"NONE", "deliveryProved":false,
        "naturalReviewProved":false, "taskCompletionVerified":false
        }))
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Resolution {
    project_id: String,
    request_id: String,
    expected_target_generation: u64,
    expected_target_sha256: String,
    outcome: String,
    summary: String,
    #[serde(default)]
    reason_code: Option<String>,
}

pub(crate) fn resolve(workspace: &Path, args: Value) -> Result<Value, String> {
    use catdesk_wake::store::{Phase, ResponseState, Store};
    let resolution: Resolution =
        serde_json::from_value(args).map_err(|_| "WEB_WORK_ARGUMENTS_INVALID")?;
    // Share the same exact scope, digest and bounded text validation.
    let validated = WorkRequest::parse(json!({"projectId":resolution.project_id,
        "requestId":resolution.request_id,"expectedTargetGeneration":resolution.expected_target_generation,
        "expectedTargetSha256":resolution.expected_target_sha256,"taskText":resolution.summary}))?;
    let report = matches!(resolution.outcome.as_str(), "blocked" | "in_progress");
    if (!report && !matches!(resolution.outcome.as_str(), "completed" | "retired"))
        || (report
            && resolution
                .reason_code
                .as_deref()
                .is_none_or(|code| code.len() > 128 || !protocol::valid_id(code)))
        || (!report && resolution.reason_code.is_some())
    {
        return Err("WEB_WORK_ARGUMENTS_INVALID".into());
    }
    let workspace = workspace
        .canonicalize()
        .map_err(|_| "WEB_WORK_CONTROL_UNAVAILABLE")?;
    resolve_registered_project_from_control_root(&workspace, &validated.project_id)
        .map_err(|_| "WEB_WORK_PROJECT_UNAVAILABLE")?;
    let rollover_lease =
        crate::operator_facade::acquire_web_work_lease(&workspace, &validated.project_id)?;
    let registry =
        AutonomousProjectRegistryStoreV1::open_read_only(workspace.join(".catdesk/projects"))
            .map_err(|_| "WEB_WORK_REGISTRY_UNAVAILABLE")?;
    // This reads assignment journals under the project lease only. Take the
    // shared registry lock later for the exact scope and ledger comparison.
    let checked_assignment = if !report {
        let ledger = WorkLedger::open_read_only(&workspace, &validated.project_id)?;
        let record = ledger
            .record(&validated.request_id)?
            .ok_or("WEB_WORK_REQUEST_MISSING")?;
        if record.target.generation != validated.expected_target_generation
            || record.target.digest != validated.expected_target_sha256
        {
            return Err("WEB_WORK_TARGET_CHANGED".into());
        }
        if record.phase == "OPEN" && record.task_assignment.is_some() {
            let scope =
                resolve_registered_project_from_control_root(&workspace, &validated.project_id)
                    .map_err(|_| "WEB_WORK_PROJECT_UNAVAILABLE")?;
            let wake =
                Store::open_read_only(&wake_protocol_client::wake_root_for_workspace(&workspace)?)?;
            crate::project_mcp_task::require_completed_task_continuations(&scope, &record, &wake)?;
            Some((
                record,
                crate::project_mcp_task::assignment_scope_sha256(&scope),
            ))
        } else {
            None
        }
    } else {
        None
    };
    registry.with_registration_lock(|| {
        let scope = resolve_registered_project_from_control_root(&workspace, &validated.project_id)
            .map_err(|_| "WEB_WORK_PROJECT_UNAVAILABLE")?;
        let ledger = WorkLedger::open(&workspace, &validated.project_id)?;
        let record = ledger
            .record(&validated.request_id)?
            .ok_or("WEB_WORK_REQUEST_MISSING")?;
        if record.target.generation != validated.expected_target_generation
            || record.target.digest != validated.expected_target_sha256
        {
            return Err("WEB_WORK_TARGET_CHANGED".into());
        }
        if report && record.phase == "CLOSED" {
            return Err("WEB_WORK_REQUEST_CLOSED".into());
        }
        // Replays of a durable closure never publish or reinterpret task state.
        if record.phase == "CLOSED" {
            return ledger.resolve(
                &validated.request_id,
                &record.target,
                &resolution.outcome,
                &validated.task_text,
            );
        }
        let root = wake_protocol_client::wake_root_for_workspace(&workspace)?;
        let wake = if report {
            Store::open_read_only(&root)?
        } else {
            Store::open(&root)?
        };
        rollover_lease.check_target(
            wake.config()?
                .targets
                .get(&validated.project_id)
                .ok_or("WEB_WORK_PAIRED_TARGET_REQUIRED")?,
        )?;
        if report {
            // Explicit coordinator metadata may describe a pre-delivery blocker.
            // It cannot close ownership, retire a queue item, execute or send work.
            return ledger.report(
                &validated.request_id,
                &record.target,
                &resolution.outcome,
                resolution
                    .reason_code
                    .as_deref()
                    .expect("validated report reason"),
                &validated.task_text,
            );
        }
        if record.task_assignment.is_some()
            && checked_assignment
                .as_ref()
                .is_none_or(|(checked, scope_digest)| {
                    checked != &record
                        || *scope_digest != crate::project_mcp_task::assignment_scope_sha256(&scope)
                })
        {
            return Err("WEB_WORK_ASSIGNMENT_SOURCE_CHANGED".into());
        }
        let delivery = wake.delivery(&record.event_id)?;
        if resolution.outcome == "retired"
            && delivery
                .as_ref()
                .is_none_or(|delivery| delivery.phase != Phase::Sent)
        {
            if let Some(delivery) = delivery.as_ref()
                && delivery.event.event_type == "source_review"
                && (delivery.phase == Phase::Submitting
                    || delivery.reason.as_deref() == Some("PRE_EDIT_REFUSED_NO_SEND"))
            {
                // The Store can recognize only a new, durable native pre-edit
                // refusal. Historical dispatch authorization is still required.
                ledger.verify_review_reconciliation(&delivery.event, &record.target)?;
            }
            // Archive only a known pre-submit event or a newly witnessed native
            // pre-edit refusal. Legacy/unknown SUBMITTING and SENT still refuse.
            wake.retire_stale_expected(
                &record.event_id,
                &validated.project_id,
                &record.target,
                &record.message_sha256,
            )?;
        } else {
            let delivery = delivery.ok_or("WEB_WORK_DELIVERY_REQUIRED")?;
            let timer = wake
                .timer(&record.event_id)?
                .ok_or("WEB_WORK_COMPLETED_RESPONSE_REQUIRED")?;
            if delivery.phase != Phase::Sent
                || delivery.receipt.is_none()
                || delivery.target != record.target
                || delivery.event.project_id != validated.project_id
                || !(delivery.event.event_type == "engineering_attention"
                    || (delivery.event.event_type == "source_review"
                        && ledger
                            .review_dispatch_recorded(&record, &delivery.event.audit_references)?))
                || delivery.message_digest != record.message_sha256
                || timer.event_id != record.event_id
                || timer.project_id != validated.project_id
                || timer.target_generation != record.target.generation
                || timer.target_digest != record.target.digest
                || timer.response_state != ResponseState::Complete
                || timer.completed_utc.is_none()
            {
                return Err("WEB_WORK_COMPLETED_RESPONSE_REQUIRED".into());
            }
        }
        // Exact browser progress is a prerequisite. The outcome and summary
        // remain an explicit coordinator report, not verified artifacts.
        ledger.resolve(
            &validated.request_id,
            &record.target,
            &resolution.outcome,
            &validated.task_text,
        )
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[cfg(windows)]
    pub(crate) fn assignment_fixture_for(
        id: &str,
    ) -> (
        std::path::PathBuf,
        std::path::PathBuf,
        catdesk_wake::store::Store,
        Value,
        protocol::Event,
    ) {
        assignment_fixture_with_work(id, true)
    }

    #[cfg(windows)]
    fn assignment_fixture_with_work(
        id: &str,
        prepare_work: bool,
    ) -> (
        std::path::PathBuf,
        std::path::PathBuf,
        catdesk_wake::store::Store,
        Value,
        protocol::Event,
    ) {
        use crate::delegated::autonomy_projects::{
            AutonomousProjectRegistryV1, AutonomousProjectV1,
        };
        use std::{fs, process::Command};
        let (scope, _, assignment) = crate::project_mcp_task::tests::fixture(id);
        let original_registry = fs::read(
            scope
                .control_workspace
                .join(".catdesk/projects/projects.json"),
        )
        .unwrap();
        let control = assignment.parent().unwrap().join("runtime-control");
        fs::create_dir(&control).unwrap();
        let git = |root: &Path, args: &[&str]| {
            assert!(
                Command::new("git")
                    .arg("-C")
                    .arg(root)
                    .args(args)
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        };
        git(
            &scope.project.workspace,
            &["remote", "add", "origin", &scope.project.git_identity],
        );
        let parent = assignment.parent().unwrap();
        let package = parent.join("package");
        let python = parent.join("python");
        fs::create_dir(&package).unwrap();
        fs::create_dir(&python).unwrap();
        for (name, bytes) in [
            ("CatDeskWakeHost.exe", b"inert fixture host".as_slice()),
            ("CatDeskBinagotchy.exe", b"inert fixture GUI".as_slice()),
            (
                "adapter.py",
                include_bytes!("../wake/adapter.py").as_slice(),
            ),
            (
                "wake_bridge.py",
                include_bytes!("../scripts/wake_bridge.py").as_slice(),
            ),
        ] {
            fs::write(package.join(name), bytes).unwrap();
        }
        fs::write(python.join("python.exe"), b"inert fixture Python").unwrap();
        fs::write(python.join("__init__.py"), b"").unwrap();
        catdesk_wake::development_runtime::prepare(&control, &package, &python).unwrap();
        git(&control, &["init", "-q"]);
        git(
            &control,
            &[
                "remote",
                "add",
                "origin",
                "https://example.test/catdesk.git",
            ],
        );
        let control = control.canonicalize().unwrap();
        let wake = catdesk_wake::store::Store::open(
            &wake_protocol_client::wake_root_for_workspace(&control).unwrap(),
        )
        .unwrap();
        let target = wake
            .set_target(id, 0, &format!("https://chatgpt.com/c/assignment-{id}"))
            .unwrap();
        let registry_path = control.join(".catdesk/projects/projects.json");
        fs::create_dir_all(registry_path.parent().unwrap()).unwrap();
        let mut registry: AutonomousProjectRegistryV1 =
            serde_json::from_slice(&original_registry).unwrap();
        registry.projects[0].chatgpt_target_url = Some(target.url.clone());
        registry.projects[0].chatgpt_target_sha256 = Some(target.digest.clone());
        registry.projects.push(AutonomousProjectV1 {
            project_id: "catdesk".into(),
            workspace: control.clone(),
            git_identity: "https://example.test/catdesk.git".into(),
            verification_profile: "rust_full".into(),
            codex_thread_id: None,
            chatgpt_target_url: None,
            chatgpt_target_sha256: None,
            chatgpt_target_history: vec![],
        });
        fs::write(registry_path, serde_json::to_vec(&registry).unwrap()).unwrap();
        let event_id = format!("web-work-{}", protocol::digest(&format!("{id}\0request-a")));
        let mut value: Value = serde_json::from_slice(&fs::read(&assignment).unwrap()).unwrap();
        value["webWork"] = json!({"requestId":"request-a","eventId":event_id});
        fs::write(&assignment, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
        let event = protocol::Event {
            schema_version: 1,
            event_id: event_id.clone(),
            project_id: id.into(),
            event_type: "engineering_attention".into(),
            created_utc: now(),
            message: "Controlled assigned-work source".into(),
            target_generation: target.generation,
            audit_references: vec![],
        };
        if prepare_work {
            WorkLedger::open(&control, id)
                .unwrap()
                .prepare(
                    "request-a",
                    &event_id,
                    &protocol::digest(&event.message),
                    &target,
                )
                .unwrap();
        }
        let args = json!({"projectId":id,"requestId":"request-a","sourceEventId":event_id,"expectedTargetGeneration":target.generation,"expectedTargetSha256":target.digest,"assignmentSha256":protocol::digest(&fs::read_to_string(&assignment).unwrap())});
        (control, assignment, wake, args, event)
    }

    #[cfg(windows)]
    fn assignment_fixture() -> (
        std::path::PathBuf,
        std::path::PathBuf,
        catdesk_wake::store::Store,
        Value,
        protocol::Event,
    ) {
        assignment_fixture_for("alpha")
    }

    #[cfg(windows)]
    #[test]
    fn witnessed_pre_edit_retirement_requires_historical_dispatch_and_never_authorizes_retry() {
        use crate::web_work_state::{ReviewGrantRequest, ReviewMessageIdentity};
        use catdesk_wake::store::Phase;
        use std::fs;

        let (control, _, wake, _, mut event) = assignment_fixture_with_work("alpha", false);
        let target = wake.config().unwrap().targets["alpha"].clone();
        let ledger = WorkLedger::open(&control, "alpha").unwrap();
        let identity = ReviewMessageIdentity {
            request_id: "request-a".into(),
            event_id: event.event_id.clone(),
            message_sha256: protocol::digest(&event.message),
            review_key: "a".repeat(64),
        };
        let at = now();
        ledger
            .authorize_review(
                ReviewGrantRequest {
                    grant_id: "pre-edit-fixture".into(),
                    category: "READ_ONLY_SOURCE_REVIEW".into(),
                    target: target.clone(),
                    expires_utc: at + 600,
                    max_messages: 1,
                    max_execution_seconds: 160,
                    approval_evidence_sha256: "b".repeat(64),
                    messages: vec![identity.clone()],
                    unused_messages_from_grant: None,
                },
                at,
            )
            .unwrap();
        let permit = ledger
            .reserve_review("pre-edit-fixture", &identity, &target, at)
            .unwrap();
        ledger
            .prepare(
                &identity.request_id,
                &identity.event_id,
                &identity.message_sha256,
                &target,
            )
            .unwrap();
        event.event_type = "source_review".into();
        event.audit_references = vec!["catdesk-review-v1:pre-edit-fixture".into()];
        wake.publish(&event).unwrap();
        let host = wake.host_lock().unwrap();
        let claimed = wake.claim(&event, &host).unwrap();
        let delivery = wake
            .transition(
                &event.event_id,
                &claimed.owner,
                Phase::Submitting,
                None,
                None,
            )
            .unwrap();
        drop(host);

        // Synthetic terminal evidence exists only in this disposable fixture.
        // Wake's scoped-runtime tests separately exercise the actual producer.
        let logs = wake.root().join("logs");
        let marker_path = logs.join(format!("submission-start-{}.json", event.event_id));
        let marker_bytes = fs::read(&marker_path).unwrap();
        let marker: Value = serde_json::from_slice(&marker_bytes).unwrap();
        let proof_path = logs.join(format!("pre-edit-refusal-{}.json", event.event_id));
        let proof = json!({"schemaVersion":1,"eventId":event.event_id,"projectId":"alpha",
            "owner":delivery.owner,"target":target,"messageDigest":identity.message_sha256,
            "submissionStartedUtc":marker["startedUtc"],"recordedUtc":now(),
            "frame":{"stage":"ATTENTION","reason":"CONVERSATION_DRAFT_INSERT_UNVERIFIED_PRE_STRUCTURE",
                "preEditRefusal":{"schemaVersion":1,"eventId":event.event_id,"projectId":"alpha",
                    "targetGeneration":target.generation,"targetDigest":target.digest,
                    "messageDigest":identity.message_sha256,"nativeInputAttempted":false,
                    "composerStructure":{"schemaVersion":1,"reason":"ATTRIBUTE_STYLE","nodesExamined":2}}}});
        let proof_bytes = serde_json::to_vec(&proof).unwrap();
        fs::write(&proof_path, &proof_bytes).unwrap();
        let resolution = json!({"projectId":"alpha","requestId":"request-a",
            "expectedTargetGeneration":target.generation,"expectedTargetSha256":target.digest,
            "outcome":"retired","summary":"Confirmed native pre-edit refusal; no retry"});
        assert_eq!(
            resolve(&control, resolution.clone()).unwrap_err(),
            "WEB_REVIEW_RECONCILE_DISPATCH_REQUIRED"
        );
        ledger.mark_review_dispatch_started(&permit, now()).unwrap();
        let ledger_path = control.join(".catdesk/web-work/alpha.json");
        let before: Value = serde_json::from_slice(&fs::read(&ledger_path).unwrap()).unwrap();
        let host = wake.host_lock().unwrap();
        assert_eq!(
            resolve(&control, resolution.clone()).unwrap_err(),
            "HOST_ALREADY_RUNNING"
        );
        drop(host);
        let mut foreign = proof.clone();
        foreign["frame"]["preEditRefusal"]["projectId"] = json!("beta");
        fs::write(&proof_path, serde_json::to_vec(&foreign).unwrap()).unwrap();
        assert!(resolve(&control, resolution.clone()).is_err());
        fs::remove_file(&proof_path).unwrap();
        assert!(resolve(&control, resolution.clone()).is_err());
        assert_eq!(
            wake.delivery(&event.event_id).unwrap().unwrap().phase,
            Phase::Submitting
        );
        assert_eq!(ledger.record("request-a").unwrap().unwrap().phase, "OPEN");
        fs::write(&proof_path, &proof_bytes).unwrap();

        let closed = resolve(&control, resolution.clone()).unwrap();
        assert_eq!(closed["phase"], "CLOSED");
        assert_eq!(closed["outcome"], "retired");
        assert_eq!(closed["taskCompletionVerified"], false);
        assert_eq!(resolve(&control, resolution).unwrap(), closed);
        assert_eq!(
            wake.delivery(&event.event_id).unwrap().unwrap().phase,
            Phase::Stale
        );
        assert!(
            wake.delivery(&event.event_id)
                .unwrap()
                .unwrap()
                .receipt
                .is_none()
        );
        assert!(wake.timer(&event.event_id).unwrap().is_none());
        assert!(wake.events().unwrap().is_empty());
        assert_eq!(fs::read(&marker_path).unwrap(), marker_bytes);
        assert_eq!(fs::read(&proof_path).unwrap(), proof_bytes);
        let after: Value = serde_json::from_slice(&fs::read(&ledger_path).unwrap()).unwrap();
        assert_eq!(
            before["reviewAuthorizations"],
            after["reviewAuthorizations"]
        );
        assert!(wake.retry_pre_submit(&event.event_id).is_err());
        assert!(ledger.require_ordinary_request("request-a").is_err());
        assert!(!control.join(".catdesk/project-mcp-tasks").exists());
    }

    #[cfg(windows)]
    #[test]
    fn operator_can_retire_an_associated_unstarted_request() {
        use catdesk_wake::store::Phase;
        let (control, assignment, wake, pins, event) = assignment_fixture();
        wake.publish(&event).unwrap();
        associate(&control, pins, &assignment).unwrap();
        let ledger = WorkLedger::open_read_only(&control, "alpha").unwrap();
        let before = ledger.record("request-a").unwrap().unwrap();
        let task = control.join(".catdesk/project-mcp-tasks/alpha/task-fixture");
        let original_assignment = std::fs::read(task.join("assignment.json")).unwrap();
        assert!(!task.join("journal").exists());
        assert!(!task.join("execution-grant.json").exists());
        let resolution = json!({"projectId":"alpha","requestId":"request-a",
            "expectedTargetGeneration":before.target.generation,
            "expectedTargetSha256":before.target.digest,
            "outcome":"retired","summary":"Withdraw the unused assignment"});
        let closed = resolve(&control, resolution.clone()).unwrap();
        assert_eq!(closed["phase"], "CLOSED");
        assert_eq!(closed["outcome"], "retired");
        assert_eq!(resolve(&control, resolution).unwrap(), closed);
        let after = ledger.record("request-a").unwrap().unwrap();
        assert_eq!(after.task_assignment, before.task_assignment);
        assert_eq!(after.event_id, before.event_id);
        assert_eq!(
            std::fs::read(task.join("assignment.json")).unwrap(),
            original_assignment
        );
        assert!(!task.join("journal").exists());
        let delivery = wake.delivery(&event.event_id).unwrap().unwrap();
        assert_eq!(delivery.phase, Phase::Stale);
        assert_eq!(delivery.event, event);
        assert!(delivery.receipt.is_none());
        assert!(wake.timer(&event.event_id).unwrap().is_none());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn operator_assignment_requires_publication_then_exact_sent_source_and_never_launches() {
        use catdesk_wake::store::{Phase, Receipt};
        let (control, assignment, wake, args, event) = assignment_fixture();
        assert_eq!(
            associate(&control, args.clone(), &assignment).unwrap_err(),
            "WEB_WORK_SOURCE_PUBLICATION_REQUIRED"
        );
        assert!(!control.join(".catdesk/project-mcp-tasks").exists());
        wake.publish(&event).unwrap();
        let associated = associate(&control, args.clone(), &assignment).unwrap();
        assert_eq!(associated["status"], "ASSOCIATED_ONLY");
        assert_eq!(associated["launchAuthorized"], false);
        assert_eq!(
            resume_prepare(&control, args.clone()).unwrap_err(),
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
        let target = wake.config().unwrap().targets["alpha"].clone();
        let receipt = Receipt {
            schema_version: 1,
            event_id: event.event_id.clone(),
            target_generation: target.generation,
            target_digest: target.digest,
            message_digest: protocol::digest(&event.message),
            sent_utc: now(),
            evidence: "EXACT_USER_MESSAGE_APPENDED".into(),
        };
        wake.record_exact_receipt_timer(&event.event_id, &receipt)
            .unwrap();
        wake.transition(
            &event.event_id,
            &claimed.owner,
            Phase::Sent,
            Some(receipt),
            None,
        )
        .unwrap();
        drop(host);
        let prepared = resume_prepare(&control, args.clone()).unwrap();
        assert_eq!(prepared["status"], "PREPARED_ONLY");
        assert_eq!(prepared["launchAuthorized"], false);
        let scope = resolve_registered_project_from_control_root(&control, "alpha").unwrap();
        let task = crate::project_mcp_task::ProjectTask::open_with_budget(&scope, &assignment, 60)
            .unwrap();
        assert_eq!(
            resume_prepare(&control, args.clone()).unwrap_err(),
            "WEB_ROLLOVER_PROJECT_BUSY"
        );
        let read = json!({"taskId":"task-fixture","callId":"read-once","tool":"read","arguments":{"path":"src/lib.rs"}});
        let registry_path = control.join(".catdesk/projects/projects.json");
        let registration = std::fs::read(&registry_path).unwrap();
        for (key, value) in [
            ("codexThreadId", json!("other-native-owner")),
            ("verificationProfile", json!("web_only_v1")),
        ] {
            let mut changed: Value = serde_json::from_slice(&registration).unwrap();
            changed["projects"][0][key] = value;
            std::fs::write(&registry_path, serde_json::to_vec(&changed).unwrap()).unwrap();
            assert_eq!(
                task.execute(read.clone()).await.unwrap_err(),
                "PROJECT_TASK_REGISTRATION_CHANGED"
            );
            std::fs::write(&registry_path, &registration).unwrap();
        }
        task.execute(read.clone()).await.unwrap();
        task.close().await.unwrap();
        let prepared_again = resume_prepare(&control, args).unwrap();
        assert_eq!(
            prepared_again["assignmentSha256"],
            prepared["assignmentSha256"]
        );
        assert_eq!(prepared_again["journaledCallCount"], 1);
        let reopened =
            crate::project_mcp_task::ProjectTask::open_with_budget(&scope, &assignment, 60)
                .unwrap();
        assert_eq!(
            reopened.execute(read.clone()).await.unwrap_err(),
            "PROJECT_TASK_CALL_ALREADY_COMPLETED"
        );
        let old = wake.config().unwrap().targets["alpha"].clone();
        // Same-URL set_target is intentionally idempotent. A supported URL
        // round trip produces a genuinely newer generation with that same URL.
        let intermediate = wake
            .set_target(
                "alpha",
                old.generation,
                "https://chatgpt.com/c/assignment-intermediate",
            )
            .unwrap();
        wake.set_target("alpha", intermediate.generation, &old.url)
            .unwrap();
        assert_eq!(
            reopened.execute(read).await.unwrap_err(),
            "WEB_WORK_CONTINUATION_SOURCE_REQUIRED"
        );
        reopened.close().await.unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn continuation_releases_only_fenced_delivery_lease_and_keeps_native_route_guards() {
        for operation in [
            "context-deliver-continuation",
            "context-deliver-clarification",
            "context-deliver-transport-clarification",
            "context-deliver-serving-recovery",
            "context-deliver-route-probe",
        ] {
            verify_continuation_handoff(operation);
        }
    }

    #[cfg(windows)]
    fn verify_continuation_handoff(operation: &str) {
        use catdesk_wake::store::{Phase, Receipt};
        let (control, assignment, wake, args, source) = assignment_fixture();
        wake.publish(&source).unwrap();
        associate(&control, args.clone(), &assignment).unwrap();
        let target = wake.config().unwrap().targets["alpha"].clone();
        let host = wake.host_lock().unwrap();
        let claimed = wake.claim(&source, &host).unwrap();
        wake.transition(
            &source.event_id,
            &claimed.owner,
            Phase::Submitting,
            None,
            None,
        )
        .unwrap();
        let receipt = Receipt {
            schema_version: 1,
            event_id: source.event_id.clone(),
            target_generation: target.generation,
            target_digest: target.digest.clone(),
            message_digest: protocol::digest(&source.message),
            sent_utc: now(),
            evidence: "EXACT_USER_MESSAGE_APPENDED".into(),
        };
        wake.record_exact_receipt_timer(&source.event_id, &receipt)
            .unwrap();
        wake.transition(
            &source.event_id,
            &claimed.owner,
            Phase::Sent,
            Some(receipt),
            None,
        )
        .unwrap();
        wake.complete_timer(&source.event_id).unwrap();
        // All evidence and code below belongs to a disposable fixture; no browser/native writer.
        let continuation = protocol::Event {
            schema_version: 1,
            event_id: "scoped-continuation".into(),
            project_id: "alpha".into(),
            event_type: "engineering_attention".into(),
            created_utc: now(),
            message: "Continue exact delivered context".into(),
            target_generation: target.generation,
            audit_references: vec![],
        }
        .with_wake_metadata(protocol::WakeMetadata {
            purpose: protocol::WakePurpose::NewTask,
            source_event_id: source.event_id.clone(),
            source_turn_id: format!("initial-context-{}", "a".repeat(64)),
            priority: 0,
            expires_utc: now() + 600,
        })
        .unwrap();
        wake.publish(&continuation).unwrap();
        let claimed = wake.claim(&continuation, &host).unwrap();
        let lease_is_busy = || {
            assert!(matches!(
                crate::operator_facade::acquire_web_work_lease(&control, "alpha"),
                Err(e) if e == "WEB_ROLLOVER_PROJECT_BUSY"
            ))
        };
        let result = context_action_using(
            &control,
            args,
            operation,
            |_, _, expected, _, check, handoff| {
                lease_is_busy();
                check()?;
                if operation == "context-deliver-continuation" {
                    let lock = std::fs::OpenOptions::new()
                        .read(true)
                        .write(true)
                        .open(wake.root().join("transaction.lock"))
                        .unwrap();
                    lock.lock().unwrap();
                    let result = check();
                    drop(lock);
                    assert_eq!(result.unwrap_err(), "WEB_TARGET_WAKE_CONFIG_BUSY");
                    lease_is_busy();
                    check()?;
                }
                assert!(handoff(&continuation, expected).is_err()); // CLAIMED is too early.
                lease_is_busy();
                wake.transition(
                    &continuation.event_id,
                    &claimed.owner,
                    Phase::Submitting,
                    None,
                    None,
                )?;
                let mut foreign = continuation.clone();
                foreign.project_id = "beta".into();
                assert_eq!(
                    handoff(&foreign, expected).unwrap_err(),
                    "WEB_TASK_CONTEXT_HANDOFF_INVALID"
                );
                let wrong = protocol::Target::new(expected.generation + 1, expected.url.clone())?;
                assert_eq!(
                    handoff(&continuation, &wrong).unwrap_err(),
                    "WEB_TASK_CONTEXT_HANDOFF_INVALID"
                );
                lease_is_busy();
                handoff(&continuation, expected)?;
                let native = crate::operator_facade::acquire_web_work_lease(&control, "alpha")?;
                // The browser can continue observing while the native route holds its normal fence.
                check()?;
                assert_eq!(
                    handoff(&continuation, expected).unwrap_err(),
                    "WEB_TASK_CONTEXT_HANDOFF_INVALID"
                );
                let path = control.join(".catdesk/projects/projects.json");
                let bytes = std::fs::read(&path).unwrap();
                let mut changed: Value = serde_json::from_slice(&bytes).unwrap();
                changed["projects"][0]["codexThreadId"] = json!("foreign-native-owner");
                std::fs::write(&path, serde_json::to_vec(&changed).unwrap()).unwrap();
                assert_eq!(
                    check().unwrap_err(),
                    "WEB_WORK_PROJECT_REGISTRATION_CHANGED"
                );
                std::fs::write(&path, bytes).unwrap();
                check()?;
                drop(native);
                Ok(json!({"status":"FIXTURE_HANDOFF_VERIFIED"}))
            },
        )
        .unwrap();
        assert_eq!(result["status"], "FIXTURE_HANDOFF_VERIFIED");
        assert!(crate::operator_facade::acquire_web_work_lease(&control, "alpha").is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn same_url_generation_change_and_native_owner_change_refuse_without_rebinding_work() {
        use std::fs;
        let (control, assignment, wake, args, event) = assignment_fixture();
        wake.publish(&event).unwrap();
        associate(&control, args.clone(), &assignment).unwrap();
        let ledger = WorkLedger::open(&control, "alpha").unwrap();
        let original = ledger.record("request-a").unwrap().unwrap();
        let old = wake.config().unwrap().targets["alpha"].clone();
        let intermediate = wake
            .set_target(
                "alpha",
                old.generation,
                "https://chatgpt.com/c/assignment-intermediate",
            )
            .unwrap();
        wake.set_target("alpha", intermediate.generation, &old.url)
            .unwrap();
        assert_eq!(
            resume_prepare(&control, args.clone()).unwrap_err(),
            "WEB_CONTEXT_TARGET_CHANGED"
        );
        assert_eq!(ledger.record("request-a").unwrap().unwrap(), original);
        let mut refreshed = args;
        refreshed["expectedTargetGeneration"] = json!(intermediate.generation + 1);
        assert_eq!(
            resume_prepare(&control, refreshed).unwrap_err(),
            "WEB_WORK_CONTINUATION_SOURCE_REQUIRED"
        );
        let path = control.join(".catdesk/projects/projects.json");
        let mut registry: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        registry["projects"][0]["codexThreadId"] = json!("new-native-owner");
        fs::write(path, serde_json::to_vec(&registry).unwrap()).unwrap();
        assert_eq!(ledger.record("request-a").unwrap().unwrap(), original);
    }

    fn args() -> Value {
        json!({"projectId":"alpha","requestId":"request-1",
            "expectedTargetGeneration":1,"expectedTargetSha256":"a".repeat(64),
            "taskText":"Review the existing progress and continue the assigned test."})
    }

    #[test]
    fn bounded_request_rejects_extra_fields_and_unsafe_scope_before_state_access() {
        for (key, value) in [
            ("workspace", json!("C:/other")),
            ("conversationUrl", json!("https://chatgpt.com/c/other")),
            ("projectId", json!("../other")),
            ("requestId", json!("")),
            ("expectedTargetGeneration", json!(0)),
            ("expectedTargetSha256", json!("A".repeat(64))),
            ("taskText", json!(" ")),
            ("taskText", json!("x\0y")),
            ("taskText", json!("é".repeat(513))),
        ] {
            let mut input = args();
            input[key] = value;
            assert_eq!(
                WorkRequest::parse(input).err().unwrap(),
                "WEB_WORK_ARGUMENTS_INVALID"
            );
        }
        let mut missing = args();
        missing.as_object_mut().unwrap().remove("requestId");
        assert!(WorkRequest::parse(missing).is_err());
    }

    #[test]
    fn durable_request_identity_is_project_scoped_and_text_stays_bounded() {
        let first = WorkRequest::parse(args()).unwrap();
        let same = WorkRequest::parse(args()).unwrap();
        assert_eq!(first.event_id(), same.event_id());
        let mut other_args = args();
        other_args["projectId"] = json!("beta");
        let other = WorkRequest::parse(other_args).unwrap();
        assert_ne!(first.event_id(), other.event_id());
        let mut largest = args();
        largest["projectId"] = json!("p".repeat(128));
        largest["requestId"] = json!("r".repeat(128));
        largest["taskText"] = json!("x".repeat(1024));
        let largest = WorkRequest::parse(largest).unwrap();
        assert!(largest.message().unwrap().len() <= 2048);
        assert!(protocol::valid_id(&largest.event_id()));
        let mut whitespace = args();
        whitespace["taskText"] = json!("Inspect\n  existing\twork.");
        assert_eq!(
            WorkRequest::parse(whitespace).unwrap().task_text,
            "Inspect existing work."
        );
    }
}
