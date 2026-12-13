//! Receipt-only recovery of a completed scoped checkpoint on the existing
//! private-context continuation path. It never executes a task tool itself.
use super::*;
use catdesk_wake::{
    protocol::WakePurpose,
    store::{Phase, Receipt, ResponseState, Store},
};

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CheckpointRecovery {
    schema_version: u32,
    reference: Reference,
    prior_continuation_receipt: Receipt,
    checkpoint: Value,
}

fn proof(
    scope: &ResolvedProjectScopeV1,
    record: &crate::web_work_state::WorkRecord,
    target: &Target,
    store: &Store,
) -> Result<(CheckpointRecovery, PathBuf), String> {
    let (reference, payload, root) = load(scope, record, target)?;
    if payload.context.get("nativeQueue").is_some() {
        return Err("WEB_TASK_CHECKPOINT_DIRECT_TASK_REQUIRED".into());
    }
    if state(&root, &reference)?.phase != "SENT" {
        return Err("WEB_TASK_CONTEXT_RECEIPT_REQUIRED".into());
    }
    let id = continuation_identity(&reference, record)?;
    let prior = store
        .delivery(&id)?
        .ok_or("WEB_TASK_CONTEXT_PRIOR_CONTINUATION_REQUIRED")?;
    let receipt = prior
        .receipt
        .clone()
        .ok_or("WEB_TASK_CONTEXT_PRIOR_CONTINUATION_REQUIRED")?;
    let selection = json!({"projectId":scope.project.project_id,"requestId":record.request_id,
        "sourceEventId":record.event_id,"assignmentSha256":reference.assignment.assignment_sha256,
        "taskId":reference.assignment.task_id,"expectedTargetGeneration":target.generation,
        "expectedTargetSha256":target.digest});
    let metadata = prior
        .event
        .wake_metadata()?
        .ok_or("WEB_TASK_CONTEXT_PRIOR_CONTINUATION_REQUIRED")?;
    if prior.phase != Phase::Sent
        || prior.target != *target
        || prior.event.project_id != scope.project.project_id
        || prior.event.target_generation != target.generation
        || prior.event.message != continuation_message(&reference.message_sha256, &selection, None)
        || metadata.purpose != WakePurpose::NewTask
        || metadata.source_event_id != record.event_id
        || metadata.source_turn_id != format!("initial-context-{}", reference.storage_id)
        || receipt.schema_version != 1
        || receipt.event_id != id
        || receipt.target_generation != target.generation
        || receipt.target_digest != target.digest
        || receipt.message_digest != digest(&prior.event.message)
        || receipt.evidence != "EXACT_USER_MESSAGE_APPENDED"
        || receipt.sent_utc == 0
        || store.timer(&id)?.is_none_or(|timer| {
            timer.response_state != ResponseState::Complete
                || timer.completed_utc.is_none()
                || timer.event_id != id
                || timer.project_id != scope.project.project_id
                || timer.target_generation != target.generation
                || timer.target_digest != target.digest
        })
    {
        return Err("WEB_TASK_CONTEXT_PRIOR_CONTINUATION_REQUIRED".into());
    }
    let checkpoint = git_checkpoint::verified_checkpoint_receipt(scope, record)?;
    Ok((
        CheckpointRecovery {
            schema_version: 1,
            reference,
            prior_continuation_receipt: receipt,
            checkpoint,
        },
        root,
    ))
}

fn encoded(value: &CheckpointRecovery) -> Result<Vec<u8>, String> {
    serde_json::to_vec(value).map_err(|_| "WEB_TASK_CONTEXT_INVALID".into())
}

fn message(value: &CheckpointRecovery) -> String {
    let r = &value.reference;
    let receipt = &value.checkpoint["receipt"];
    let call = receipt["callId"].as_str().expect("verified receipt call");
    let identity = digest(call);
    format!(
        "CatDesk verified checkpoint receipt for original project {}/{} task {}. Original private context USER SHA-256={} and assignment SHA-256={} still apply. Checkpoint call {} completed as CHECKPOINTED at commit {} with tree {}; receipt SHA-256={}. All assigned verification receipts passed with cleanup proved, and current Git state matches this checkpoint. Preserve every completed or unknown call. Do not repeat the checkpoint, edit, verification or any prior submission. Using only this task's original private context and v5 connection, call wake.manual_end_turn once with fresh callId checkpoint-wake-{} and arguments {{\"sourceTurnId\":\"checkpoint-{}\",\"priority\":1,\"ttlSeconds\":3600}}. If a Wake is already recorded, preserve it and stop. End the turn after the queue receipt. On the delivered self-Wake, confirm this checkpoint and finish without another Wake. Report any refusal and keep the execution key private.",
        r.project_id,
        r.request_id,
        r.assignment.task_id,
        r.message_sha256,
        r.assignment.assignment_sha256,
        call,
        receipt["commit"].as_str().expect("verified commit"),
        receipt["tree"].as_str().expect("verified tree"),
        value.checkpoint["receiptSha256"]
            .as_str()
            .expect("verified receipt hash"),
        identity,
        identity
    )
}

pub(super) fn validate(
    scope: &ResolvedProjectScopeV1,
    record: &crate::web_work_state::WorkRecord,
    target: &Target,
    store: &Store,
) -> Result<(), String> {
    let (value, root) = proof(scope, record, target, store)?;
    if read_assignment_bytes(&root.join("checkpoint-recovery.json"))? != encoded(&value)? {
        return Err("WEB_TASK_CONTEXT_CHECKPOINT_CHANGED".into());
    }
    Ok(())
}

pub(super) fn queue(
    scope: &ResolvedProjectScopeV1,
    record: &crate::web_work_state::WorkRecord,
    target: &Target,
    store: &Store,
) -> Result<Value, String> {
    let (value, root) = proof(scope, record, target, store)?;
    let bytes = encoded(&value)?;
    exact_file(&root.join("checkpoint-recovery.json"), &bytes)?;
    let proof_sha = digest(std::str::from_utf8(&bytes).map_err(|_| "WEB_TASK_CONTEXT_INVALID")?);
    let event = store.produce_expected_wake(
        &scope.project.project_id,
        &message(&value),
        target,
        catdesk_wake::store::WakeIntent {
            purpose: WakePurpose::NewTask,
            source_event_id: &record.event_id,
            source_turn_id: &format!("initial-context-{proof_sha}"),
            priority: 0,
            ttl_seconds: 600,
        },
    )?;
    let delivery = store.delivery(&event.event_id)?;
    Ok(
        json!({"status":"TASK_CHECKPOINT_RECEIPT_QUEUED","projectId":scope.project.project_id,
        "requestId":record.request_id,"taskId":value.reference.assignment.task_id,"eventId":event.event_id,
        "messageSha256":digest(&event.message),"checkpoint":value.checkpoint["receipt"]["commit"],
        "targetGeneration":target.generation,"targetSha256":target.digest,"deliveryPhase":delivery.as_ref().map(|v|&v.phase),
        "queueOnly":true,"newGrantCreated":false,"nativeSessionAction":"NONE","taskCompleted":false,
        "executionKeyDisclosed":false}),
    )
}

#[cfg(all(test, windows))]
pub(super) mod tests {
    use super::*;
    use crate::delegated::journal::{ToolCallRecordV1, ToolMutationKind};

    fn finish(store: &Store, event: &catdesk_wake::protocol::Event, complete: bool) {
        let owner = store.host_lock().unwrap();
        let claimed = store.claim(event, &owner).unwrap();
        store
            .transition(
                &event.event_id,
                owner.owner(),
                Phase::Submitting,
                None,
                None,
            )
            .unwrap();
        let receipt = Receipt {
            schema_version: 1,
            event_id: event.event_id.clone(),
            target_generation: claimed.target.generation,
            target_digest: claimed.target.digest,
            message_digest: digest(&event.message),
            sent_utc: catdesk_wake::store::now(),
            evidence: "EXACT_USER_MESSAGE_APPENDED".into(),
        };
        store
            .record_exact_receipt_timer(&event.event_id, &receipt)
            .unwrap();
        store
            .transition(
                &event.event_id,
                owner.owner(),
                Phase::Sent,
                Some(receipt),
                None,
            )
            .unwrap();
        if complete {
            store.complete_timer(&event.event_id).unwrap();
        }
    }

    fn fixture() -> (
        ResolvedProjectScopeV1,
        crate::web_work_state::WorkRecord,
        Store,
        Value,
    ) {
        let (control, assignment, store, mut pins, source) =
            crate::web_work::tests::assignment_fixture_for("alpha");
        let mut value: Value = serde_json::from_slice(&fs::read(&assignment).unwrap()).unwrap();
        value["checkpointPaths"] = json!(["src/lib.rs"]);
        value["contract"]["allowedCommandProfiles"] = json!(["check"]);
        value["commandProfiles"] = json!([{"id":"check","argv":[PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/cmd.exe")],"timeoutSeconds":10}]);
        let bytes = serde_json::to_vec(&value).unwrap();
        fs::write(&assignment, &bytes).unwrap();
        pins["assignmentSha256"] = json!(digest(std::str::from_utf8(&bytes).unwrap()));
        store.publish(&source).unwrap();
        crate::web_work::associate(&control, pins.clone(), &assignment).unwrap();
        finish(&store, &source, true);
        crate::web_work::execution_permission_with_git_capabilities(
            &control,
            pins.clone(),
            false,
            true,
            None,
            true,
            false,
        )
        .unwrap();
        let scope =
            crate::delegated::autonomy_projects::resolve_registered_project_from_control_root(
                &control, "alpha",
            )
            .unwrap();
        let record = crate::web_work_state::WorkLedger::open(&control, "alpha")
            .unwrap()
            .record("request-a")
            .unwrap()
            .unwrap();
        super::super::tests::sent(&scope, &record, &store);
        (scope, record, store, pins)
    }

    async fn checkpoint(
        scope: &ResolvedProjectScopeV1,
        record: &crate::web_work_state::WorkRecord,
    ) -> PathBuf {
        let link = record.task_assignment.as_ref().unwrap();
        let dir = task_directory(scope, &link.task_id, false).unwrap();
        let task = ProjectTask::open(scope, &dir.join("assignment.json")).unwrap();
        let args = |id: &str, tool: &str, arguments: Value| json!({"taskId":link.task_id,"callId":id,"tool":tool,"arguments":arguments});
        task.execute(args("preview","patch.preview",json!({"patchId":"patch","operations":[{"path":"src/lib.rs","old":"{ 1 }","new":"{ 2 }"}]}))).await.unwrap();
        task.execute(args("apply", "patch.apply", json!({"patchId":"patch"})))
            .await
            .unwrap();
        git_checkpoint::tests::verified(&task, "verified", true);
        task.execute(args(
            "checkpoint",
            "git.checkpoint",
            json!({"verificationCallIds":["verified"]}),
        ))
        .await
        .unwrap();
        drop(task);
        dir
    }

    fn queued_event(store: &Store, value: &Value) -> catdesk_wake::protocol::Event {
        catdesk_wake::store::read(
            &store
                .root()
                .join("queue")
                .join(format!("{}.json", value["eventId"].as_str().unwrap())),
        )
        .unwrap()
    }

    fn cleanup(scope: ResolvedProjectScopeV1, store: Store) {
        let root = scope.control_workspace.parent().unwrap().to_path_buf();
        assert_eq!(
            root.parent(),
            Some(std::env::temp_dir().canonicalize().unwrap().as_path())
        );
        assert!(
            root.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("project-task-")
        );
        drop(scope);
        drop(store);
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn checkpoint_notice_requires_completed_prior_turn_and_preserves_original_authority() {
        let (scope, record, store, pins) = fixture();
        assert!(queue(&scope, &record, &record.target, &store).is_err());
        let prior =
            super::super::queue_continuation(&scope, &record, &record.target, &store).unwrap();
        let prior = queued_event(&store, &prior);
        finish(&store, &prior, false);
        assert!(queue(&scope, &record, &record.target, &store).is_err());
        store.complete_timer(&prior.event_id).unwrap();
        assert!(queue(&scope, &record, &record.target, &store).is_err());
        let dir = checkpoint(&scope, &record).await;
        let (reference, _, root) = load(&scope, &record, &record.target).unwrap();
        let paths = [
            dir.join("assignment.json"),
            dir.join("execution-grant.json"),
            root.join("initial-payload.json"),
            root.join("initial-delivery.json"),
        ];
        let before: Vec<_> = paths.iter().map(|p| fs::read(p).unwrap()).collect();
        let value = crate::web_work::context_action(
            &scope.control_workspace,
            pins.clone(),
            "context-resume-serving",
        )
        .unwrap();
        assert_eq!(value["status"], "TASK_CHECKPOINT_RECEIPT_QUEUED");
        assert_eq!(value["newGrantCreated"], false);
        validate(&scope, &record, &record.target, &store).unwrap();
        assert_eq!(
            value,
            queue(&scope, &record, &record.target, &store).unwrap()
        );
        let notice = queued_event(&store, &value);
        assert_ne!(notice.event_id, prior.event_id);
        assert!(notice.message.contains("wake.manual_end_turn once"));
        assert!(notice.message.contains(&reference.message_sha256));
        let (_, payload, _) = load(&scope, &record, &record.target).unwrap();
        assert!(
            !notice
                .message
                .contains(payload.context["executionKey"].as_str().unwrap())
        );
        let owner = store.host_lock().unwrap();
        store.claim(&notice, &owner).unwrap();
        store
            .transition(
                &notice.event_id,
                owner.owner(),
                Phase::Submitting,
                None,
                None,
            )
            .unwrap();
        drop(owner);
        let repeated = queue(&scope, &record, &record.target, &store).unwrap();
        assert_eq!(repeated["eventId"], value["eventId"]);
        assert_eq!(repeated["deliveryPhase"], "SUBMITTING");
        assert_eq!(
            before,
            paths
                .iter()
                .map(|p| fs::read(p).unwrap())
                .collect::<Vec<_>>()
        );
        cleanup(scope, store);
    }

    #[tokio::test]
    async fn checkpoint_notice_refuses_changed_verification_worktree_grant_and_uncertain_call() {
        let (scope, record, store, _) = fixture();
        let prior =
            super::super::queue_continuation(&scope, &record, &record.target, &store).unwrap();
        finish(&store, &queued_event(&store, &prior), true);
        let dir = checkpoint(&scope, &record).await;
        queue(&scope, &record, &record.target, &store).unwrap();
        let verified = dir
            .join("command-results")
            .join(format!("{}.json", digest("verified")));
        let original = fs::read(&verified).unwrap();
        fs::write(&verified, b"{}").unwrap();
        assert!(validate(&scope, &record, &record.target, &store).is_err());
        fs::write(&verified, &original).unwrap();
        let inspected = inspect_assignment(&scope, &dir.join("assignment.json"), 180).unwrap();
        let source = inspected.root.join("src/lib.rs");
        let original = fs::read(&source).unwrap();
        fs::write(&source, b"pub fn value() -> u32 { 3 }\n").unwrap();
        assert!(validate(&scope, &record, &record.target, &store).is_err());
        fs::write(&source, &original).unwrap();
        let grant = dir.join("execution-grant.json");
        let original = fs::read(&grant).unwrap();
        fs::write(&grant, b"{}").unwrap();
        assert!(validate(&scope, &record, &record.target, &store).is_err());
        fs::write(&grant, &original).unwrap();
        validate(&scope, &record, &record.target, &store).unwrap();
        let journal = DelegatedJournal::open(dir.join("journal")).unwrap();
        let run = RunId::new("task-fixture").unwrap();
        journal
            .record_tool_call_requested(ToolCallRecordV1 {
                schema_version: 1,
                run_id: run.clone(),
                tool_call_id: ToolCallId::new("uncertain").unwrap(),
                tool_name: "read".into(),
                request_hash: "x".into(),
                arguments_hash: "x".into(),
                mutation_kind: ToolMutationKind::ReadOnly,
                status: ToolCallStatus::Requested,
                result_hash: None,
                outcome_summary: None,
            })
            .unwrap();
        assert!(validate(&scope, &record, &record.target, &store).is_err());
        cleanup(scope, store);
    }

    pub(crate) async fn with_waiting_coding_turn(
        check: impl FnOnce(&Path, &Store, &str, &catdesk_wake::protocol::Event),
    ) {
        let (scope, record, store, pins) = fixture();
        let prior =
            super::super::queue_continuation(&scope, &record, &record.target, &store).unwrap();
        let event = queued_event(&store, &prior);
        finish(&store, &event, false);
        checkpoint(&scope, &record).await;
        let (_, payload, _) = load(&scope, &record, &record.target).unwrap();
        let wake = crate::web_work::manual_wake(
            &scope.control_workspace,
            pins,
            payload.context["executionKey"].as_str().unwrap(),
            "task-fixture",
            "waiting-wake",
            json!({"sourceTurnId":"waiting-turn","priority":1,"ttlSeconds":600}),
        )
        .unwrap();
        check(
            &scope.control_workspace,
            &store,
            &event.event_id,
            &queued_event(&store, &wake),
        );
        cleanup(scope, store);
    }

    #[tokio::test]
    async fn checkpoint_notice_refuses_recorded_wake_and_changed_target() {
        let (scope, record, store, pins) = fixture();
        let prior =
            super::super::queue_continuation(&scope, &record, &record.target, &store).unwrap();
        finish(&store, &queued_event(&store, &prior), true);
        let dir = checkpoint(&scope, &record).await;
        let wrong = Target::new(record.target.generation + 1, record.target.url.clone()).unwrap();
        assert!(queue(&scope, &record, &wrong, &store).is_err());
        let (_, payload, _) = load(&scope, &record, &record.target).unwrap();
        let before = fs::read(dir.join("execution-grant.json")).unwrap();
        let wake = crate::web_work::manual_wake(
            &scope.control_workspace,
            pins,
            payload.context["executionKey"].as_str().unwrap(),
            "task-fixture",
            "actual-wake",
            json!({"sourceTurnId":"checkpoint-turn","priority":1,"ttlSeconds":600}),
        )
        .unwrap();
        assert_eq!(wake["deliveryProved"], false);
        let id = prior["eventId"].as_str().unwrap();
        let waiting =
            super::super::waiting_self_wake(&scope, &record, &record.target, &store, id).unwrap();
        assert_eq!(waiting.event_id, wake["eventId"].as_str().unwrap());
        assert!(
            super::super::waiting_self_wake(&scope, &record, &record.target, &store, "foreign")
                .is_err()
        );
        assert!(super::super::waiting_self_wake(&scope, &record, &wrong, &store, id).is_err());
        assert_eq!(
            queue(&scope, &record, &record.target, &store).unwrap_err(),
            "WEB_TASK_CHECKPOINT_WAKE_ALREADY_RECORDED"
        );
        assert_eq!(before, fs::read(dir.join("execution-grant.json")).unwrap());
        cleanup(scope, store);
    }

    #[tokio::test]
    async fn checkpoint_notice_passes_native_admission_before_any_browser_connection() {
        let (scope, record, store, _) = fixture();
        let prior =
            super::super::queue_continuation(&scope, &record, &record.target, &store).unwrap();
        finish(&store, &queued_event(&store, &prior), true);
        checkpoint(&scope, &record).await;
        let value = queue(&scope, &record, &record.target, &store).unwrap();
        let notice = queued_event(&store, &value);
        let stopped = std::cell::Cell::new(0);
        let guard = || {
            let n = stopped.get() + 1;
            stopped.set(n);
            if n >= 3 {
                Err("CHECKPOINT_TEST_STOP_BEFORE_BROWSER".into())
            } else {
                Ok(())
            }
        };
        let result = catdesk_wake::runtime::run_scoped_task_continuation_handoff(
            &store,
            &notice,
            &record.target,
            180,
            &mut |_, _| panic!("test must stop before submit"),
            &guard,
            &mut |_, _| panic!("test must stop before handoff"),
        );
        assert_eq!(result.unwrap_err(), "CHECKPOINT_TEST_STOP_BEFORE_BROWSER");
        assert_eq!(stopped.get(), 3);
        let observed = store.delivery(&notice.event_id).unwrap().unwrap();
        assert_eq!(observed.phase, Phase::Attention);
        assert!(observed.receipt.is_none());
        assert!(store.timer(&notice.event_id).unwrap().is_none());
        cleanup(scope, store);
    }
}
