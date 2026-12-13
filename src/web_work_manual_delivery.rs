//! One completed task-journal intent through the existing bounded sender.
use super::*;
use catdesk_wake::{
    protocol::{Event, Target},
    runtime,
    store::{ManualWakeRecovery, Store, read},
};

#[derive(Clone, Copy)]
enum Selection<'a> {
    Exact {
        request_id: &'a str,
        call_id: &'a str,
        event_id: &'a str,
    },
    Next,
    Automatic,
}

pub(crate) fn deliver(
    workspace: &Path,
    project: &str,
    request_id: &str,
    call_id: &str,
    event_id: &str,
) -> Result<Value, String> {
    deliver_selected(
        workspace,
        project,
        Selection::Exact {
            request_id,
            call_id,
            event_id,
        },
    )
}

pub(crate) fn deliver_next(workspace: &Path, project: &str) -> Result<Value, String> {
    deliver_selected(workspace, project, Selection::Next)
}

/// Retain the existing automation owner's cancellation/revocation guard across
/// the durable handoff. All CLI delivery and no-replay checks remain shared.
pub(crate) fn deliver_next_guarded(
    workspace: &Path,
    project: &str,
    keep_running: &dyn Fn() -> Result<(), String>,
) -> Result<Value, String> {
    deliver_selected_guarded(workspace, project, Selection::Automatic, keep_running)
}

pub(crate) fn retire_expired(
    workspace: &Path,
    project: &str,
    request_id: &str,
    call_id: &str,
    event_id: &str,
) -> Result<Value, String> {
    retire_with_refusal(workspace, project, request_id, call_id, event_id, None)
}

pub(crate) fn retire_with_refusal(
    workspace: &Path,
    project: &str,
    request_id: &str,
    call_id: &str,
    event_id: &str,
    expected: Option<&str>,
) -> Result<Value, String> {
    if ![project, request_id, call_id, event_id]
        .into_iter()
        .all(protocol::valid_id)
    {
        return Err("WEB_WORK_ARGUMENTS_INVALID".into());
    }
    let prepared = PreparedProjectScopeV1::resolve(workspace, project)
        .map_err(|_| "WEB_WORK_PROJECT_UNAVAILABLE")?;
    let lease = crate::operator_facade::acquire_web_work_lease(workspace, project)?;
    let ledger = WorkLedger::open_read_only(workspace, project)?;
    let record = ledger
        .record(request_id)?
        .ok_or("WEB_WORK_REQUEST_MISSING")?;
    ledger.require_ordinary_request(request_id)?;
    let paired = mcp::operator_read_project_web_target(workspace, project)
        .map_err(|_| "WEB_WORK_PAIRED_TARGET_REQUIRED")?
        .ok_or("WEB_WORK_PAIRED_TARGET_REQUIRED")?;
    let target = Target::new(paired.generation, paired.url)?;
    lease.check_source_task(&record.target, &target, &record.event_id)?;
    require_assignment_source(workspace, project, &record, record.target == target)?;
    let wake = Store::open(&wake_protocol_client::wake_root_for_workspace(workspace)?)?;
    catdesk_wake::development_runtime::validate_selected_target_isolation(
        workspace,
        wake.root(),
        &target.url,
    )?;
    let event = match wake.delivery(event_id)? {
        Some(delivery) => delivery.event,
        None => wake
            .unclaimed_task_manual_wake(event_id, project, &target)?
            .ok_or("TASK_MANUAL_WAKE_RETIREMENT_UNPROVEN")?,
    };
    crate::project_mcp_task::require_retirable_task_manual_wake(
        prepared.scope(),
        &record,
        &target,
        &event,
        call_id,
    )?;
    let registry =
        AutonomousProjectRegistryStoreV1::open_read_only(workspace.join(".catdesk/projects"))
            .map_err(|_| "WEB_WORK_REGISTRY_UNAVAILABLE")?;
    registry.with_registration_lock(|| {
        prepared
            .revalidate_registration()
            .map_err(|_| "WEB_WORK_PROJECT_REGISTRATION_CHANGED")?;
        if ledger.record(request_id)?.as_ref() != Some(&record)
            || prepared.scope().project.chatgpt_target_url.as_deref() != Some(target.url.as_str())
            || prepared.scope().project.chatgpt_target_sha256.as_deref()
                != Some(target.digest.as_str())
        {
            return Err("WEB_WORK_DELIVERY_SELECTION_CHANGED".into());
        }
        lease.check_source_task(&record.target, &target, &record.event_id)?;
        if let Some(hash) = expected {
            wake.retire_refused_task_expiry(&event, &target, hash)?;
        } else {
            wake.retire_expired_task_manual_wake(&event, &target)?;
        }
        let delivery = wake
            .delivery(event_id)?
            .ok_or("TASK_MANUAL_WAKE_RETIREMENT_UNPROVEN")?;
        if !wake.expired_task_manual_wake_archived(&delivery)? {
            return Err("TASK_MANUAL_WAKE_RETIREMENT_UNPROVEN".into());
        }
        Ok(
            json!({"status":"TASK_WAKE_EXPIRED_UNSUBMITTED","projectId":project,
            "requestId":request_id,"taskCallId":call_id,"eventId":event_id,
            "taskRemainsOpen":true,"deliveryProved":false}),
        )
    })
}

/// Prepare the exact journaled Wake after a proved pre-submission refusal.
/// Reuse normal delivery admission, with a local no-send action as the sender.
pub(crate) fn recover_pre_submit(
    workspace: &Path,
    project: &str,
    request_id: &str,
    call_id: &str,
    event_id: &str,
    kind: ManualWakeRecovery,
    expected_sha256: &str,
) -> Result<Value, String> {
    deliver_with_sender(
        workspace,
        project,
        Selection::Exact {
            request_id,
            call_id,
            event_id,
        },
        |wake, event, target, before, _, _| {
            let _host = wake.host_lock()?;
            let _browser = runtime::acquire_browser_quiescence(wake)?;
            before(event, target)?;
            let prior = wake
                .delivery(event_id)?
                .ok_or("WEB_WORK_DELIVERY_MISSING")?;
            if prior.event != *event || prior.target != *target {
                return Err("WEB_TASK_MANUAL_WAKE_SELECTION_CHANGED".into());
            }
            let (action, recovered) = match kind {
                ManualWakeRecovery::Startup => (
                    "web_work_manual_wake_retry_startup",
                    wake.retry_task_manual_wake_startup_expected(&prior, expected_sha256)?,
                ),
                ManualWakeRecovery::Pairing => (
                    "web_work_manual_wake_recover_pairing",
                    wake.recover_task_manual_wake_pairing_expected(&prior, expected_sha256)?,
                ),
            };
            Ok(json!({"action":action,"projectId":project,
                "eventId":event_id,"phase":recovered.phase,"priorDeliverySha256":expected_sha256,
                "priorEvidencePreserved":true,"browserStarted":false,"sendAttempted":false,
                "hostStarted":false,"receiptCreated":false}))
        },
    )
}

fn deliver_selected(
    workspace: &Path,
    project: &str,
    selection: Selection<'_>,
) -> Result<Value, String> {
    deliver_selected_guarded(workspace, project, selection, &|| Ok(()))
}

fn deliver_selected_guarded(
    workspace: &Path,
    project: &str,
    selection: Selection<'_>,
    keep_running: &dyn Fn() -> Result<(), String>,
) -> Result<Value, String> {
    deliver_with_sender_guarded(
        workspace,
        project,
        selection,
        keep_running,
        |store, event, target, before, keep, handoff| {
            runtime::run_scoped_manual_end_turn_handoff(
                store, event, target, 180, before, keep, handoff,
            )
        },
    )
}

fn deliver_with_sender(
    workspace: &Path,
    project: &str,
    selection: Selection<'_>,
    send: impl FnOnce(
        &Store,
        &Event,
        &Target,
        &mut dyn FnMut(&Event, &Target) -> Result<(), String>,
        &dyn Fn() -> Result<(), String>,
        &mut dyn FnMut(&Event, &Target) -> Result<(), String>,
    ) -> Result<Value, String>,
) -> Result<Value, String> {
    deliver_with_sender_guarded(workspace, project, selection, &|| Ok(()), send)
}

fn deliver_with_sender_guarded(
    workspace: &Path,
    project: &str,
    selection: Selection<'_>,
    keep_running: &dyn Fn() -> Result<(), String>,
    send: impl FnOnce(
        &Store,
        &Event,
        &Target,
        &mut dyn FnMut(&Event, &Target) -> Result<(), String>,
        &dyn Fn() -> Result<(), String>,
        &mut dyn FnMut(&Event, &Target) -> Result<(), String>,
    ) -> Result<Value, String>,
) -> Result<Value, String> {
    keep_running()?;
    if !protocol::valid_id(project)
        || matches!(selection, Selection::Exact { request_id, call_id, event_id }
        if ![request_id, call_id, event_id].into_iter().all(protocol::valid_id))
    {
        return Err("WEB_WORK_ARGUMENTS_INVALID".into());
    }
    let prepared = PreparedProjectScopeV1::resolve(workspace, project)
        .map_err(|_| "WEB_WORK_PROJECT_UNAVAILABLE")?;
    let lease = crate::operator_facade::acquire_web_work_lease(workspace, project)?;
    let ledger = WorkLedger::open_read_only(workspace, project)?;
    let record = match selection {
        Selection::Exact { request_id, .. } => ledger.record(request_id)?,
        Selection::Next | Selection::Automatic => ledger.active_record()?,
    }
    .ok_or("WEB_WORK_REQUEST_MISSING")?;
    let request_id = record.request_id.as_str();
    ledger.require_ordinary_request(request_id)?;
    // A writer can acquire the Wake transaction after the scheduler's first
    // target read. Only this pre-claim read can defer automatic admission.
    // Missing, changed or invalid bindings still require attention.
    let paired = mcp::operator_read_project_web_target_diagnosed(workspace, project)
        .map_err(|failure| {
            if matches!(selection, Selection::Automatic)
                && failure.code == "WEB_TARGET_WAKE_CONFIG_BUSY"
            {
                failure.code
            } else {
                "WEB_WORK_PAIRED_TARGET_REQUIRED"
            }
        })?
        .ok_or("WEB_WORK_PAIRED_TARGET_REQUIRED")?;
    let target = Target::new(paired.generation, paired.url)?;
    lease.check_source_task(&record.target, &target, &record.event_id)?;
    if matches!(selection, Selection::Automatic)
        && crate::project_mcp_task::awaiting_task_journal(prepared.scope(), &record)?
    {
        // A published invitation can be awaiting its first delivery. Once a
        // delivery exists, retain the usual receipt requirement, even on a wait.
        let wake =
            Store::open_read_only(&wake_protocol_client::wake_root_for_workspace(workspace)?)?;
        let require_sent = record.target == target && wake.delivery(&record.event_id)?.is_some();
        require_assignment_source(workspace, project, &record, require_sent)?;
        keep_running()?;
        return Ok(json!({"status":"AWAITING_TASK_JOURNAL","browserAction":"NONE"}));
    }
    require_assignment_source(workspace, project, &record, record.target == target)?;
    let wake = Store::open(&wake_protocol_client::wake_root_for_workspace(workspace)?)?;
    let (call_id, event) = match selection {
        Selection::Exact {
            call_id, event_id, ..
        } => {
            let event: Event = match wake.delivery(event_id)? {
                Some(delivery) => delivery.event,
                None => read(&wake.root().join("queue").join(format!("{event_id}.json")))?,
            };
            if event.event_id != event_id {
                return Err("WEB_TASK_MANUAL_WAKE_SELECTION_CHANGED".into());
            }
            (call_id.to_owned(), event)
        }
        Selection::Next | Selection::Automatic => {
            crate::project_mcp_task::next_manual_wake(prepared.scope(), &record, &target, &wake)?
        }
    };
    let call_id = call_id.as_str();
    let event_id = event.event_id.as_str();
    catdesk_wake::development_runtime::validate_selected_target_isolation(
        workspace,
        wake.root(),
        &target.url,
    )?;
    let held = std::cell::RefCell::new(Some(lease));
    let guard = || {
        keep_running()?;
        if let Some(lease) = held.borrow().as_ref() {
            lease.check_source_task(&record.target, &target, &record.event_id)?;
        }
        mcp::with_current_project_web_target(
            workspace,
            project,
            target.generation,
            &target.digest,
            |_, current| {
                prepared
                    .revalidate_registration()
                    .map_err(|_| "WEB_WORK_PROJECT_REGISTRATION_CHANGED")?;
                if current.url != target.url || ledger.record(request_id)?.as_ref() != Some(&record)
                {
                    return Err("WEB_WORK_DELIVERY_SELECTION_CHANGED".into());
                }
                ledger.require_ordinary_request(request_id)?;
                execution_lane::require_owner(workspace, project, &record)?;
                crate::project_mcp_task::authorize_manual_wake_delivery(
                    prepared.scope(),
                    &record,
                    &target,
                    &event,
                    call_id,
                    held.borrow().is_some(),
                )
            },
        )
    };
    guard()?;
    crate::project_mcp_task::require_manual_wake_checkpoint(prepared.scope(), &record)?;
    let mut before = |actual: &Event, actual_target: &Target| {
        guard()?;
        if actual != &event || actual_target != &target {
            return Err("WEB_TASK_MANUAL_WAKE_SELECTION_CHANGED".into());
        }
        crate::project_mcp_task::require_manual_wake_checkpoint(prepared.scope(), &record)
    };
    let mut handoff = |actual: &Event, actual_target: &Target| {
        if actual != &event || actual_target != &target {
            return Err("WEB_TASK_MANUAL_WAKE_SELECTION_CHANGED".into());
        }
        let delivery = wake
            .delivery(event_id)?
            .ok_or("WEB_TASK_MANUAL_WAKE_HANDOFF_UNPROVEN")?;
        if delivery.event != event || delivery.target != target {
            return Err("WEB_TASK_MANUAL_WAKE_HANDOFF_UNPROVEN".into());
        }
        wake.require_submitting_witness(&delivery)?;
        guard()?;
        held.borrow_mut()
            .take()
            .ok_or("WEB_TASK_MANUAL_WAKE_HANDOFF_UNPROVEN")?;
        Ok(())
    };
    let result = send(&wake, &event, &target, &mut before, &guard, &mut handoff)?;
    Ok(finish_delivery_result(result, request_id, call_id))
}

fn finish_delivery_result(mut result: Value, request_id: &str, call_id: &str) -> Value {
    // The exact native refusal shape retains exit2. Success attribution must
    // not decorate it into an unrecognized, apparently successful CLI result.
    if runtime::is_scoped_work_timeout(&result) {
        return result;
    }
    result["requestId"] = json!(request_id);
    result["taskCallId"] = json!(call_id);
    result["taskCompletionVerified"] = json!(false);
    result["nativeSessionAction"] = json!("NONE");
    result
}

#[cfg(all(test, windows))]
pub(crate) fn fixture_manual_submission_fence(
    workspace: &Path,
    project: &str,
) -> Result<Value, String> {
    deliver_with_sender(
        workspace,
        project,
        Selection::Next,
        |wake, event, target, before, keep, handoff| {
            before(event, target)?;
            let owner = wake.host_lock()?;
            wake.claim(event, &owner)?;
            // End the inert sender at the same durable cut as an interrupted
            // browser adapter. No browser or USER submission runs in this test.
            let delivery = wake.transition(
                &event.event_id,
                owner.owner(),
                catdesk_wake::store::Phase::Submitting,
                None,
                None,
            )?;
            handoff(event, target)?;
            keep()?;
            Ok(json!({"phase":delivery.phase,"eventId":event.event_id}))
        },
    )
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use catdesk_wake::store::{Phase, Receipt, WakeIntent};

    #[test]
    fn automatic_manual_wake_guard_stops_before_scope_state_or_browser() {
        let root =
            std::env::temp_dir().join(format!("catdesk-manual-cancel-{}", uuid::Uuid::new_v4()));
        assert!(!root.exists());
        assert_eq!(
            deliver_next_guarded(&root, "alpha", &|| Err("WEB_AUTO_OWNER_STOPPED".into()))
                .unwrap_err(),
            "WEB_AUTO_OWNER_STOPPED"
        );
        assert!(!root.exists());
    }

    #[test]
    fn manual_wake_delivery_timeout_preserves_exact_refusal_for_exit2() {
        let timeout = json!({"action":"scoped_manual_end_turn_run", "status":"attention", "errorCode":"SCOPED_REVIEW_TIMEOUT",
            "projectId":"alpha", "eventId":"wake-intent-fixture", "targetGeneration":1, "targetDigest":"a".repeat(64),
            "messageSha256":"b".repeat(64), "deliveryPhase":"ATTENTION", "receiptPresent":false,
            "submissionOutcome":"UNKNOWN", "retryAuthorized":false, "nativeGrantCreatedBySender":false, "workResolved":false,
            "diagnosis":{"schemaVersion":1,"lastAdapterStage":"READINESS_OBSERVED","elapsedMs":180001,
                "maximumSeconds":180,"guardCheckCalls":5,"guardCheckMaxMs":3,"beforeSubmitCalls":0,
                "beforeSubmitMaxMs":0,"timingCapped":false}});
        assert!(runtime::is_scoped_work_timeout(&timeout));
        let output = finish_delivery_result(timeout.clone(), "request-a", "wake-one");
        assert_eq!(output, timeout);
        assert!(runtime::is_scoped_work_timeout(&output));
        assert!(output.get("taskCompletionVerified").is_none());
        let success = finish_delivery_result(json!({"phase":"TEST_SENT"}), "request-a", "wake-one");
        assert_eq!(success["requestId"], "request-a");
        assert_eq!(success["taskCallId"], "wake-one");
        assert_eq!(success["taskCompletionVerified"], false);
    }

    #[test]
    fn manual_wake_delivery_retains_lease_until_fence_then_allows_scoped_task_progress() {
        recovery_case(ManualWakeRecovery::Startup, "BROWSER_ADAPTER_START_FAILED");
    }

    #[test]
    fn manual_wake_pairing_recovery_requires_exact_original_proof() {
        recovery_case(
            ManualWakeRecovery::Pairing,
            "WEB_CONTEXT_PAIRED_TARGET_REQUIRED",
        );
    }

    #[test]
    fn manual_wake_config_contention_recovery_requires_exact_original_proof() {
        for reason in ["CONFIG_LOCK_BUSY", "WEB_TARGET_WAKE_CONFIG_BUSY"] {
            recovery_case(ManualWakeRecovery::Pairing, reason);
        }
    }

    fn recovery_case(kind: ManualWakeRecovery, reason: &'static str) {
        let (purpose, other) = match kind {
            ManualWakeRecovery::Startup => (
                "TASK_MANUAL_WAKE_STARTUP_RETRY_PRIOR_DELIVERY",
                ManualWakeRecovery::Pairing,
            ),
            ManualWakeRecovery::Pairing => (
                "TASK_MANUAL_WAKE_PAIRING_PRIOR_DELIVERY",
                ManualWakeRecovery::Startup,
            ),
        };
        let (control, assignment, wake, pins, source) =
            crate::web_work::tests::assignment_fixture_for("alpha");
        wake.publish(&source).unwrap();
        crate::web_work::associate(&control, pins.clone(), &assignment).unwrap();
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
        wake.transition(
            &source.event_id,
            &claimed.owner,
            Phase::Sent,
            Some(receipt.clone()),
            None,
        )
        .unwrap();
        wake.record_exact_receipt_timer(&source.event_id, &receipt)
            .unwrap();
        wake.complete_timer(&source.event_id).unwrap();
        drop(host);
        let grant =
            crate::web_work::execution_permission_with_manual_wake(&control, pins, false, true)
                .unwrap();
        let waiting = deliver_next_guarded(&control, "alpha", &|| Ok(())).unwrap();
        assert_eq!(waiting["status"], "AWAITING_TASK_JOURNAL");
        assert_eq!(waiting["browserAction"], "NONE");
        let key: String = serde_json::from_slice(
            &std::fs::read(grant["executionKeyFile"].as_str().unwrap()).unwrap(),
        )
        .unwrap();
        let prepared = PreparedProjectScopeV1::resolve(&control, "alpha").unwrap();
        let record = WorkLedger::open_read_only(&control, "alpha")
            .unwrap()
            .record("request-a")
            .unwrap()
            .unwrap();
        let queue = |call_id, turn_id| {
            let request = crate::project_mcp_task::ManualWakeRequest::parse(
                json!({"sourceTurnId":turn_id,"priority":1,"ttlSeconds":600}),
            )
            .unwrap();
            crate::project_mcp_task::journal_manual_wake(
                prepared.scope(),
                &record,
                &key,
                call_id,
                &request,
                &target,
                || {
                    wake.produce_expected_wake(
                        "alpha",
                        &wake_protocol_client::registered_manual_wake_message(
                            "alpha",
                            "request-a",
                            "task-fixture",
                            &source.event_id,
                            turn_id,
                        ),
                        &target,
                        WakeIntent {
                            purpose: protocol::WakePurpose::ManualEndTurn,
                            source_event_id: &source.event_id,
                            source_turn_id: turn_id,
                            priority: 1,
                            ttl_seconds: 600,
                        },
                    )
                },
            )
            .unwrap()
        };
        let older = queue("wake-older", "earlier-turn");
        let published = queue("wake-one", "done-turn");
        let event_id = published["eventId"].as_str().unwrap();
        let older_id = older["eventId"].as_str().unwrap();
        let resolution = json!({"projectId":"alpha","requestId":"request-a",
            "expectedTargetGeneration":target.generation,"expectedTargetSha256":target.digest,
            "outcome":"completed","summary":"Verified task fixture"});
        let mut retirement = resolution.clone();
        retirement["outcome"] = json!("retired");
        let assert_pending = || {
            for terminal in [&resolution, &retirement] {
                assert_eq!(
                    crate::web_work::resolve(&control, terminal.clone()).unwrap_err(),
                    "WEB_WORK_CONTINUATION_PENDING"
                );
            }
            assert_eq!(
                WorkLedger::open_read_only(&control, "alpha")
                    .unwrap()
                    .record("request-a")
                    .unwrap(),
                Some(record.clone())
            );
        };
        assert_pending();
        let older_event: Event =
            read(&wake.root().join("queue").join(format!("{older_id}.json"))).unwrap();

        let forbidden_sender = |_: &Store,
                                _: &Event,
                                _: &Target,
                                _: &mut dyn FnMut(&Event, &Target) -> Result<(), String>,
                                _: &dyn Fn() -> Result<(), String>,
                                _: &mut dyn FnMut(&Event, &Target) -> Result<(), String>|
         -> Result<Value, String> {
            panic!("a held or ambiguous Wake must not start a sender")
        };
        assert_eq!(
            deliver_with_sender(&control, "alpha", Selection::Next, forbidden_sender).unwrap_err(),
            "WEB_TASK_MANUAL_WAKE_MULTIPLE_PENDING",
        );
        assert!(wake.delivery(event_id).unwrap().is_none());

        let host = wake.host_lock().unwrap();
        let prior = wake.claim(&older_event, &host).unwrap();
        let prior = wake
            .transition(older_id, &prior.owner, Phase::Submitting, None, None)
            .unwrap();
        drop(host);
        assert_eq!(
            deliver_with_sender(&control, "alpha", Selection::Next, forbidden_sender).unwrap_err(),
            "WEB_TASK_MANUAL_WAKE_DELIVERY_HELD",
        );
        assert_eq!(wake.delivery(older_id).unwrap(), Some(prior.clone()));
        assert!(wake.delivery(event_id).unwrap().is_none());

        // A synthetic receipt resolves the older event so the other exact
        // call becomes the sole candidate. No real browser is used.
        let receipt = Receipt {
            schema_version: 1,
            event_id: older_id.into(),
            target_generation: prior.target.generation,
            target_digest: prior.target.digest.clone(),
            message_digest: prior.message_digest.clone(),
            sent_utc: now(),
            evidence: "EXACT_USER_MESSAGE_APPENDED".into(),
        };
        wake.record_exact_receipt_timer(older_id, &receipt).unwrap();
        wake.transition(older_id, &prior.owner, Phase::Sent, Some(receipt), None)
            .unwrap();
        wake.complete_timer(older_id).unwrap();
        // A connector retry can record another completed call for the same
        // semantic turn. Both journal rows refer to the original event.
        let alias = queue("wake-one-retry", "done-turn");
        assert_eq!(alias, published);
        let journal = crate::delegated::journal::DelegatedJournal::open(
            &control.join(".catdesk/project-mcp-tasks/alpha/task-fixture/journal"),
        )
        .unwrap();
        let journal_file = journal
            .run_dir(&crate::delegated::contracts::RunId::new("task-fixture").unwrap())
            .unwrap()
            .join("tool_calls.json");
        let journal_bytes = std::fs::read(&journal_file).unwrap();
        let mut mismatched: Value = serde_json::from_slice(&journal_bytes).unwrap();
        mismatched["wake-one-retry"]["resultHash"] = json!("different-result");
        std::fs::write(&journal_file, serde_json::to_vec(&mismatched).unwrap()).unwrap();
        assert_eq!(
            deliver_with_sender(&control, "alpha", Selection::Next, forbidden_sender).unwrap_err(),
            "WEB_TASK_MANUAL_WAKE_SELECTION_CHANGED"
        );
        assert!(wake.delivery(event_id).unwrap().is_none());
        std::fs::write(&journal_file, &journal_bytes).unwrap();
        let unrelated = wake.root().join("queue/unrelated-fixture.json");
        std::fs::write(&unrelated, b"unrelated corrupt queue object").unwrap();

        let queue_path = wake.root().join("queue").join(format!("{event_id}.json"));
        let original_queue = std::fs::read(&queue_path).unwrap();
        let delivery_path = wake
            .root()
            .join("deliveries")
            .join(format!("{event_id}.json"));
        let prior_hash = || {
            use sha2::{Digest, Sha256};
            format!(
                "{:x}",
                Sha256::digest(std::fs::read(&delivery_path).unwrap())
            )
        };
        let recovery = |actual_call: &str, hash: &str| {
            recover_pre_submit(
                &control,
                "alpha",
                "request-a",
                actual_call,
                event_id,
                kind,
                hash,
            )
        };
        {
            let owner = wake.host_lock().unwrap();
            wake.claim(&serde_json::from_slice(&original_queue).unwrap(), &owner)
                .unwrap();
            wake.transition(
                event_id,
                owner.owner(),
                Phase::Attention,
                None,
                Some(reason.into()),
            )
            .unwrap();
            assert!(recovery("wake-one", &prior_hash()).is_err());
        }
        let original_delivery = std::fs::read(&delivery_path).unwrap();
        let exact_hash = prior_hash();
        assert!(
            recover_pre_submit(
                &control,
                "alpha",
                "request-a",
                "wake-one",
                event_id,
                other,
                &exact_hash
            )
            .is_err()
        );
        assert_eq!(
            wake.retry_pre_submit(event_id).unwrap_err(),
            "TASK_MANUAL_WAKE_SCOPED_RETRY_REQUIRED"
        );
        assert_eq!(
            recovery("wrong-call", &exact_hash).unwrap_err(),
            "WEB_TASK_MANUAL_WAKE_CALL_UNPROVEN"
        );
        assert_eq!(
            recovery("wake-one", &"0".repeat(64)).unwrap_err(),
            "SUBMISSION_RETRY_CAS_CHANGED"
        );
        let witness = wake
            .root()
            .join("logs")
            .join(format!("submission-start-{event_id}.json"));
        std::fs::write(&witness, b"unresolved fixture witness").unwrap();
        assert_eq!(
            recovery("wake-one", &exact_hash).unwrap_err(),
            "SUBMISSION_RETRY_REFUSED"
        );
        assert_eq!(std::fs::read(&delivery_path).unwrap(), original_delivery);
        std::fs::remove_file(witness).unwrap();
        let recovered = recovery("wake-one", &exact_hash).unwrap();
        assert_eq!(recovered["phase"], "CLAIMED");
        assert_eq!(recovered["sendAttempted"], false);
        assert_eq!(recovered["browserStarted"], false);
        assert_eq!(recovered["receiptCreated"], false);
        assert_eq!(std::fs::read(queue_path).unwrap(), original_queue);
        let evidence: Value = read(
            &wake
                .root()
                .join("logs")
                .join(format!("pre-submit-retry-{event_id}-{exact_hash}.json")),
        )
        .unwrap();
        assert_eq!(evidence["purpose"], purpose);
        assert_eq!(evidence["deliverySha256"], exact_hash);
        assert_eq!(
            evidence["delivery"],
            serde_json::from_slice::<Value>(&original_delivery).unwrap()
        );
        assert!(recovery("wake-one", &exact_hash).is_err());
        assert!(wake.timer(event_id).unwrap().is_none());

        let output = deliver_with_sender(
            &control,
            "alpha",
            Selection::Automatic,
            |store, event, target, before, keep, handoff| {
                before(event, target)?;
                assert!(crate::operator_facade::acquire_web_work_lease(&control, "alpha").is_err());
                assert!(
                    handoff(event, target).is_err(),
                    "unfenced delivery must retain the task lease"
                );
                assert!(crate::operator_facade::acquire_web_work_lease(&control, "alpha").is_err());
                let host = store.host_lock()?;
                let delivery = store.claim(event, &host)?;
                store.transition(
                    &event.event_id,
                    &delivery.owner,
                    Phase::Submitting,
                    None,
                    None,
                )?;
                handoff(event, target)?;
                let task_lease = crate::operator_facade::acquire_web_work_lease(&control, "alpha")?;
                // A real continued scoped call creates this Requested row only
                // after handoff. The sender guard must not cancel that progress.
                use crate::delegated::{
                    contracts::{RunId, ToolCallId},
                    journal::{
                        DelegatedJournal, ToolCallRecordV1, ToolCallStatus, ToolMutationKind,
                    },
                };
                let root = control.join(".catdesk/project-mcp-tasks/alpha/task-fixture/journal");
                let journal = DelegatedJournal::open(&root).unwrap();
                let run = RunId::new("task-fixture").unwrap();
                journal
                    .record_tool_call_requested(ToolCallRecordV1 {
                        schema_version: 1,
                        run_id: run,
                        tool_call_id: ToolCallId::new("continued-read").unwrap(),
                        tool_name: "read".into(),
                        request_hash: "x".into(),
                        arguments_hash: "x".into(),
                        mutation_kind: ToolMutationKind::ReadOnly,
                        status: ToolCallStatus::Requested,
                        result_hash: None,
                        outcome_summary: None,
                    })
                    .unwrap();
                keep()?;
                assert!(
                    handoff(event, target).is_err(),
                    "a handoff is released exactly once"
                );
                drop(task_lease);
                Ok(json!({"phase":"TEST_FENCED_NO_BROWSER_NO_SEND"}))
            },
        )
        .unwrap();
        assert_eq!(output["taskCompletionVerified"], false);
        assert_eq!(output["requestId"], "request-a");
        assert_eq!(output["taskCallId"], "wake-one");
        assert_eq!(
            std::fs::read(unrelated).unwrap(),
            b"unrelated corrupt queue object"
        );
        assert_eq!(
            wake.delivery(event_id).unwrap().unwrap().phase,
            Phase::Submitting
        );
        assert!(wake.delivery(event_id).unwrap().unwrap().receipt.is_none());
        assert!(recovery("wake-one", &prior_hash()).is_err());
        assert_eq!(
            wake.delivery(event_id).unwrap().unwrap().phase,
            Phase::Submitting
        );
        assert_eq!(
            crate::web_work::resolve(&control, resolution.clone()).unwrap_err(),
            "PROJECT_TASK_RECOVERY_REQUIRED"
        );
        assert_eq!(
            crate::web_work::resolve(&control, retirement.clone()).unwrap_err(),
            "PROJECT_TASK_RECOVERY_REQUIRED"
        );
        use crate::delegated::{
            contracts::{RunId, ToolCallId},
            journal::{DelegatedJournal, ToolCallStatus},
        };
        let journal = DelegatedJournal::open(
            &control.join(".catdesk/project-mcp-tasks/alpha/task-fixture/journal"),
        )
        .unwrap();
        journal
            .transition_tool_call(
                &RunId::new("task-fixture").unwrap(),
                &ToolCallId::new("continued-read").unwrap(),
                ToolCallStatus::Failed,
                None,
                Some("Fixture call ended without an effect".into()),
            )
            .unwrap();
        assert_pending();
        let submitting = wake.delivery(event_id).unwrap().unwrap();
        crate::project_mcp_task::require_journaled_manual_wake(
            prepared.scope(),
            &record,
            &submitting,
        )
        .unwrap();
        let journal_bytes = std::fs::read(&journal_file).unwrap();
        let mut mismatched: Value = serde_json::from_slice(&journal_bytes).unwrap();
        mismatched["wake-one-retry"]["resultHash"] = json!("different-result");
        std::fs::write(&journal_file, serde_json::to_vec(&mismatched).unwrap()).unwrap();
        assert_eq!(
            crate::project_mcp_task::require_journaled_manual_wake(
                prepared.scope(),
                &record,
                &submitting,
            )
            .unwrap_err(),
            "WEB_TASK_MANUAL_WAKE_SELECTION_CHANGED"
        );
        assert_eq!(wake.delivery(event_id).unwrap(), Some(submitting.clone()));
        std::fs::write(&journal_file, &journal_bytes).unwrap();
        let mut wrong_message = submitting.clone();
        wrong_message.event.message.push_str(" unexpected text");
        assert_eq!(
            crate::project_mcp_task::require_journaled_manual_wake(
                prepared.scope(),
                &record,
                &wrong_message
            )
            .unwrap_err(),
            "WEB_TASK_MANUAL_WAKE_SELECTION_CHANGED"
        );
        let receipt = Receipt {
            schema_version: 1,
            event_id: event_id.into(),
            target_generation: target.generation,
            target_digest: target.digest.clone(),
            message_digest: submitting.message_digest.clone(),
            sent_utc: now(),
            evidence: "EXACT_USER_MESSAGE_APPENDED".into(),
        };
        wake.record_exact_receipt_timer(event_id, &receipt).unwrap();
        wake.reconcile_task_continuation_sent_expected(event_id, receipt, &submitting)
            .unwrap();
        assert_pending();
        wake.complete_timer(event_id).unwrap();
        let closed = crate::web_work::resolve(&control, retirement.clone()).unwrap();
        assert_eq!(closed["phase"], "CLOSED");
        assert_eq!(closed["outcome"], "retired");
        assert_eq!(closed["taskCompletionVerified"], false);
        assert_eq!(
            crate::web_work::resolve(&control, retirement).unwrap(),
            closed
        );
    }
}
