//! Explicit one-shot recovery of a SENT turn; never a sender or scheduler.
use super::*;
use serde_json::{Value, json};

fn uses_readiness_reader(event: &crate::protocol::Event) -> Result<bool> {
    let exact_hash = |value: &str| {
        value.len() == 64
            && value
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    let ordinary = event.audit_references.is_empty()
        && event
            .event_id
            .strip_prefix("web-work-")
            .is_some_and(exact_hash);
    let continuation = event
        .event_id
        .strip_prefix("wake-intent-")
        .is_some_and(exact_hash)
        && event.audit_references.len() == 5
        && event.wake_metadata()?.is_some_and(|metadata| {
            metadata.purpose == crate::protocol::WakePurpose::NewTask
                && metadata
                    .source_event_id
                    .strip_prefix("web-work-")
                    .is_some_and(exact_hash)
                && metadata
                    .source_turn_id
                    .strip_prefix("initial-context-")
                    .is_some_and(exact_hash)
        });
    Ok(event.event_type == "engineering_attention" && (ordinary || continuation))
}

/// Re-observe one exact receipt under stopped-host ownership. The caller's
/// commit guard holds the project registry lock only for the final Wake CAS.
/// An old timer's automatic observation budget is deliberately not renewed.
pub fn reobserve_sent_response_guarded<F>(
    store: &Store,
    project: &str,
    target: &Target,
    event: &str,
    keep_running: &dyn Fn() -> Result<()>,
    commit_guard: F,
) -> Result<Value>
where
    F: FnOnce(&mut dyn FnMut() -> Result<bool>) -> Result<bool>,
{
    reobserve_task_response_guarded(
        store,
        project,
        target,
        event,
        None,
        keep_running,
        commit_guard,
    )
}

/// Only the operator's checked task journal can supply a waiting manual event.
/// The ordinary reader and all snapshot and rollover callers retain strict exclusion.
pub fn reobserve_task_response_guarded<F>(
    store: &Store,
    project: &str,
    target: &Target,
    event: &str,
    pending_manual: Option<&crate::protocol::Event>,
    keep_running: &dyn Fn() -> Result<()>,
    commit_guard: F,
) -> Result<Value>
where
    F: FnOnce(&mut dyn FnMut() -> Result<bool>) -> Result<bool>,
{
    reobserve_with_observer(
        store,
        project,
        target,
        (event, pending_manual),
        keep_running,
        commit_guard,
        |delivery, deadline, guard| {
            if uses_readiness_reader(&delivery.event)? {
                return readiness::read_sent_response_observation(
                    store, project, target, delivery, guard,
                );
            }
            let installed = installed_bootstrap_directory(store)?;
            let mut adapter = Adapter::spawn_from_installed_guarded(
                store.root(),
                &installed,
                deadline.saturating_duration_since(Instant::now()),
                guard,
            )?;
            let result =
                response::read_sent_response(store, &mut adapter, delivery, deadline, &mut || {
                    guard()
                });
            let _ = adapter.allow_graceful_exit(
                deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_secs(5)),
            );
            result
        },
    )
}

fn reobserve_with_observer<F, O>(
    store: &Store,
    project: &str,
    target: &Target,
    (event, pending_manual): (&str, Option<&crate::protocol::Event>),
    keep_running: &dyn Fn() -> Result<()>,
    commit_guard: F,
    observer: O,
) -> Result<Value>
where
    F: FnOnce(&mut dyn FnMut() -> Result<bool>) -> Result<bool>,
    O: FnOnce(&crate::store::Delivery, Instant, &dyn Fn() -> Result<()>) -> Result<Value>,
{
    let deadline = Instant::now() + Duration::from_secs(90);
    let owner_guard = || {
        if Instant::now() >= deadline {
            return Err("RESPONSE_REOBSERVE_TIMEOUT".into());
        }
        if desired(store)? != "STOPPED" {
            return Err("RESPONSE_REOBSERVE_HOST_NOT_STOPPED".into());
        }
        Ok(())
    };
    let guard = || {
        keep_running()?;
        owner_guard()
    };
    guard()?;
    let _owner = store.host_lock()?;
    guard()?;
    let missing_timer = match store.sent_response_scope(project, target, event) {
        Ok((_, timer)) if timer.response_state == ResponseState::Complete => {
            return Ok(
                json!({"responseState":"COMPLETE","alreadyComplete":true,"browserStarted":false,"sendAttempted":false}),
            );
        }
        Ok(_) => false,
        Err(reason) if reason == "RESPONSE_REOBSERVE_TIMER_REQUIRED" => true,
        Err(reason) => return Err(reason),
    };
    if let Some(pending) = pending_manual {
        let (delivery, _) = store.sent_response_scope(project, target, event)?;
        if !uses_readiness_reader(&delivery.event)? {
            return Err("BOOTSTRAP_SOURCE_QUEUE_PENDING".into());
        }
        store.check_waiting_manual(&delivery, pending)?;
    } else {
        ensure_source_snapshot_available(store, project, target, Some(event))?;
    }
    let timer_restored = if missing_timer {
        guard()?;
        store.restore_missing_sent_response_timer(project, target, event)?
    } else {
        false
    };
    let mut attempt = store.begin_response_reobservation(project, target, event)?;
    attempt.pending_manual = pending_manual.cloned();
    let result: Result<Value> = (|| {
        guard()?;
        let witness = observer(&attempt.delivery, deadline, &guard)?;
        guard()?;
        let complete = commit_guard(&mut || {
            // The caller now holds its registration lock. Only check local
            // owner/deadline here; paired reads would invert target locks.
            owner_guard()?;
            store.finish_response_reobservation(&attempt, &witness)
        })?;
        let mut result = json!({"responseState":if complete {"COMPLETE"} else {"PENDING"},
            "alreadyComplete":false,"browserStarted":true,"sendAttempted":false});
        if timer_restored {
            result["timerRestoredFromReceipt"] = json!(true);
        }
        if let Some(reason) = witness.get("diagnosticReason") {
            result["diagnosticReason"] = reason.clone();
        }
        if let Some(controls) = witness.get("completionControls") {
            result["completionControls"] = controls.clone();
        }
        Ok(result)
    })();
    if let Err(reason) = result.as_ref() {
        // A failed outcome append never changes the timer; an existing outcome
        // after a partial commit is preserved rather than overwritten.
        let _ = store.fail_response_reobservation(&attempt, reason);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::super::scheduler::tests::{fixture, sent};
    use super::*;

    #[test]
    fn semantic_task_completion_uses_same_readonly_owner_without_promoting_other_events() {
        let (store, _lease) = fixture("task-reobserve-reader");
        let target = store.config().unwrap().targets["alpha"].clone();
        let event = store
            .produce_expected_wake(
                "alpha",
                "task continuation",
                &target,
                crate::store::WakeIntent {
                    purpose: crate::protocol::WakePurpose::NewTask,
                    source_event_id: &format!("web-work-{}", "a".repeat(64)),
                    source_turn_id: &format!("initial-context-{}", "b".repeat(64)),
                    priority: 0,
                    ttl_seconds: 600,
                },
            )
            .unwrap();
        assert!(uses_readiness_reader(&event).unwrap());
        for (from, to) in [
            ("NEW_TASK", "ROLLOVER"),
            ("web-work-", "foreign-"),
            ("initial-context-", "foreign-"),
        ] {
            let mut changed = event.clone();
            for field in &mut changed.audit_references {
                *field = field.replace(from, to);
            }
            assert!(!uses_readiness_reader(&changed).unwrap());
        }
        let mut changed = event.clone();
        changed.event_type = "source_review".into();
        assert!(!uses_readiness_reader(&changed).unwrap());
        changed = event;
        changed.event_id = "wake-intent-unknown".into();
        assert!(!uses_readiness_reader(&changed).unwrap());
    }

    fn witness(delivery: &crate::store::Delivery, stage: &str) -> Value {
        json!({"stage":stage,"eventId":delivery.event.event_id,
            "targetGeneration":delivery.target.generation,"targetDigest":delivery.target.digest,
            "messageDigest":delivery.message_digest})
    }

    #[test]
    fn reobserve_coding_turn_allows_only_its_untouched_manual_wake_and_rechecks_at_commit() {
        use crate::{protocol::WakePurpose, store::WakeIntent};
        let (store, host) = fixture("coding-turn-before-manual");
        let target = store.config().unwrap().targets["alpha"].clone();
        for id in ["alpha-1", "alpha-2"] {
            sent(&store, &host, id);
            store.complete_timer(id).unwrap();
        }
        let source = format!("web-work-{}", "a".repeat(64));
        let publish = |purpose, source_event_id: &str, source_turn_id: &str| {
            store
                .produce_expected_wake(
                    "alpha",
                    "fixture",
                    &target,
                    WakeIntent {
                        purpose,
                        source_event_id,
                        source_turn_id,
                        priority: 0,
                        ttl_seconds: 600,
                    },
                )
                .unwrap()
        };
        let coding = publish(
            WakePurpose::NewTask,
            &source,
            &format!("initial-context-{}", "b".repeat(64)),
        );
        let prior = sent(&store, &host, &coding.event_id);
        let next = publish(WakePurpose::ManualEndTurn, &source, "turn-b");
        drop(host);
        atomic(
            &store.root().join("control.json"),
            &json!({"schemaVersion":1,"desired":"STOPPED"}),
        )
        .unwrap();
        let queue = store.root().join(format!("queue/{}.json", next.event_id));
        let original = std::fs::read(&queue).unwrap();
        let observe = |allowed: Option<&crate::protocol::Event>, race: bool| {
            reobserve_with_observer(
                &store,
                "alpha",
                &target,
                (&coding.event_id, allowed),
                &|| Ok(()),
                |commit| {
                    if race {
                        let mut changed = next.clone();
                        changed.message = "changed".into();
                        atomic(&queue, &changed)?;
                    }
                    commit()
                },
                |d, _, _| {
                    assert_eq!(d, &prior);
                    Ok(witness(d, "RESPONSE_COMPLETE"))
                },
            )
        };
        assert_eq!(
            observe(None, false).unwrap_err(),
            "BOOTSTRAP_SOURCE_QUEUE_PENDING"
        );
        assert_eq!(
            observe(Some(&next), true).unwrap_err(),
            "BOOTSTRAP_SOURCE_QUEUE_PENDING"
        );
        assert_ne!(
            store
                .timer(&coding.event_id)
                .unwrap()
                .unwrap()
                .response_state,
            ResponseState::Complete
        );
        std::fs::write(&queue, &original).unwrap();
        let foreign = publish(
            WakePurpose::ManualEndTurn,
            &format!("web-work-{}", "d".repeat(64)),
            "other-turn",
        );
        assert_eq!(
            observe(Some(&next), false).unwrap_err(),
            "BOOTSTRAP_SOURCE_QUEUE_PENDING"
        );
        std::fs::remove_file(
            store
                .root()
                .join(format!("queue/{}.json", foreign.event_id)),
        )
        .unwrap();
        let witness_file = store
            .root()
            .join(format!("logs/submission-start-{}.json", next.event_id));
        std::fs::write(&witness_file, b"unknown").unwrap();
        assert_eq!(
            observe(Some(&next), false).unwrap_err(),
            "BOOTSTRAP_SOURCE_QUEUE_PENDING"
        );
        std::fs::remove_file(witness_file).unwrap();
        let out = observe(Some(&next), false).unwrap();
        assert_eq!(out["responseState"], "COMPLETE");
        assert_eq!(out["sendAttempted"], false);
        assert_eq!(std::fs::read(queue).unwrap(), original);
        assert_eq!(store.delivery(&coding.event_id).unwrap(), Some(prior));
        assert!(store.delivery(&next.event_id).unwrap().is_none());
        assert!(store.timer(&next.event_id).unwrap().is_none());
    }

    fn timer_bytes(store: &Store) -> Vec<u8> {
        std::fs::read(store.root().join("turns/alpha-1.json")).unwrap()
    }

    fn log_count(store: &Store) -> usize {
        std::fs::read_dir(store.root().join("logs"))
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("response-reobserve-")
            })
            .count()
    }

    fn reconciled_acceptance_fixture(label: &str) -> (Store, crate::store::Delivery) {
        let (store, lease) = fixture(label);
        let event = store
            .events()
            .unwrap()
            .into_iter()
            .find(|event| event.event_id == "alpha-1")
            .unwrap();
        let claimed = store.claim(&event, &lease).unwrap();
        store
            .transition("alpha-1", lease.owner(), Phase::Submitting, None, None)
            .unwrap();
        store.start_submission_timer("alpha-1").unwrap();
        let started = store.timer("alpha-1").unwrap().unwrap().started_utc;
        let receipt = crate::store::Receipt {
            schema_version: crate::PROTOCOL_VERSION,
            event_id: event.event_id.clone(),
            target_generation: claimed.target.generation,
            target_digest: claimed.target.digest.clone(),
            message_digest: claimed.message_digest,
            // A later persistence witness must not rewrite acceptance time.
            sent_utc: started + 10,
            evidence: "EXACT_USER_MESSAGE_APPENDED".into(),
        };
        store
            .record_exact_receipt_timer("alpha-1", &receipt)
            .unwrap();
        let delivery = store.reconcile_submitting_sent("alpha-1", receipt).unwrap();
        assert_eq!(
            store.timer("alpha-1").unwrap().unwrap().started_utc,
            started
        );
        drop(lease);
        (store, delivery)
    }

    #[test]
    fn reobserve_reconciled_receipt_preserves_earlier_bound_acceptance_timer() {
        let (store, delivery) = reconciled_acceptance_fixture("reobserve-reconciled-acceptance");
        let timer = store.timer("alpha-1").unwrap().unwrap();
        let receipt = delivery.receipt.as_ref().unwrap();
        assert!(timer.started_utc < receipt.sent_utc);
        let attempt = store
            .begin_response_reobservation("alpha", &delivery.target, "alpha-1")
            .unwrap();
        assert!(
            store
                .finish_response_reobservation(&attempt, &witness(&delivery, "RESPONSE_COMPLETE"))
                .unwrap()
        );
        let completed = store.timer("alpha-1").unwrap().unwrap();
        assert_eq!(completed.started_utc, timer.started_utc);
        assert_eq!(completed.response_state, ResponseState::Complete);
        assert_eq!(store.delivery("alpha-1").unwrap().unwrap(), delivery);
        assert_eq!(log_count(&store), 2);
    }

    #[test]
    fn reobserve_earlier_timer_requires_exact_submission_window_witness() {
        for invalid in ["missing", "foreign", "late-start", "after-receipt"] {
            let (store, delivery) = reconciled_acceptance_fixture(invalid);
            let path = store.root().join("logs/submission-start-alpha-1.json");
            match invalid {
                "missing" => std::fs::remove_file(path).unwrap(),
                "foreign" | "late-start" => {
                    let mut start: Value = read(&path).unwrap();
                    if invalid == "foreign" {
                        start["targetDigest"] = json!("a".repeat(64));
                    } else {
                        start["startedUtc"] = json!(delivery.receipt.as_ref().unwrap().sent_utc);
                    }
                    atomic(&path, &start).unwrap();
                }
                _ => {
                    let mut timer = store.timer("alpha-1").unwrap().unwrap();
                    timer.started_utc = delivery.receipt.as_ref().unwrap().sent_utc + 1;
                    atomic(&store.root().join("turns/alpha-1.json"), &timer).unwrap();
                }
            }
            let before = timer_bytes(&store);
            assert!(
                store
                    .begin_response_reobservation("alpha", &delivery.target, "alpha-1")
                    .is_err()
            );
            assert_eq!(timer_bytes(&store), before);
            assert_eq!(store.delivery("alpha-1").unwrap().unwrap(), delivery);
            assert_eq!(log_count(&store), 0);
        }
    }

    #[test]
    fn reobserve_equal_legacy_receipt_timer_needs_no_new_sidecar() {
        let (store, lease) = fixture("reobserve-equal-legacy-timer");
        let delivery = sent(&store, &lease, "alpha-1");
        std::fs::remove_file(store.root().join("logs/submission-start-alpha-1.json")).unwrap();
        let before = timer_bytes(&store);
        store
            .begin_response_reobservation("alpha", &delivery.target, "alpha-1")
            .unwrap();
        assert_eq!(timer_bytes(&store), before);
        assert_eq!(log_count(&store), 1);
    }

    #[test]
    fn reobserve_aged_attention_commits_only_fresh_witness_and_preserves_prior_timer() {
        let (store, lease) = fixture("reobserve-aged");
        let mut delivery = sent(&store, &lease, "alpha-1");
        store
            .set_timer_response_state("alpha-1", ResponseState::Attention)
            .unwrap();
        let mut timer = store.timer("alpha-1").unwrap().unwrap();
        timer.started_utc = now() - 7200;
        delivery.receipt.as_mut().unwrap().sent_utc = timer.started_utc;
        atomic(&store.root().join("turns/alpha-1.json"), &timer).unwrap();
        atomic(&store.root().join("deliveries/alpha-1.json"), &delivery).unwrap();
        let config = std::fs::read(store.root().join("config.json")).unwrap();
        let before_events = store.events().unwrap();
        let attempt = store
            .begin_response_reobservation("alpha", &delivery.target, "alpha-1")
            .unwrap();
        assert_eq!(attempt.timer, timer);
        assert!(
            store
                .finish_response_reobservation(&attempt, &witness(&delivery, "RESPONSE_COMPLETE"))
                .unwrap()
        );
        let after = store.timer("alpha-1").unwrap().unwrap();
        assert_eq!(after.started_utc, timer.started_utc);
        assert_eq!(after.response_state, ResponseState::Complete);
        assert!(after.completed_utc.is_some());
        assert_eq!(store.delivery("alpha-1").unwrap().unwrap(), delivery);
        assert_eq!(
            std::fs::read(store.root().join("config.json")).unwrap(),
            config
        );
        assert_eq!(store.events().unwrap(), before_events);
        assert_eq!(log_count(&store), 2);
        let records: Vec<Value> = std::fs::read_dir(store.root().join("logs"))
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("response-reobserve-")
            })
            .map(|entry| read(&entry.path()).unwrap())
            .collect();
        assert!(
            records
                .iter()
                .all(|row| row["priorTimer"]["responseState"] == "ATTENTION")
        );
        assert!(
            store
                .finish_response_reobservation(&attempt, &witness(&delivery, "RESPONSE_COMPLETE"))
                .is_err()
        );
        assert_eq!(log_count(&store), 2);
    }

    #[test]
    fn reobserve_pending_and_failure_preserve_exact_attention_timer_bytes() {
        for pending in [true, false] {
            let (store, lease) = fixture("reobserve-no-completion");
            let delivery = sent(&store, &lease, "alpha-1");
            store
                .set_timer_response_state("alpha-1", ResponseState::Attention)
                .unwrap();
            let before = timer_bytes(&store);
            let attempt = store
                .begin_response_reobservation("alpha", &delivery.target, "alpha-1")
                .unwrap();
            if pending {
                assert!(
                    !store
                        .finish_response_reobservation(
                            &attempt,
                            &witness(&delivery, "RESPONSE_PENDING")
                        )
                        .unwrap()
                );
            } else {
                store
                    .fail_response_reobservation(&attempt, "RESPONSE_SEQUENCE_DRIFT")
                    .unwrap();
            }
            assert_eq!(timer_bytes(&store), before);
            assert_eq!(log_count(&store), 2);
        }
    }

    #[test]
    fn reobserve_restores_a_missing_timer_only_from_a_witnessed_exact_receipt() {
        let (store, delivery) = ready_fixture("reobserve-missing-timer");
        let event = &delivery.event.event_id;
        let timer_path = store.root().join(format!("turns/{event}.json"));
        let witness_path = store
            .root()
            .join(format!("logs/submission-start-{event}.json"));
        let receipt = delivery.receipt.as_ref().unwrap();
        let witness_bytes = std::fs::read(&witness_path).unwrap();
        std::fs::remove_file(&timer_path).unwrap();
        std::fs::remove_file(&witness_path).unwrap();
        let refused = reobserve_with_observer(
            &store,
            "alpha",
            &delivery.target,
            (event, None),
            &|| Ok(()),
            |_| panic!("missing witness cannot commit"),
            |_, _, _| panic!("missing witness cannot open a browser"),
        );
        assert_eq!(
            refused.unwrap_err(),
            "RESPONSE_REOBSERVE_SUBMISSION_WITNESS_REQUIRED"
        );
        assert!(!timer_path.exists());
        assert_eq!(log_count(&store), 0);
        std::fs::write(&witness_path, &witness_bytes).unwrap();

        let result = reobserve_with_observer(
            &store,
            "alpha",
            &delivery.target,
            (event, None),
            &|| Ok(()),
            |commit| commit(),
            |current, _, _| {
                assert_eq!(current, &delivery);
                let timer = store.timer(event).unwrap().unwrap();
                assert_eq!(timer.response_state, ResponseState::Observing);
                assert_eq!(timer.started_utc, receipt.sent_utc);
                assert!(timer.completed_utc.is_none());
                Ok(witness(current, "RESPONSE_COMPLETE"))
            },
        )
        .unwrap();
        assert_eq!(result["timerRestoredFromReceipt"], true);
        assert_eq!(result["responseState"], "COMPLETE");
        assert_eq!(result["sendAttempted"], false);
        assert_eq!(store.delivery(event).unwrap(), Some(delivery.clone()));
        assert_eq!(std::fs::read(&witness_path).unwrap(), witness_bytes);
        assert!(!store.root().join(format!("queue/{event}.json")).exists());
    }

    #[test]
    fn pending_diagnostic_is_returned_and_journaled_without_timer_change() {
        let (store, delivery) = ready_fixture("reobserve-diagnostic");
        let before = timer_bytes(&store);
        let result = reobserve_with_observer(
            &store,
            "alpha",
            &delivery.target,
            ("alpha-1", None),
            &|| Ok(()),
            |commit| commit(),
            |current, _, _| {
                let mut value = witness(current, "RESPONSE_PENDING");
                value["diagnosticReason"] = json!("ASSISTANT_COMPLETION_ACTION_UNPROVEN");
                value["completionControls"] = json!({"semanticAssistantUnits":1,"roleAssistantNodes":0,
                    "copyTestIdInTurn":0,"copyLabelInTurn":0,"copyResponseLabelInTurn":1,
                    "copyMessageLabelInTurn":0,"copyTextInTurn":0,"knownCopyInAssistant":0,
                    "knownCopyInBody":0,"sharedCopyAfterAssistant":0,"toolbarContainersInTurn":1,
                    "buttonsInTurn":1,"copyTestIdInParent":0,"copyLabelInParent":0,
                    "copyResponseLabelInParent":1,"copyMessageLabelInParent":0,
                    "pairedTurn":true,"assistantBodyPresent":true,"completionActionFound":false,
                    "assistantInsideSemanticUnit":true});
                Ok(value)
            },
        )
        .unwrap();
        assert_eq!(result["responseState"], "PENDING");
        assert_eq!(
            result["diagnosticReason"],
            "ASSISTANT_COMPLETION_ACTION_UNPROVEN"
        );
        assert_eq!(timer_bytes(&store), before);
        assert_eq!(result["completionControls"]["copyResponseLabelInTurn"], 1);
        let outcomes: Vec<Value> = std::fs::read_dir(store.root().join("logs"))
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("response-reobserve-")
                    && entry
                        .file_name()
                        .to_string_lossy()
                        .ends_with("-outcome.json")
            })
            .map(|entry| read(&entry.path()).unwrap())
            .collect();
        assert_eq!(outcomes.len(), 1);
        assert_eq!(
            outcomes[0]["witness"]["diagnosticReason"],
            result["diagnosticReason"]
        );
        assert_eq!(
            outcomes[0]["witness"]["completionControls"],
            result["completionControls"]
        );
    }

    #[test]
    fn failed_assistant_observations_preserve_delivery_and_allow_sibling_wake() {
        for reason in [
            "RESPONSE_LOAD_ERROR",
            "RESPONSE_NETWORK_ERROR",
            "RESPONSE_EXPECTED_USER_DUPLICATED",
            "RESPONSE_PROBE_TIMEOUT",
        ] {
            let (store, delivery) = ready_fixture("failed-response-sibling-progress");
            let before_timer = timer_bytes(&store);
            let path = store.root().join("deliveries/alpha-1.json");
            let before_delivery = std::fs::read(&path).unwrap();
            let result = reobserve_with_observer(
                &store,
                "alpha",
                &delivery.target,
                ("alpha-1", None),
                &|| Ok(()),
                |_| panic!("failed assistant must not commit completion"),
                |_, _, _| Err(reason.into()),
            );
            assert_eq!(result.unwrap_err(), reason);
            assert_eq!(timer_bytes(&store), before_timer);
            assert_eq!(std::fs::read(&path).unwrap(), before_delivery);
            assert!(!store.root().join("queue/alpha-1.json").exists());
            let events = super::super::scheduler::fair_round(
                &store,
                &store.config().unwrap().targets,
                None,
                &std::collections::BTreeMap::new(),
                crate::store::now(),
            )
            .unwrap();
            let beta = events
                .iter()
                .find(|event| event.event_id == "beta-1")
                .unwrap();
            let lease = store.host_lock().unwrap();
            assert_eq!(store.claim(beta, &lease).unwrap().phase, Phase::Claimed);
        }
    }

    #[test]
    fn reobserve_scope_and_receipt_rejections_create_no_journal() {
        let (store, lease) = fixture("reobserve-scope");
        let mut delivery = sent(&store, &lease, "alpha-1");
        assert!(
            store
                .begin_response_reobservation("beta", &delivery.target, "alpha-1")
                .is_err()
        );
        assert!(
            store
                .begin_response_reobservation("alpha", &delivery.target, "../alpha-1")
                .is_err()
        );
        let mut wrong = delivery.target.clone();
        wrong.generation += 1;
        assert!(
            store
                .begin_response_reobservation("alpha", &wrong, "alpha-1")
                .is_err()
        );
        delivery.receipt.as_mut().unwrap().message_digest = "a".repeat(64);
        atomic(&store.root().join("deliveries/alpha-1.json"), &delivery).unwrap();
        assert!(
            store
                .begin_response_reobservation("alpha", &delivery.target, "alpha-1")
                .is_err()
        );
        assert_eq!(log_count(&store), 0);
    }

    #[test]
    fn reobserve_cas_rejects_changed_timer_delivery_or_current_target() {
        for change in ["timer", "delivery", "target"] {
            let (store, lease) = fixture("reobserve-cas");
            let mut delivery = sent(&store, &lease, "alpha-1");
            let attempt = store
                .begin_response_reobservation("alpha", &delivery.target, "alpha-1")
                .unwrap();
            match change {
                "timer" => store
                    .set_timer_response_state("alpha-1", ResponseState::Attention)
                    .unwrap(),
                "delivery" => {
                    delivery.reason = Some("CHANGED".into());
                    atomic(&store.root().join("deliveries/alpha-1.json"), &delivery).unwrap();
                }
                _ => {
                    store
                        .set_target(
                            "alpha",
                            delivery.target.generation,
                            "https://chatgpt.com/c/other",
                        )
                        .unwrap();
                }
            }
            let before = timer_bytes(&store);
            assert!(
                store
                    .finish_response_reobservation(
                        &attempt,
                        &witness(&delivery, "RESPONSE_COMPLETE")
                    )
                    .is_err()
            );
            assert_eq!(timer_bytes(&store), before);
            assert_eq!(log_count(&store), 1);
        }
    }

    #[test]
    fn reobserve_rejects_forged_or_extra_completion_fields() {
        for field in [
            "eventId",
            "targetGeneration",
            "targetDigest",
            "messageDigest",
            "extra",
            "stage",
        ] {
            let (store, lease) = fixture("reobserve-witness");
            let delivery = sent(&store, &lease, "alpha-1");
            let attempt = store
                .begin_response_reobservation("alpha", &delivery.target, "alpha-1")
                .unwrap();
            let before = timer_bytes(&store);
            let mut value = witness(&delivery, "RESPONSE_COMPLETE");
            value[field] = json!("forged");
            assert!(
                store
                    .finish_response_reobservation(&attempt, &value)
                    .is_err(),
                "{field}"
            );
            assert_eq!(timer_bytes(&store), before);
            assert_eq!(log_count(&store), 1);
        }
    }

    #[test]
    fn reobserve_already_complete_is_idempotent_without_browser_or_journal() {
        let (store, lease) = fixture("reobserve-complete");
        let delivery = sent(&store, &lease, "alpha-1");
        store
            .record_response_probe("alpha-1", &delivery.target, true)
            .unwrap();
        atomic(
            &store.root().join("control.json"),
            &json!({"schemaVersion":1,"desired":"STOPPED"}),
        )
        .unwrap();
        drop(lease);
        let before = timer_bytes(&store);
        let result = reobserve_sent_response_guarded(
            &store,
            "alpha",
            &delivery.target,
            "alpha-1",
            &|| Ok(()),
            |_| panic!("commit not needed"),
        )
        .unwrap();
        assert_eq!(result["alreadyComplete"], true);
        assert_eq!(result["browserStarted"], false);
        assert_eq!(timer_bytes(&store), before);
        assert_eq!(log_count(&store), 0);
    }

    #[test]
    fn reobserve_refuses_live_host_control_and_cancellation_before_browser() {
        let (store, lease) = fixture("reobserve-owner");
        let delivery = sent(&store, &lease, "alpha-1");
        for desired in ["RUNNING", "PAUSED", "STOPPED"] {
            atomic(
                &store.root().join("control.json"),
                &json!({"schemaVersion":1,"desired":desired}),
            )
            .unwrap();
            assert!(
                reobserve_sent_response_guarded(
                    &store,
                    "alpha",
                    &delivery.target,
                    "alpha-1",
                    &|| Ok(()),
                    |_| panic!("no commit")
                )
                .is_err()
            );
        }
        drop(lease);
        assert_eq!(
            reobserve_sent_response_guarded(
                &store,
                "alpha",
                &delivery.target,
                "alpha-1",
                &|| Err("TEST_CANCELLED".into()),
                |_| panic!("no commit")
            )
            .unwrap_err(),
            "TEST_CANCELLED"
        );
        assert_eq!(log_count(&store), 0);
    }

    fn ready_fixture(label: &str) -> (Store, crate::store::Delivery) {
        let (store, lease) = fixture(label);
        let delivery = sent(&store, &lease, "alpha-1");
        store
            .set_timer_response_state("alpha-1", ResponseState::Attention)
            .unwrap();
        std::fs::remove_file(store.root().join("queue/alpha-2.json")).unwrap();
        atomic(
            &store.root().join("control.json"),
            &json!({"schemaVersion":1,"desired":"STOPPED"}),
        )
        .unwrap();
        drop(lease);
        (store, delivery)
    }

    #[test]
    fn reobserve_first_entry_runs_observer_then_authority_guard_then_cas() {
        let (store, delivery) = ready_fixture("reobserve-pipeline");
        let sequence = std::cell::Cell::new(0);
        let registry_locked = std::cell::Cell::new(false);
        let result = reobserve_with_observer(
            &store,
            "alpha",
            &delivery.target,
            ("alpha-1", None),
            &|| {
                assert!(
                    !registry_locked.get(),
                    "paired authority read under registry lock"
                );
                Ok(())
            },
            |commit| {
                assert_eq!(sequence.replace(2), 1);
                assert_eq!(
                    store.timer("alpha-1").unwrap().unwrap().response_state,
                    ResponseState::Attention
                );
                registry_locked.set(true);
                let result = commit();
                registry_locked.set(false);
                result
            },
            |current, deadline, guard| {
                assert_eq!(sequence.replace(1), 0);
                assert!(
                    deadline > Instant::now()
                        && deadline <= Instant::now() + Duration::from_secs(90)
                );
                guard()?;
                assert_eq!(current, &delivery);
                Ok(witness(current, "RESPONSE_COMPLETE"))
            },
        )
        .unwrap();
        assert_eq!(sequence.get(), 2);
        assert_eq!(result["responseState"], "COMPLETE");
        assert_eq!(
            store.timer("alpha-1").unwrap().unwrap().response_state,
            ResponseState::Complete
        );
        assert_eq!(log_count(&store), 2);
    }

    #[test]
    fn reobserve_first_entry_cancellation_and_timeout_preserve_timer_and_error() {
        for reason in ["TEST_CANCELLED", "RESPONSE_REOBSERVE_TIMEOUT"] {
            let (store, delivery) = ready_fixture("reobserve-pipeline-failed");
            let before = timer_bytes(&store);
            let cancelled = std::cell::Cell::new(false);
            let result = reobserve_with_observer(
                &store,
                "alpha",
                &delivery.target,
                ("alpha-1", None),
                &|| {
                    if cancelled.get() {
                        Err(reason.into())
                    } else {
                        Ok(())
                    }
                },
                |_| panic!("failed observation must not reach commit"),
                |current, _, guard| {
                    cancelled.set(true);
                    guard()?;
                    Ok(witness(current, "RESPONSE_COMPLETE"))
                },
            );
            assert_eq!(result.unwrap_err(), reason);
            assert_eq!(timer_bytes(&store), before);
            let outcome = std::fs::read_dir(store.root().join("logs"))
                .unwrap()
                .filter_map(|entry| entry.ok())
                .find(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .ends_with("-outcome.json")
                })
                .unwrap();
            let value: Value = read(&outcome.path()).unwrap();
            assert_eq!(value["reason"], reason);
        }
    }

    #[test]
    fn reobserve_existing_outcome_or_commit_guard_failure_never_changes_timer() {
        let (store, delivery) = ready_fixture("reobserve-log-collision");
        let before = timer_bytes(&store);
        let attempt = store
            .begin_response_reobservation("alpha", &delivery.target, "alpha-1")
            .unwrap();
        let begin = std::fs::read_dir(store.root().join("logs"))
            .unwrap()
            .filter_map(|entry| entry.ok())
            .find(|entry| entry.file_name().to_string_lossy().ends_with("-begin.json"))
            .unwrap()
            .path();
        let outcome = begin.with_file_name(
            begin
                .file_name()
                .unwrap()
                .to_string_lossy()
                .replace("-begin.json", "-outcome.json"),
        );
        std::fs::write(&outcome, b"preserved outcome").unwrap();
        assert!(
            store
                .finish_response_reobservation(&attempt, &witness(&delivery, "RESPONSE_COMPLETE"))
                .is_err()
        );
        assert_eq!(std::fs::read(&outcome).unwrap(), b"preserved outcome");
        assert_eq!(timer_bytes(&store), before);
        let result = reobserve_with_observer(
            &store,
            "alpha",
            &delivery.target,
            ("alpha-1", None),
            &|| Ok(()),
            |_| Err("WEB_REVIEW_TARGET_CHANGED".into()),
            |current, _, _| Ok(witness(current, "RESPONSE_COMPLETE")),
        );
        assert_eq!(result.unwrap_err(), "WEB_REVIEW_TARGET_CHANGED");
        assert_eq!(timer_bytes(&store), before);
    }
}
