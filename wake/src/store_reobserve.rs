//! Immutable operator-observation records in the existing private Wake log.
use super::*;
use serde_json::{Value, json};

pub(crate) struct ResponseReobservation {
    pub delivery: Delivery,
    pub timer: TurnTimer,
    journal_id: String,
    pub pending_manual: Option<Event>,
}

impl Store {
    /// Restore only a missing derivative after an older receipt committed
    /// before its timer. The current exact delivery and original witness are
    /// still authority, and a restored timer does not prove a response.
    pub(crate) fn restore_missing_sent_response_timer(
        &self,
        project: &str,
        target: &Target,
        event: &str,
    ) -> Result<bool> {
        target.validate()?;
        let _lock = self.lock()?;
        if self.read_timer(event)?.is_some() {
            return Ok(false);
        }
        let delivery = self
            .read_delivery(event)?
            .ok_or("RESPONSE_REOBSERVE_SENT_REQUIRED")?;
        if delivery.phase != Phase::Sent
            || delivery.event.project_id != project
            || delivery.target != *target
            || self.read_config()?.targets.get(project) != Some(target)
        {
            return Err("RESPONSE_REOBSERVE_SCOPE_INVALID".into());
        }
        let receipt = delivery
            .receipt
            .as_ref()
            .ok_or("RESPONSE_PROBE_RECEIPT_REQUIRED")?;
        if !self.submission_start_path(event).is_file() {
            return Err("RESPONSE_REOBSERVE_SUBMISSION_WITNESS_REQUIRED".into());
        }
        let started = self.submission_started_utc(&delivery)?;
        if started < delivery.event.created_utc
            || started > receipt.sent_utc
            || receipt.sent_utc > now()
        {
            return Err("RESPONSE_REOBSERVE_SCOPE_INVALID".into());
        }
        self.record_exact_receipt_timer_locked(&delivery, receipt)?;
        Ok(true)
    }

    pub(crate) fn sent_response_scope(
        &self,
        project: &str,
        target: &Target,
        event: &str,
    ) -> Result<(Delivery, TurnTimer)> {
        target.validate()?;
        if !valid_id(project) || !valid_id(event) {
            return Err("RESPONSE_REOBSERVE_SCOPE_INVALID".into());
        }
        let delivery = self
            .read_delivery(event)?
            .ok_or("RESPONSE_REOBSERVE_SENT_REQUIRED")?;
        let timer = self
            .read_timer(event)?
            .ok_or("RESPONSE_REOBSERVE_TIMER_REQUIRED")?;
        delivery.validate()?;
        timer.validate()?;
        if !matches!(
            timer.response_state,
            ResponseState::Attention | ResponseState::Observing | ResponseState::Complete
        ) {
            return Err("RESPONSE_REOBSERVE_TIMER_STATE_REFUSED".into());
        }
        let receipt = delivery
            .receipt
            .as_ref()
            .ok_or("RESPONSE_PROBE_RECEIPT_REQUIRED")?;
        if delivery.phase != Phase::Sent
            || delivery.event.event_id != event
            || delivery.event.project_id != project
            || delivery.event.target_generation != target.generation
            || delivery.target != *target
            || self.read_config()?.targets.get(project) != Some(target)
            || timer.event_id != event
            || timer.project_id != project
            || timer.target_generation != target.generation
            || timer.target_digest != target.digest
            || receipt.event_id != event
            || receipt.target_generation != target.generation
            || receipt.target_digest != target.digest
            || receipt.message_digest != delivery.message_digest
            || delivery.message_digest != digest(&delivery.event.message)
            || receipt.evidence != "EXACT_USER_MESSAGE_APPENDED"
        {
            return Err("RESPONSE_REOBSERVE_SCOPE_INVALID".into());
        }
        if timer.started_utc != receipt.sent_utc {
            // SUBMISSION_ACCEPTED can start the timer before a later exact
            // receipt is recovered. Keep that original clock, but require the
            // existing event/target-bound submission witness for this case.
            // Legacy equal-time receipts retain their original read contract.
            if timer.started_utc > receipt.sent_utc
                || timer.started_utc < delivery.event.created_utc
                || !self
                    .submission_start_path(event)
                    .try_exists()
                    .map_err(|_| "RESPONSE_REOBSERVE_SCOPE_INVALID")?
                || timer.started_utc < self.submission_started_utc(&delivery)?
            {
                return Err("RESPONSE_REOBSERVE_SCOPE_INVALID".into());
            }
        }
        Ok((delivery, timer))
    }

    pub(crate) fn begin_response_reobservation(
        &self,
        project: &str,
        target: &Target,
        event: &str,
    ) -> Result<ResponseReobservation> {
        let _lock = self.lock()?;
        let (delivery, timer) = self.sent_response_scope(project, target, event)?;
        let journal_id = format!(
            "response-reobserve-{}-{}-{}-{}",
            digest(event),
            now(),
            std::process::id(),
            TEMP.fetch_add(1, Ordering::Relaxed)
        );
        self.write_response_observation_log(&journal_id, "begin", &json!({
            "schemaVersion":1,"action":"OPERATOR_RESPONSE_REOBSERVATION_STARTED","observedUtc":now(),
            "delivery":delivery,"priorTimer":timer,"sendAttempted":false
        }))?;
        Ok(ResponseReobservation {
            delivery,
            timer,
            journal_id,
            pending_manual: None,
        })
    }

    // A verified self-Wake can be queued while its own coding turn is still
    // observed. It must remain unclaimed through the timer CAS. Do not admit
    // sibling events, another source, or partial submission evidence.
    pub(crate) fn check_waiting_manual(&self, prior: &Delivery, pending: &Event) -> Result<()> {
        let _lock = self.read_lock()?;
        self.check_waiting_manual_locked(prior, pending)
    }

    fn check_waiting_manual_locked(&self, prior: &Delivery, pending: &Event) -> Result<()> {
        let project = &prior.event.project_id;
        let target = &prior.target;
        let metadata = prior
            .event
            .wake_metadata()?
            .ok_or("BOOTSTRAP_SOURCE_QUEUE_PENDING")?;
        if metadata.purpose != crate::protocol::WakePurpose::NewTask
            || !metadata.source_turn_id.starts_with("initial-context-")
            || pending.is_expired_at(now())?
            || pending
                .wake_metadata()?
                .is_none_or(|next| next.source_event_id != metadata.source_event_id)
            || self
                .unclaimed_task_manual_wake_locked(&pending.event_id, project, target)?
                .as_ref()
                != Some(pending)
        {
            return Err("BOOTSTRAP_SOURCE_QUEUE_PENDING".into());
        }
        for other in self.events_locked()? {
            if other.project_id == *project
                && other.target_generation == target.generation
                && other != *pending
                && !self
                    .read_delivery(&other.event_id)?
                    .is_some_and(|d| matches!(d.phase, Phase::Sent | Phase::Stale))
            {
                return Err("BOOTSTRAP_SOURCE_QUEUE_PENDING".into());
            }
        }
        if self.read_timers_locked(Some(project))?.iter().any(|timer| {
            timer.target_generation == target.generation
                && timer.target_digest == target.digest
                && timer.event_id != prior.event.event_id
                && timer.response_state != ResponseState::Complete
        }) {
            return Err("BOOTSTRAP_SOURCE_TURN_PENDING".into());
        }
        Ok(())
    }

    pub(crate) fn finish_response_reobservation(
        &self,
        attempt: &ResponseReobservation,
        witness: &Value,
    ) -> Result<bool> {
        let _lock = self.lock()?;
        let (delivery, mut timer) = self.sent_response_scope(
            &attempt.delivery.event.project_id,
            &attempt.delivery.target,
            &attempt.delivery.event.event_id,
        )?;
        if delivery != attempt.delivery || timer != attempt.timer {
            return Err("RESPONSE_REOBSERVE_RECORD_CHANGED".into());
        }
        if let Some(pending) = &attempt.pending_manual {
            self.check_waiting_manual_locked(&delivery, pending)?;
        }
        let complete = crate::runtime::validate_response_observation(&delivery, witness)?;
        // The witness is durable before the timer changes. It is not itself a
        // completed timer: recovery still reads the actual timer and receipt.
        self.write_response_observation_log(&attempt.journal_id, "outcome", &json!({
            "schemaVersion":1,"action":"OPERATOR_RESPONSE_REOBSERVATION_WITNESS","observedUtc":now(),
            "witness":witness,"priorTimer":attempt.timer,"sendAttempted":false
        }))?;
        if complete {
            timer.response_state = ResponseState::Complete;
            timer.completed_utc = Some(now().max(timer.started_utc));
            timer.validate()?;
            atomic(&self.timer_path(&timer.event_id), &timer)?;
        }
        Ok(complete)
    }

    pub(crate) fn fail_response_reobservation(
        &self,
        attempt: &ResponseReobservation,
        reason: &str,
    ) -> Result<()> {
        let reason = if valid_id(reason) {
            reason
        } else {
            "RESPONSE_REOBSERVE_FAILED"
        };
        self.write_response_observation_log(&attempt.journal_id, "outcome", &json!({
            "schemaVersion":1,"action":"OPERATOR_RESPONSE_REOBSERVATION_FAILED","observedUtc":now(),
            "reason":reason,"priorTimer":attempt.timer,"sendAttempted":false
        }))
    }

    fn write_response_observation_log(&self, id: &str, suffix: &str, value: &Value) -> Result<()> {
        if self.read_only || !valid_id(id) || !matches!(suffix, "begin" | "outcome") {
            return Err("RESPONSE_REOBSERVE_LOG_REFUSED".into());
        }
        let logs = self.root.join("logs");
        // Store::open already checks ancestry. Recheck these existing Store
        // directories, like other journal writers, without creating a path.
        reject_link(&self.root)?;
        reject_link(&logs)?;
        if !logs.is_dir() {
            return Err("RESPONSE_REOBSERVE_LOG_REFUSED".into());
        }
        let path = logs.join(format!("{id}-{suffix}.json"));
        reject_link(&path)?;
        let bytes = serde_json::to_vec_pretty(value).map_err(|_| "STATE_SERIALIZATION_FAILED")?;
        if bytes.len() as u64 > MAX_FILE {
            return Err("STATE_TOO_LARGE".into());
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|_| "RESPONSE_REOBSERVE_LOG_REFUSED")?;
        file.write_all(&bytes)
            .and_then(|_| file.sync_all())
            .map_err(|_| "RESPONSE_REOBSERVE_LOG_REFUSED".into())
    }
}
