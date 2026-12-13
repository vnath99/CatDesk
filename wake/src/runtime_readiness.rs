//! Observation through the existing stopped-host owner. Passive modes have no
//! UI action; explicit AppMenu permits only one linked-menu open/close, never
//! event claims, USER input, item selection or delivery reconciliation.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Advisory,
    Receipt,
    ResponseOwnerHeld,
    SentDiagnostics,
    HistoricalDiagnostics,
    HistoricalTrace,
    AppMenu,
    Trace,
}

#[cfg(windows)]
fn observe_with_browser_owner(
    browser: &mut Option<File>,
    observe: impl FnOnce() -> std::result::Result<(), &'static str>,
) -> std::result::Result<(), &'static str> {
    let result = observe();
    if result == Err("PROBE_CLEANUP_UNVERIFIED") {
        retain_unproven_browser_lock(browser);
    }
    result
}

/// Passive exact older exchange only. Never applies a timer, sends or retries.
pub fn inspect_historical_task_response(
    store: &Store,
    project: &str,
    target: &Target,
    event: &str,
    keep_current: &dyn Fn() -> Result<()>,
) -> Result<serde_json::Value> {
    let (delivery, timer) = store
        .sent_response_scope(project, target, event)
        .map_err(|_| "RESPONSE_HISTORY_RECEIPT_OR_TIMER_REFUSED")?;
    if timer.response_state != ResponseState::Complete {
        return Err("READINESS_COMPLETED_RESPONSE_REQUIRED".into());
    }
    inspect_readiness(
        store,
        project,
        target,
        Some(&delivery),
        Mode::HistoricalDiagnostics,
        keep_current,
    )
    .map_err(|_| "RESPONSE_HISTORY_BROWSER_OWNER_OR_ADMISSION_REFUSED".into())
}

pub fn inspect_historical_task_trace(
    store: &Store,
    project: &str,
    target: &Target,
    event: &str,
    keep_current: &dyn Fn() -> Result<()>,
) -> Result<serde_json::Value> {
    let (delivery, timer) = store.sent_response_scope(project, target, event)?;
    if timer.response_state != ResponseState::Complete {
        return Err("READINESS_COMPLETED_RESPONSE_REQUIRED".into());
    }
    inspect_readiness(
        store,
        project,
        target,
        Some(&delivery),
        Mode::HistoricalTrace,
        keep_current,
    )
}

pub fn inspect_sent_task_trace(
    store: &Store,
    project: &str,
    target: &Target,
    event: &str,
    keep_current: &dyn Fn() -> Result<()>,
) -> Result<serde_json::Value> {
    let (delivery, timer) = store.sent_response_scope(project, target, event)?;
    if timer.response_state != ResponseState::Complete {
        return Err("READINESS_COMPLETED_RESPONSE_REQUIRED".into());
    }
    inspect_readiness(
        store,
        project,
        target,
        Some(&delivery),
        Mode::Trace,
        keep_current,
    )
}

#[cfg(any(windows, test))]
fn fence_trace_attempt(store: &Store, delivery: &crate::store::Delivery, hash: &str) -> Result<()> {
    let logs = store.root().join("logs");
    require_plain_install_directory(&logs)?;
    let path = logs.join(format!(
        "response-trace-{}.attempt.json",
        delivery.event.event_id
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                "READINESS_TRACE_ALREADY_RECORDED"
            } else {
                "READINESS_TRACE_FENCE_FAILED"
            }
        })?;
    let bytes=serde_json::to_vec(&serde_json::json!({"schemaVersion":1,"purpose":"ONE_TASK_BOUND_TRACE_OPEN",
        "projectId":delivery.event.project_id,"eventId":delivery.event.event_id,"targetGeneration":delivery.target.generation,
        "targetDigest":delivery.target.digest,"messageDigest":delivery.message_digest,"sourceDeliverySha256":hash,
        "controllerPid":std::process::id(),"recordedUtc":now(),"maximumClicks":1,"sendAllowed":false,"phase":"ATTEMPT_FENCED"})).map_err(|_|"READINESS_TRACE_FENCE_FAILED")?;
    file.write_all(&bytes)
        .and_then(|_| file.sync_all())
        .map_err(|_| "READINESS_TRACE_FENCE_FAILED".into())
}

/// Explicit transient menu inspection of one completed receipt-bound task.
/// No menu item is selected and no input, settings or authority is changed.
pub fn inspect_sent_task_app_menu(
    store: &Store,
    project: &str,
    target: &Target,
    event: &str,
    keep_current: &dyn Fn() -> Result<()>,
) -> Result<serde_json::Value> {
    let (delivery, timer) = store.sent_response_scope(project, target, event)?;
    if timer.response_state != ResponseState::Complete {
        return Err("READINESS_COMPLETED_RESPONSE_REQUIRED".into());
    }
    inspect_readiness(
        store,
        project,
        target,
        Some(&delivery),
        Mode::AppMenu,
        keep_current,
    )
}

/// Explicit content-free inspection of an exact SENT ordinary/task exchange.
/// This never creates review/producer authority or changes a delivery/timer.
pub fn inspect_sent_task_response_diagnostics(
    store: &Store,
    project: &str,
    target: &Target,
    event: &str,
    keep_current: &dyn Fn() -> Result<()>,
) -> Result<serde_json::Value> {
    let (delivery, _) = store.sent_response_scope(project, target, event)?;
    inspect_readiness(
        store,
        project,
        target,
        Some(&delivery),
        Mode::SentDiagnostics,
        keep_current,
    )
}

#[cfg(any(windows, test))]
fn verified_primitives(source: &Path, adjacent: &Path, expected: &str) -> Result<PathBuf> {
    verified_observer_asset(source, adjacent, "wake_bridge.py", expected)
}

#[cfg(any(windows, test))]
fn verified_packaged_primitives(
    source: &Path,
    image_directory: &Path,
    expected: &str,
) -> Result<PathBuf> {
    let sibling = image_directory.join("wake_bridge.py");
    match std::fs::symlink_metadata(&sibling) {
        Ok(_) => {
            require_plain_install_file(&sibling)?;
            if sha256_file(&sibling, "READINESS_SOURCE_UNAVAILABLE")? != expected {
                return Err("READINESS_SOURCE_HASH_MISMATCH".into());
            }
            Ok(sibling)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            verified_primitives(source, &image_directory.join("browser-observer"), expected)
        }
        Err(_) => Err("READINESS_SOURCE_UNAVAILABLE".into()),
    }
}

#[cfg(any(windows, test))]
fn verified_observer_asset(
    source: &Path,
    adjacent: &Path,
    name: &str,
    expected: &str,
) -> Result<PathBuf> {
    let path = match std::fs::symlink_metadata(adjacent) {
        Ok(_) => {
            require_plain_install_directory(adjacent)?;
            adjacent.join(name)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => source.to_path_buf(),
        Err(_) => return Err("READINESS_SOURCE_UNAVAILABLE".into()),
    };
    require_plain_install_file(&path)?;
    if sha256_file(&path, "READINESS_SOURCE_UNAVAILABLE")? != expected {
        return Err("READINESS_SOURCE_HASH_MISMATCH".into());
    }
    Ok(path)
}

#[cfg(any(windows, test))]
fn require_selection(store: &Store, project: &str, target: &Target) -> Result<()> {
    target.validate()?;
    let control: Control = read(&store.root().join("control.json"))?;
    if control.schema_version != 1 || control.desired != "STOPPED" {
        return Err("READINESS_REQUIRES_STOPPED_WAKE".into());
    }
    if store.config()?.targets.get(project) != Some(target) {
        return Err("READINESS_REGISTERED_TARGET_CHANGED".into());
    }
    Ok(())
}

/// A caller must hold its project lease and recheck the paired registration.
/// Only the shared browser portion is serialized; no metadata lock spans it.
pub fn inspect_registered_readiness(
    store: &Store,
    project: &str,
    target: &Target,
    keep_current: &dyn Fn() -> Result<()>,
) -> Result<serde_json::Value> {
    inspect_readiness(store, project, target, None, Mode::Advisory, keep_current)
}

/// Manual authentication uses the same stopped-host/profile leases and the
/// existing bounded native login owner. A paired target supplies navigation
/// only; this operation cannot enter text, deliver work or certify login.
#[cfg(windows)]
pub fn login_registered_profile(
    store: &Store,
    project: &str,
    target: &Target,
    preflight_only: bool,
    keep_current: &dyn Fn() -> Result<()>,
) -> Result<serde_json::Value> {
    if !crate::protocol::valid_id(project) {
        return Err("READINESS_PROJECT_INVALID".into());
    }
    require_selection(store, project, target)?;
    keep_current()?;
    let host = store.host_lock()?;
    let browser = acquire_browser_quiescence(store)?;
    require_selection(store, project, target)?;
    keep_current()?;
    installed_browser_directory(store)?;
    require_plain_install_directory(&store.root().join("runtime"))?;
    require_plain_install_directory(&store.root().join("logs"))?;
    let python = crate::development_runtime::browser_child_path(
        &store.root().join("runtime/python.exe"),
        false,
    )?;
    let profile = crate::development_runtime::browser_child_path(
        &store.root().join("browser-profile"),
        true,
    )?;
    let marker = store.root().join("logs/profile-login-active.json");
    match std::fs::symlink_metadata(&marker) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        _ => return Err("WEB_BROWSER_LOGIN_OWNER_RECONCILIATION_REQUIRED".into()),
    }
    if preflight_only {
        return Ok(serde_json::json!({
            "action":"web_browser_login_preflight", "status":"READY_FOR_INTERACTIVE_LOGIN_ONLY",
            "projectId":project,"targetGeneration":target.generation,"targetDigest":target.digest,
            "existingProfile":true,"authenticationVerified":false,"browserStarted":false,
            "sendAttempted":false,"hostStarted":false,"schedulerStarted":false,
            "maximumInteractionSeconds":120,"markerCreated":false
        }));
    }
    let owner = serde_json::json!({"schemaVersion":1,"purpose":"REGISTERED_INSTALLED_PROFILE_LOGIN_V1",
        "projectId":project,"targetGeneration":target.generation,"targetDigest":target.digest,
        "startedUtc":now(),"controllerPid":std::process::id(),"sendAllowed":false});
    let result = crate::profile_login_owner::run(
        crate::profile_login_owner::Resources {
            root: store.root().to_path_buf(),
            python,
            profile,
            marker,
            mode: "INSTALLED_PROFILE_ONLY",
            _host: host,
            _browser: browser,
        },
        &target.url,
        owner,
    )
    .map_err(|error| match error.strip_prefix("DEV_LOGIN_") {
        Some(code) => format!("WEB_BROWSER_LOGIN_{code}"),
        None => error,
    })?;
    require_selection(store, project, target)?;
    keep_current()?;
    Ok(
        serde_json::json!({"action":"web_browser_login","projectId":project,
        "targetGeneration":target.generation,"targetDigest":target.digest,
        "result":result,"authenticationVerified":false,"sendAttempted":false,
        "hostStarted":false,"schedulerStarted":false,"ownedTreeExited":true}),
    )
}

#[cfg(not(windows))]
pub fn login_registered_profile(
    _: &Store,
    _: &str,
    _: &Target,
    _: bool,
    _: &dyn Fn() -> Result<()>,
) -> Result<serde_json::Value> {
    Err("WEB_BROWSER_LOGIN_WINDOWS_REQUIRED".into())
}

pub fn inspect_registered_delivery_readiness(
    store: &Store,
    project: &str,
    target: &Target,
    delivery: &crate::store::Delivery,
    keep_current: &dyn Fn() -> Result<()>,
) -> Result<serde_json::Value> {
    inspect_readiness(
        store,
        project,
        target,
        Some(delivery),
        Mode::Advisory,
        keep_current,
    )
}

/// Explicit fresh-document receipt proof through the same bounded owner.
/// This never submits, retries an assistant response, or mutates the journal.
pub fn read_registered_delivery_receipt(
    store: &Store,
    project: &str,
    target: &Target,
    delivery: &crate::store::Delivery,
    keep_current: &dyn Fn() -> Result<()>,
) -> Result<serde_json::Value> {
    require_receipt_selection(store, delivery)?;
    inspect_readiness(
        store,
        project,
        target,
        Some(delivery),
        Mode::Receipt,
        keep_current,
    )
}

/// Retain only closed, content-free receipt diagnostics after the bounded owner
/// exits. This is an observation, never proof of a failed send or retry authority.
pub fn receipt_failure_diagnosis(value: &serde_json::Value) -> Result<serde_json::Value> {
    use serde_json::{Value, json};
    const INVALID: &str = "WEB_WORK_RECEIPT_DIAGNOSIS_INVALID";
    fn word(value: &Value, allowed: &[&str]) -> bool {
        value.is_null() || value.as_str().is_some_and(|word| allowed.contains(&word))
    }
    if ![
        "status",
        "ownedTreeExited",
        "failureReason",
        "lastPhase",
        "finalState",
        "submissionObservationState",
    ]
    .iter()
    .all(|key| value.get(key).is_some())
        || !matches!(
            value["status"].as_str(),
            Some("BROWSER_READINESS_OBSERVED" | "BROWSER_OBSERVATION_INCOMPLETE")
        )
        || value["ownedTreeExited"] != true
        || !word(
            &value["failureReason"],
            &[
                "PROBE_PROCESS_TIMEOUT",
                "PROBE_PIPE_FAILED",
                "PROBE_FAILED",
                "PROBE_OUTPUT_FAILED",
                "PROBE_OUTPUT_TOO_LARGE",
                "PROBE_OUTPUT_INVALID",
            ],
        )
        || !word(
            &value["lastPhase"],
            &[
                "IMPORT_BROWSER",
                "BROWSER_START",
                "CDP_NAVIGATION",
                "OBSERVING",
                "BROWSER_CLOSED",
            ],
        )
        || !word(
            &value["finalState"],
            &[
                "URL_UNAVAILABLE",
                "URL_INVALID",
                "CHROME_ERROR",
                "LOGIN_VISIBLE",
                "CAPTCHA_VISIBLE",
                "HOME",
                "TARGET_DRIFT",
                "EXACT_DOCUMENT_LOADING",
                "EXACT_EDITOR_AMBIGUOUS",
                "EXACT_NO_EDITOR",
                "EXACT_READY_BUSY",
                "EXACT_DRAFT_PRESENT",
                "EXACT_READY_RESPONSE_TIMEOUT",
                "EXACT_READY_RESPONSE_LOAD_ERROR",
                "EXACT_READY_IDLE",
                "OBSERVATION_UNAVAILABLE",
            ],
        )
        || !word(
            &value["submissionObservationState"],
            &["OBSERVED", "OBSERVATION_UNAVAILABLE", "TARGET_UNAVAILABLE"],
        )
    {
        return Err(INVALID.into());
    }
    let mut fields = Vec::new();
    for (key, prefix, validate) in [
        (
            "browserObservation",
            "PROBE:SURFACE:",
            crate::readiness_probe::surface_observation as fn(&str) -> Option<Value>,
        ),
        (
            "tabObservation",
            "PROBE:TAB:",
            crate::readiness_probe::tab_observation as fn(&str) -> Option<Value>,
        ),
        (
            "submissionObservation",
            "PROBE:SUBMISSION:",
            crate::readiness_probe::submission_observation as fn(&str) -> Option<Value>,
        ),
    ] {
        let item = value.get(key).ok_or(INVALID)?;
        let parsed = if item.is_null() {
            Value::Null
        } else {
            validate(&format!("{prefix}{item}"))
                .filter(|parsed| parsed == item)
                .ok_or(INVALID)?
        };
        fields.push((key, parsed));
    }
    let mut diagnosis = json!({"schemaVersion":1, "status":value["status"],
        "failureReason":value["failureReason"], "lastPhase":value["lastPhase"], "finalState":value["finalState"],
        "submissionObservationState":value["submissionObservationState"], "ownedTreeExited":true,
        "submissionOutcome":"UNKNOWN", "retryAuthorized":false});
    for (key, item) in fields {
        diagnosis[key] = item;
    }
    Ok(diagnosis)
}

/// Only the existing reobservation owner calls this while retaining host ownership.
pub(super) fn read_sent_response_observation(
    store: &Store,
    project: &str,
    target: &Target,
    delivery: &crate::store::Delivery,
    keep_current: &dyn Fn() -> Result<()>,
) -> Result<serde_json::Value> {
    let observed = inspect_readiness(
        store,
        project,
        target,
        Some(delivery),
        Mode::ResponseOwnerHeld,
        keep_current,
    )?;
    if let Some(value) = observed.get("responseObservation").filter(|v| !v.is_null()) {
        return Ok(value.clone());
    }
    let reason = observed["observations"].as_array().and_then(|rows| {
        rows.iter()
            .rev()
            .find_map(|row| row.as_str()?.strip_prefix("PROBE:RESPONSE_STATE:"))
    });
    // Keep the fixed native stability failure inside the CLI's already allowed
    // RESPONSE_ vocabulary instead of redacting it to WEB_OPERATION_REFUSED.
    Err(match reason {
        Some("UNSTABLE") => "RESPONSE_STATE_UNSTABLE",
        Some(reason) => reason,
        None => "RESPONSE_PROBE_UNPROVEN",
    }
    .into())
}

fn require_receipt_selection(store: &Store, delivery: &crate::store::Delivery) -> Result<()> {
    delivery.event.validate()?;
    if delivery.phase != Phase::Submitting
        || delivery.receipt.is_some()
        || !store
            .root()
            .join("logs")
            .join(format!("submission-start-{}.json", delivery.event.event_id))
            .is_file()
    {
        return Err("READINESS_SUBMISSION_WITNESS_REQUIRED".into());
    }
    store.submission_started_utc(delivery)?;
    Ok(())
}

#[cfg(any(windows, test))]
fn require_delivery(
    store: &Store,
    project: &str,
    target: &Target,
    delivery: &crate::store::Delivery,
    mode: Mode,
) -> Result<()> {
    let response_only = matches!(
        mode,
        Mode::ResponseOwnerHeld
            | Mode::SentDiagnostics
            | Mode::HistoricalDiagnostics
            | Mode::HistoricalTrace
            | Mode::AppMenu
            | Mode::Trace
    );
    delivery.event.validate()?;
    let phase_valid = if response_only {
        store
            .sent_response_scope(project, target, &delivery.event.event_id)?
            .0
            == *delivery
    } else {
        matches!(
            delivery.phase,
            Phase::Claimed | Phase::Submitting | Phase::Attention
        ) && delivery.receipt.is_none()
    };
    let ordinary = delivery.event.audit_references.is_empty()
        && delivery
            .event
            .event_id
            .strip_prefix("web-work-")
            .is_some_and(exact_hash);
    let continuation = delivery
        .event
        .event_id
        .strip_prefix("wake-intent-")
        .is_some_and(exact_hash)
        && delivery.event.wake_metadata()?.is_some_and(|metadata| {
            metadata.purpose == crate::protocol::WakePurpose::NewTask
                && metadata
                    .source_event_id
                    .strip_prefix("web-work-")
                    .is_some_and(exact_hash)
                && metadata
                    .source_turn_id
                    .strip_prefix("initial-context-")
                    .is_some_and(exact_hash)
                && delivery.event.audit_references.len() == 5
        });
    // A source review can use only the passive current-response inspector.
    // Receipt recovery, retained-owner completion and all transient UI modes
    // keep their original ordinary/continuation-only admission.
    let source_review = mode == Mode::SentDiagnostics
        && delivery.event.event_type == "source_review"
        && delivery
            .event
            .event_id
            .strip_prefix("web-work-")
            .is_some_and(exact_hash)
        && delivery.event.audit_references.len() == 1
        && delivery.event.audit_references[0]
            .strip_prefix("catdesk-review-v1:")
            .is_some_and(|grant| grant.len() <= 128 && crate::protocol::valid_id(grant));
    // A delivered manual Wake uses the existing scoped response observer.
    // Do not report an unchanged receipt as drift or open the readiness probe.
    if mode == Mode::SentDiagnostics && phase_valid && delivery.exact_task_manual_wake()? {
        return Err("MANUAL_WAKE_USE_REVIEW_REOBSERVE".into());
    }
    let manual_receipt = mode == Mode::Receipt && delivery.exact_task_manual_wake()?;
    let admitted_type = (delivery.event.event_type == "engineering_attention"
        && (ordinary || continuation || manual_receipt))
        || source_review;
    if !phase_valid
        || !matches!(
            delivery.phase,
            Phase::Claimed | Phase::Submitting | Phase::Attention | Phase::Sent
        )
        || delivery.target != *target
        || delivery.event.project_id != project
        || delivery.event.target_generation != target.generation
        || !admitted_type
        || delivery.message_digest != crate::protocol::digest(&delivery.event.message)
        || store.delivery(&delivery.event.event_id)?.as_ref() != Some(delivery)
    {
        return Err("READINESS_WORK_DELIVERY_CHANGED".into());
    }
    Ok(())
}

#[cfg(any(windows, test))]
fn exact_hash(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(windows)]
fn inspect_readiness(
    store: &Store,
    project: &str,
    target: &Target,
    delivery: Option<&crate::store::Delivery>,
    mode: Mode,
    keep_current: &dyn Fn() -> Result<()>,
) -> Result<serde_json::Value> {
    let receipt_only = mode == Mode::Receipt;
    let response_only = matches!(
        mode,
        Mode::ResponseOwnerHeld
            | Mode::SentDiagnostics
            | Mode::AppMenu
            | Mode::Trace
            | Mode::HistoricalDiagnostics
            | Mode::HistoricalTrace
    );
    if !crate::protocol::valid_id(project) {
        return Err("READINESS_PROJECT_INVALID".into());
    }
    require_selection(store, project, target)?;
    keep_current()?;
    let _host = if mode == Mode::ResponseOwnerHeld {
        None
    } else {
        Some(store.host_lock()?)
    };
    let mut browser = Some(acquire_browser_quiescence(store)?);
    require_selection(store, project, target)?;
    keep_current()?;
    if let Some(delivery) = delivery {
        require_delivery(store, project, target, delivery, mode)?;
        if receipt_only {
            require_receipt_selection(store, delivery)?;
        }
    }
    // Verify installed identity without requiring new-chat/bootstrap support.
    installed_browser_directory(store)?;
    require_plain_install_directory(&store.root().join("runtime"))?;
    let python = crate::development_runtime::browser_child_path(
        &store.root().join("runtime/python.exe"),
        false,
    )?;
    let profile = crate::development_runtime::browser_child_path(
        &store.root().join("browser-profile"),
        true,
    )?;
    // A separately qualified controller can retain its exact observer artifact
    // beside the image, so later source edits cannot invalidate an operator's
    // pending read-only command. Both locations require the compiled digest;
    // a present bad adjacent artifact never falls back to mutable source.
    let source_primitives = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or("READINESS_SOURCE_UNAVAILABLE")?
        .join("scripts/wake_bridge.py");
    let image_directory = std::env::current_exe()
        .map_err(|_| "READINESS_SOURCE_UNAVAILABLE")?
        .parent()
        .ok_or("READINESS_SOURCE_UNAVAILABLE")?
        .to_path_buf();
    let expected = format!(
        "{:x}",
        Sha256::digest(include_bytes!("../../scripts/wake_bridge.py"))
    );
    let primitives = verified_packaged_primitives(&source_primitives, &image_directory, &expected)?;
    // Existing four-artifact packages already cover this compiled program in
    // the controller. No fifth unsigned probe file or source checkout is needed.
    let program = include_bytes!("../../scripts/wake_readiness_visual_probe.py");
    let loader = crate::readiness_probe::embedded_program_loader(program)?;
    let mut command = Command::new(python);
    command
        .arg("-I")
        .arg("-c")
        .arg(loader)
        .arg("--await-start")
        .arg("--profile")
        .arg(profile)
        .arg("--conversation-url")
        .arg(&target.url)
        .arg("--primitives")
        .arg(primitives)
        .arg("--primitives-sha256")
        .arg(expected)
        .arg("--read-only")
        .arg("--seconds")
        // Only the retained response owner waits for an already-delivered
        // assistant turn. Keep the same 90-second native containment ceiling.
        .arg(if mode == Mode::ResponseOwnerHeld || receipt_only {
            "60"
        } else {
            "20"
        })
        .current_dir(store.root());
    if mode == Mode::ResponseOwnerHeld {
        command.arg("--await-existing-response");
    }
    let delivery_hash = if let Some(delivery) = delivery {
        let path = store
            .root()
            .join("deliveries")
            .join(format!("{}.json", delivery.event.event_id));
        require_plain_install_file(&path)?;
        let hash = sha256_file(&path, "READINESS_WORK_DELIVERY_CHANGED")?;
        command
            .arg("--delivery-file")
            .arg(path)
            .arg("--delivery-sha256")
            .arg(&hash);
        if receipt_only {
            command.arg("--receipt-only");
        }
        if response_only {
            command.arg("--response-only");
        }
        if mode == Mode::SentDiagnostics && delivery.event.event_type == "source_review" {
            command.arg("--source-review-diagnostics");
        }
        // Retained-owner reobservation admits the same receipt-bound task
        // continuations as explicit diagnostics. Both are content-free and
        // require the Python reader's matching semantic-response flag.
        if matches!(
            mode,
            Mode::SentDiagnostics
                | Mode::ResponseOwnerHeld
                | Mode::AppMenu
                | Mode::Trace
                | Mode::HistoricalDiagnostics
                | Mode::HistoricalTrace
        ) {
            command.arg("--task-diagnostics");
        }
        if mode == Mode::AppMenu {
            command.arg("--inspect-app-menu");
        }
        if mode == Mode::Trace {
            command.arg("--inspect-response-trace");
        }
        if matches!(mode, Mode::HistoricalDiagnostics | Mode::HistoricalTrace) {
            command.arg("--historical-response");
        }
        if mode == Mode::HistoricalTrace {
            command.arg("--inspect-historical-trace");
        }
        Some(hash)
    } else {
        None
    };
    let mut rows = Vec::new();
    if matches!(mode, Mode::Trace | Mode::HistoricalTrace) {
        keep_current()?;
        fence_trace_attempt(
            store,
            delivery.ok_or("READINESS_WORK_DELIVERY_CHANGED")?,
            delivery_hash
                .as_deref()
                .ok_or("READINESS_WORK_DELIVERY_CHANGED")?,
        )?;
    }
    let result = observe_with_browser_owner(&mut browser, || {
        crate::readiness_probe::run_bounded_observed_program(
            &mut command,
            Duration::from_secs(90),
            &mut rows,
            program,
        )
    });
    // These errors positively follow Job-empty and output-reader exit. Other
    // failures retain their precise native error without claiming cleanup.
    if let Err(reason) = result
        && !matches!(
            reason,
            "PROBE_PROCESS_TIMEOUT"
                | "PROBE_PIPE_FAILED"
                | "PROBE_FAILED"
                | "PROBE_OUTPUT_FAILED"
                | "PROBE_OUTPUT_TOO_LARGE"
                | "PROBE_OUTPUT_INVALID"
        )
    {
        return Err(reason.into());
    }
    require_selection(store, project, target)?;
    keep_current()?;
    if let Some(delivery) = delivery {
        require_delivery(store, project, target, delivery, mode)?;
        let path = store
            .root()
            .join("deliveries")
            .join(format!("{}.json", delivery.event.event_id));
        if Some(sha256_file(&path, "READINESS_WORK_DELIVERY_CHANGED")?) != delivery_hash {
            return Err("READINESS_WORK_DELIVERY_CHANGED".into());
        }
    }
    let final_state = rows
        .iter()
        .rev()
        .find_map(|row| row.strip_prefix("PROBE:FINAL:"));
    let phase = rows
        .iter()
        .rev()
        .find_map(|row| row.strip_prefix("PROBE:PHASE:"));
    let surface = rows
        .iter()
        .rev()
        .find_map(|row| crate::readiness_probe::surface_observation(row));
    let tabs = rows
        .iter()
        .rev()
        .find_map(|row| crate::readiness_probe::tab_observation(row));
    let submission = rows
        .iter()
        .rev()
        .find_map(|row| crate::readiness_probe::submission_observation(row));
    let submission_state = rows
        .iter()
        .rev()
        .find_map(|row| row.strip_prefix("PROBE:SUBMISSION_STATE:"));
    let receipts: Vec<_> = rows
        .iter()
        .filter_map(|row| crate::readiness_probe::persisted_receipt(row))
        .collect();
    let receipt = if receipt_only
        && result.is_ok()
        && phase == Some("BROWSER_CLOSED")
        && final_state.is_some()
        && !rows.iter().any(|row| row == "PROBE:RECEIPT_STATE:UNPROVEN")
        && tabs
            .as_ref()
            .is_some_and(|v| v["state"] == "TARGET_TAB_EXACT" && v["candidateFrame"] == "TOP")
        && surface
            .as_ref()
            .is_some_and(|v| v["route"] == "EXACT" && v["document"] == "COMPLETE")
        && receipts.len() == 1
    {
        let receipt = &receipts[0];
        let d = delivery.ok_or("READINESS_WORK_DELIVERY_CHANGED")?;
        if receipt.event_id != d.event.event_id
            || receipt.target_generation != target.generation
            || receipt.target_digest != target.digest
            || receipt.message_digest != d.message_digest
            || receipt.sent_utc < store.submission_started_utc(d)?
            || receipt.sent_utc > now()
        {
            return Err("READINESS_RECEIPT_BINDING_INVALID".into());
        }
        Some(receipt)
    } else {
        None
    };
    let response = if response_only
        && result.is_ok()
        && phase == Some("BROWSER_CLOSED")
        && final_state.is_some()
        && tabs
            .as_ref()
            .is_some_and(|v| v["state"] == "TARGET_TAB_EXACT" && v["candidateFrame"] == "TOP")
        && surface
            .as_ref()
            .is_some_and(|v| v["route"] == "EXACT" && v["document"] == "COMPLETE")
        && !rows
            .iter()
            .any(|row| row.starts_with("PROBE:RESPONSE_STATE:"))
    {
        let values: Vec<_> = rows
            .iter()
            .filter_map(|row| {
                if matches!(mode, Mode::HistoricalDiagnostics | Mode::HistoricalTrace) {
                    crate::readiness_probe::historical_response_observation(row)
                } else {
                    crate::readiness_probe::sent_response_observation(row)
                }
            })
            .collect();
        if values.len() == 1 {
            response::validate_observation(
                delivery.ok_or("READINESS_WORK_DELIVERY_CHANGED")?,
                &values[0],
            )?;
            Some(values[0].clone())
        } else {
            None
        }
    } else {
        None
    };
    let diagnostics: Vec<_> = rows
        .iter()
        .filter_map(|row| crate::readiness_probe::task_response_diagnostics(row))
        .collect();
    let app_observation = rows
        .iter()
        .rev()
        .find_map(|row| crate::readiness_probe::composer_app_observation(row));
    let task_diagnostics = if matches!(
        mode,
        Mode::SentDiagnostics
            | Mode::AppMenu
            | Mode::Trace
            | Mode::HistoricalDiagnostics
            | Mode::HistoricalTrace
    ) && response
        .as_ref()
        .is_some_and(|v| v["stage"] == "RESPONSE_COMPLETE")
        && diagnostics.len() == 1
    {
        Some(&diagnostics[0])
    } else {
        None
    };
    let trace = rows
        .iter()
        .rev()
        .find_map(|row| crate::readiness_probe::trace_observation(row));
    let trace_failure = rows
        .iter()
        .rev()
        .find_map(|row| crate::readiness_probe::trace_failure(row));
    if matches!(mode, Mode::Trace | Mode::HistoricalTrace) {
        let path = store.root().join("logs").join(format!(
            "response-trace-{}.outcome.json",
            delivery
                .ok_or("READINESS_WORK_DELIVERY_CHANGED")?
                .event
                .event_id
        ));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|_| "READINESS_TRACE_OUTCOME_FAILED")?;
        let bytes = serde_json::to_vec(
            &serde_json::json!({"schemaVersion":1,"ownedTreeExited":true,"traceObservation":trace,"traceFailure":trace_failure,
            "phase":phase,"finalState":final_state,"recordedUtc":now(),"sendAttempted":false}),
        )
        .map_err(|_| "READINESS_TRACE_OUTCOME_FAILED")?;
        file.write_all(&bytes)
            .and_then(|_| file.sync_all())
            .map_err(|_| "READINESS_TRACE_OUTCOME_FAILED")?;
    }
    Ok(
        serde_json::json!({"action":if delivery.is_some() {"web_work_inspect"} else {"web_browser_inspect"},"projectId":project,
        "status":if result.is_ok() && final_state.is_some() {"BROWSER_READINESS_OBSERVED"} else {"BROWSER_OBSERVATION_INCOMPLETE"},
        "failureReason":result.err(),"lastPhase":phase,"finalState":final_state,
        "browserObservation":surface,"tabObservation":tabs,"observations":rows,
        "targetGeneration":target.generation,"targetDigest":target.digest,
        "eventId":delivery.map(|d| &d.event.event_id),"sourceDeliverySha256":delivery_hash,
        "submissionObservation":submission,"submissionObservationState":submission_state,
        "advisory":!receipt_only,"browserReadOnly":!matches!(mode,Mode::AppMenu|Mode::Trace|Mode::HistoricalTrace),"transientMenuInspection":mode==Mode::AppMenu,"transientTraceInspection":matches!(mode,Mode::Trace|Mode::HistoricalTrace),"diagnosticJournalChanged":matches!(mode,Mode::Trace|Mode::HistoricalTrace),"sendAttempted":false,
        "receiptCreated":false,"stateChanged":false,"retryAuthorized":false,"workResolved":false,
        "persistedReceipt":receipt,"receiptProofRequested":receipt_only,
        "responseObservation":if matches!(mode,Mode::HistoricalDiagnostics|Mode::HistoricalTrace) {None} else {response.clone()},
        "historicalResponseObservation":if matches!(mode,Mode::HistoricalDiagnostics|Mode::HistoricalTrace) {response} else {None},
        "historicalReadOnly":mode==Mode::HistoricalDiagnostics,
        "taskDiagnostics":task_diagnostics,"appPresentation":app_observation,"traceObservation":trace,"traceFailure":trace_failure,
        "appMenuObservation":rows.iter().rev().find_map(|row|crate::readiness_probe::app_menu_observation(row)),"reviewAuthorityGranted":false,
        "submissionOutcome":if receipt.is_some() {"PERSISTED_RECEIPT_PROVEN"} else {"NOT_ASSESSED"},"authenticationVerified":false,
        "ownedTreeExited":true,"hostStarted":false,"schedulerStarted":false}),
    )
}

#[cfg(not(windows))]
fn inspect_readiness(
    _: &Store,
    _: &str,
    _: &Target,
    _: Option<&crate::store::Delivery>,
    _: Mode,
    _: &dyn Fn() -> Result<()>,
) -> Result<serde_json::Value> {
    Err("READINESS_PLATFORM_UNSUPPORTED".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn unresolved_registered_login_blocks_ordinary_browser_owners_but_not_project_metadata() {
        let (store, host) = super::super::scheduler::tests::fixture("login-interrupted");
        drop(host);
        let root = store.root().parent().unwrap().to_path_buf();
        atomic(
            &store.root().join("control.json"),
            &Control {
                schema_version: 1,
                desired: "STOPPED".into(),
            },
        )
        .unwrap();
        let target = store.config().unwrap().targets["alpha"].clone();
        let marker = store.root().join("logs/profile-login-active.json");
        let marker_bytes = b"unknown interrupted owner must not be adopted";
        std::fs::write(&marker, marker_bytes).unwrap();
        let config = std::fs::read(store.root().join("config.json")).unwrap();
        for error in [
            acquire_browser_quiescence(&store).unwrap_err(),
            inspect_registered_readiness(&store, "alpha", &target, &|| Ok(())).unwrap_err(),
            login_registered_profile(&store, "alpha", &target, true, &|| Ok(())).unwrap_err(),
        ] {
            assert_eq!(error, "BROWSER_PROFILE_LOGIN_OWNER_RECONCILIATION_REQUIRED");
        }
        assert_eq!(std::fs::read(&marker).unwrap(), marker_bytes);
        assert_eq!(
            std::fs::read(store.root().join("config.json")).unwrap(),
            config
        );
        assert!(!store.root().join("browser-session.lock").exists());
        let independent = store
            .produce(
                "independent-login-metadata",
                "beta",
                "review_ready",
                "Fixture work",
            )
            .unwrap();
        assert_eq!(independent.project_id, "beta");
        drop(store.host_lock().unwrap());
        let resolved = root.canonicalize().unwrap();
        assert!(resolved.starts_with(std::env::temp_dir().canonicalize().unwrap()));
        assert!(
            resolved
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("catdesk-cooperative-login-interrupted-")
        );
        std::fs::remove_dir_all(resolved).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn registered_login_refuses_changed_or_busy_scope_before_browser_and_releases_its_leases() {
        use std::cell::Cell;
        for case in [
            "running",
            "target",
            "guard",
            "second-guard",
            "host",
            "browser",
        ] {
            let (store, host) = super::super::scheduler::tests::fixture("login-admission");
            let root = store.root().parent().unwrap().to_path_buf();
            atomic(
                &store.root().join("control.json"),
                &Control {
                    schema_version: 1,
                    desired: "STOPPED".into(),
                },
            )
            .unwrap();
            let mut held_host = Some(host);
            if case != "host" {
                drop(held_host.take());
            }
            let mut target = store.config().unwrap().targets["alpha"].clone();
            let expected = match case {
                "running" => {
                    atomic(
                        &store.root().join("control.json"),
                        &Control {
                            schema_version: 1,
                            desired: "RUNNING".into(),
                        },
                    )
                    .unwrap();
                    "READINESS_REQUIRES_STOPPED_WAKE"
                }
                "target" => {
                    target = Target::new(target.generation + 1, target.url.clone()).unwrap();
                    "READINESS_REGISTERED_TARGET_CHANGED"
                }
                "host" => "HOST_ALREADY_RUNNING",
                "browser" => "BROWSER_SESSION_BUSY",
                _ => "FIXTURE_PAIR_CHANGED",
            };
            let browser = (case == "browser").then(|| acquire_browser_quiescence(&store).unwrap());
            let config_before = std::fs::read(store.root().join("config.json")).unwrap();
            let control_before = std::fs::read(store.root().join("control.json")).unwrap();
            let checks = Cell::new(0);
            let guard = || {
                checks.set(checks.get() + 1);
                if case == "guard" || (case == "second-guard" && checks.get() == 2) {
                    Err("FIXTURE_PAIR_CHANGED".into())
                } else {
                    Ok(())
                }
            };
            assert_eq!(
                login_registered_profile(&store, "alpha", &target, false, &guard).unwrap_err(),
                expected,
                "{case}"
            );
            assert!(!store.root().join("logs/profile-login-active.json").exists());
            assert!(!store.root().join("runtime").exists());
            assert_eq!(
                std::fs::read(store.root().join("config.json")).unwrap(),
                config_before
            );
            assert_eq!(
                std::fs::read(store.root().join("control.json")).unwrap(),
                control_before
            );
            if case == "second-guard" {
                assert_eq!(checks.get(), 2);
            }
            drop(held_host);
            drop(browser);
            drop(store.host_lock().unwrap());
            drop(acquire_browser_quiescence(&store).unwrap());
            let event = store
                .produce(
                    "independent-login-beta",
                    "beta",
                    "review_ready",
                    "Fixture work",
                )
                .unwrap();
            assert_eq!(event.project_id, "beta");
            let resolved = root.canonicalize().unwrap();
            assert!(resolved.starts_with(std::env::temp_dir().canonicalize().unwrap()));
            assert!(
                resolved
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("catdesk-cooperative-login-admission-")
            );
            std::fs::remove_dir_all(resolved).unwrap();
        }
    }

    #[cfg(windows)]
    #[test]
    fn readiness_cleanup_unproved_exit_retains_browser_lane_without_blocking_project_metadata() {
        use std::os::windows::io::{AsRawHandle, FromRawHandle};
        for outcome in [Ok(()), Err("PROBE_FAILED"), Err("PROBE_CLEANUP_UNVERIFIED")] {
            let (store, lease) = super::super::scheduler::tests::fixture("readiness-exit-owner");
            drop(lease);
            let root = store.root().parent().unwrap().to_path_buf();
            let config_before = std::fs::read(store.root().join("config.json")).unwrap();
            let mut browser = Some(acquire_browser_quiescence(&store).unwrap());
            let raw = browser.as_ref().unwrap().as_raw_handle();
            assert_eq!(
                observe_with_browser_owner(&mut browser, || outcome),
                outcome
            );
            // Reclaim only this disposable fixture's intentionally retained
            // handle so assertions cannot leak it. Production never does this.
            let retained = if browser.is_none() {
                Some(unsafe { File::from_raw_handle(raw) })
            } else {
                None
            };
            assert_eq!(
                retained.is_some(),
                outcome == Err("PROBE_CLEANUP_UNVERIFIED")
            );
            drop(browser);
            let next = acquire_browser_quiescence(&store);
            assert_eq!(next.is_err(), retained.is_some());
            drop(next);
            let event = store
                .produce(
                    "independent-beta-work",
                    "beta",
                    "review_ready",
                    "Fixture work",
                )
                .unwrap();
            assert_eq!(event.project_id, "beta");
            assert_eq!(
                std::fs::read(store.root().join("config.json")).unwrap(),
                config_before
            );
            drop(retained);
            drop(acquire_browser_quiescence(&store).unwrap());
            let resolved = root.canonicalize().unwrap();
            assert!(resolved.starts_with(std::env::temp_dir().canonicalize().unwrap()));
            assert!(
                resolved
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("catdesk-cooperative-readiness-exit-owner-")
            );
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    fn receipt_diagnosis_fixture() -> serde_json::Value {
        serde_json::json!({"status":"BROWSER_OBSERVATION_INCOMPLETE", "ownedTreeExited":true,
            "failureReason":"PROBE_PROCESS_TIMEOUT", "lastPhase":"OBSERVING", "finalState":null,
            "submissionObservationState":null, "browserObservation":null, "tabObservation":null,
            "submissionObservation":null})
    }

    #[test]
    fn receipt_failure_diagnosis_preserves_fixed_timeout_without_private_rows_or_authority() {
        let mut observation = receipt_diagnosis_fixture();
        observation["observations"] =
            serde_json::json!(["PRIVATE_DRAFT", "https://private.invalid"]);
        observation["body"] = serde_json::json!("PRIVATE_CONTEXT");
        let diagnosis = receipt_failure_diagnosis(&observation).unwrap();
        assert_eq!(diagnosis["failureReason"], "PROBE_PROCESS_TIMEOUT");
        assert_eq!(diagnosis["submissionOutcome"], "UNKNOWN");
        assert_eq!(diagnosis["retryAuthorized"], false);
        assert!(!diagnosis.to_string().contains("PRIVATE"));
        assert!(diagnosis.get("observations").is_none());
        assert_eq!(receipt_failure_diagnosis(&diagnosis).unwrap(), diagnosis);
    }

    #[test]
    fn receipt_failure_diagnosis_rejects_unknown_codes_missing_fields_and_unverified_cleanup() {
        for (key, bad) in [
            ("status", serde_json::json!("HEALTHY")),
            ("failureReason", serde_json::json!("PRIVATE_EXCEPTION")),
            ("lastPhase", serde_json::json!("ARBITRARY_PHASE")),
            ("finalState", serde_json::json!("ARBITRARY_BODY")),
            ("submissionObservationState", serde_json::json!("SENT")),
            ("ownedTreeExited", serde_json::json!(false)),
            (
                "browserObservation",
                serde_json::json!({"body":"PRIVATE_CONTEXT"}),
            ),
            (
                "tabObservation",
                serde_json::json!({"url":"https://private.invalid"}),
            ),
            (
                "submissionObservation",
                serde_json::json!({"draft":"PRIVATE_DRAFT"}),
            ),
        ] {
            let mut observation = receipt_diagnosis_fixture();
            observation[key] = bad;
            assert_eq!(
                receipt_failure_diagnosis(&observation).unwrap_err(),
                "WEB_WORK_RECEIPT_DIAGNOSIS_INVALID",
                "{key}"
            );
        }
        for key in [
            "failureReason",
            "lastPhase",
            "finalState",
            "submissionObservationState",
            "browserObservation",
        ] {
            let mut observation = receipt_diagnosis_fixture();
            observation.as_object_mut().unwrap().remove(key);
            assert!(
                receipt_failure_diagnosis(&observation).is_err(),
                "missing {key}"
            );
        }
    }

    #[test]
    fn task_manual_wake_receipt_probe_requires_an_exact_submission_witness() {
        let (store, lease) = super::super::scheduler::tests::fixture("manual-wake-receipt-probe");
        let target = store.config().unwrap().targets["alpha"].clone();
        let event = store
            .produce_expected_wake(
                "alpha",
                "Continue the fixture",
                &target,
                crate::store::WakeIntent {
                    purpose: crate::protocol::WakePurpose::ManualEndTurn,
                    source_event_id: &format!("web-work-{}", "a".repeat(64)),
                    source_turn_id: "fixture-turn",
                    priority: 0,
                    ttl_seconds: 600,
                },
            )
            .unwrap();
        let claimed = store.claim(&event, &lease).unwrap();
        assert!(require_receipt_selection(&store, &claimed).is_err());
        let submitting = store
            .transition(
                &event.event_id,
                lease.owner(),
                Phase::Submitting,
                None,
                None,
            )
            .unwrap();
        require_receipt_selection(&store, &submitting).unwrap();
        require_delivery(&store, "alpha", &target, &submitting, Mode::Receipt).unwrap();
        assert!(require_delivery(&store, "beta", &target, &submitting, Mode::Receipt).is_err());
        assert!(require_delivery(&store, "alpha", &target, &submitting, Mode::Advisory).is_err());
        assert_eq!(store.delivery(&event.event_id).unwrap(), Some(submitting));
        let receipt = Receipt {
            schema_version: 1,
            event_id: event.event_id.clone(),
            target_generation: target.generation,
            target_digest: target.digest.clone(),
            message_digest: crate::protocol::digest(&event.message),
            sent_utc: now(),
            evidence: "EXACT_USER_MESSAGE_APPENDED".into(),
        };
        store
            .record_exact_receipt_timer(&event.event_id, &receipt)
            .unwrap();
        let sent = store
            .transition(
                &event.event_id,
                lease.owner(),
                Phase::Sent,
                Some(receipt),
                None,
            )
            .unwrap();
        assert_eq!(
            require_delivery(&store, "alpha", &target, &sent, Mode::SentDiagnostics).unwrap_err(),
            "MANUAL_WAKE_USE_REVIEW_REOBSERVE"
        );
        assert_ne!(
            require_delivery(&store, "beta", &target, &sent, Mode::SentDiagnostics).unwrap_err(),
            "MANUAL_WAKE_USE_REVIEW_REOBSERVE"
        );
        assert!(require_delivery(&store, "alpha", &target, &sent, Mode::Trace).is_err());
        assert_eq!(store.delivery(&event.event_id).unwrap(), Some(sent));
    }

    #[test]
    fn sent_continuation_inspection_requires_exact_semantic_receipt_without_retry_or_mutation() {
        let (store, lease) = super::super::scheduler::tests::fixture("sent-continuation-inspect");
        let target = store.config().unwrap().targets["alpha"].clone();
        let event = store
            .produce_expected_wake(
                "alpha",
                "Continue exact context",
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
        let claimed = store.claim(&event, &lease).unwrap();
        assert!(
            require_delivery(&store, "alpha", &target, &claimed, Mode::SentDiagnostics).is_err()
        );
        require_delivery(&store, "alpha", &target, &claimed, Mode::Advisory).unwrap();
        let submitting = store
            .transition(
                &event.event_id,
                lease.owner(),
                Phase::Submitting,
                None,
                None,
            )
            .unwrap();
        require_delivery(&store, "alpha", &target, &submitting, Mode::Advisory).unwrap();
        assert!(require_delivery(&store, "beta", &target, &submitting, Mode::Advisory).is_err());
        let receipt = Receipt {
            schema_version: 1,
            event_id: event.event_id.clone(),
            target_generation: target.generation,
            target_digest: target.digest.clone(),
            message_digest: crate::protocol::digest(&event.message),
            sent_utc: now(),
            evidence: "EXACT_USER_MESSAGE_APPENDED".into(),
        };
        store
            .record_exact_receipt_timer(&event.event_id, &receipt)
            .unwrap();
        let sent = store
            .transition(
                &event.event_id,
                lease.owner(),
                Phase::Sent,
                Some(receipt),
                None,
            )
            .unwrap();
        let path = store
            .root()
            .join("deliveries")
            .join(format!("{}.json", event.event_id));
        let before = std::fs::read(&path).unwrap();
        require_delivery(&store, "alpha", &target, &sent, Mode::SentDiagnostics).unwrap();
        assert_eq!(
            inspect_sent_task_app_menu(&store, "alpha", &target, &event.event_id, &|| Ok(()))
                .unwrap_err(),
            "READINESS_COMPLETED_RESPONSE_REQUIRED"
        );
        assert!(require_delivery(&store, "alpha", &target, &sent, Mode::Advisory).is_err());
        assert!(require_delivery(&store, "beta", &target, &sent, Mode::SentDiagnostics).is_err());
        let mut unknown = sent.clone();
        unknown.phase = Phase::Submitting;
        unknown.receipt = None;
        assert!(
            require_delivery(&store, "alpha", &target, &unknown, Mode::SentDiagnostics).is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(
            inspect_sent_task_trace(&store, "alpha", &target, &event.event_id, &|| Ok(()))
                .unwrap_err(),
            "READINESS_COMPLETED_RESPONSE_REQUIRED"
        );
        assert_eq!(
            inspect_historical_task_trace(&store, "alpha", &target, &event.event_id, &|| Ok(()))
                .unwrap_err(),
            "READINESS_COMPLETED_RESPONSE_REQUIRED"
        );
        assert_eq!(
            inspect_historical_task_response(&store, "alpha", &target, &event.event_id, &|| Ok(()))
                .unwrap_err(),
            "READINESS_COMPLETED_RESPONSE_REQUIRED"
        );
        assert_eq!(
            inspect_historical_task_response(&store, "alpha", &target, "missing-event", &|| Ok(()))
                .unwrap_err(),
            "RESPONSE_HISTORY_RECEIPT_OR_TIMER_REFUSED"
        );
        store.complete_timer(&event.event_id).unwrap();
        let hash = sha256_file(&path, "fixture").unwrap();
        fence_trace_attempt(&store, &sent, &hash).unwrap();
        let fence = store
            .root()
            .join("logs")
            .join(format!("response-trace-{}.attempt.json", event.event_id));
        let witness = std::fs::read(&fence).unwrap();
        assert_eq!(
            fence_trace_attempt(&store, &sent, &"f".repeat(64)).unwrap_err(),
            "READINESS_TRACE_ALREADY_RECORDED"
        );
        assert_eq!(std::fs::read(&fence).unwrap(), witness);
        assert!(!String::from_utf8(witness).unwrap().contains(&event.message));
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn sent_delivery_requires_explicit_receipt_bound_response_scope() {
        let (store, lease) = super::super::scheduler::tests::fixture("ordinary-response-scope");
        drop(lease);
        let target = store.config().unwrap().targets["alpha"].clone();
        let event = store
            .produce_expected_with_audit(
                &format!("web-work-{}", "a".repeat(64)),
                "alpha",
                "engineering_attention",
                "ordinary response",
                &target,
                &[],
            )
            .unwrap();
        let host = store.host_lock().unwrap();
        let claimed = store.claim(&event, &host).unwrap();
        store
            .transition(
                &event.event_id,
                &claimed.owner,
                Phase::Submitting,
                None,
                None,
            )
            .unwrap();
        let receipt = Receipt {
            schema_version: 1,
            event_id: event.event_id.clone(),
            target_generation: target.generation,
            target_digest: target.digest.clone(),
            message_digest: crate::protocol::digest(&event.message),
            sent_utc: now(),
            evidence: "EXACT_USER_MESSAGE_APPENDED".into(),
        };
        store
            .record_exact_receipt_timer(&event.event_id, &receipt)
            .unwrap();
        let sent = store
            .transition(
                &event.event_id,
                &claimed.owner,
                Phase::Sent,
                Some(receipt),
                None,
            )
            .unwrap();
        drop(host);
        require_delivery(&store, "alpha", &target, &sent, Mode::SentDiagnostics).unwrap();
        assert!(require_delivery(&store, "alpha", &target, &sent, Mode::Advisory).is_err());
        assert!(require_delivery(&store, "beta", &target, &sent, Mode::SentDiagnostics).is_err());
        let mut foreign = sent.clone();
        foreign.message_digest = "b".repeat(64);
        assert!(
            require_delivery(&store, "alpha", &target, &foreign, Mode::SentDiagnostics).is_err()
        );
    }

    #[test]
    fn source_review_is_readonly_diagnostics_only_with_exact_sent_receipt_and_timer() {
        let (store, lease) = super::super::scheduler::tests::fixture("review-response-scope");
        let target = store.config().unwrap().targets["alpha"].clone();
        let event = store
            .produce_expected_with_audit(
                &format!("web-work-{}", "a".repeat(64)),
                "alpha",
                "source_review",
                "frozen public review",
                &target,
                &["catdesk-review-v1:original-grant".into()],
            )
            .unwrap();
        let claimed = store.claim(&event, &lease).unwrap();
        assert!(
            require_delivery(&store, "alpha", &target, &claimed, Mode::SentDiagnostics).is_err()
        );
        store
            .transition(
                &event.event_id,
                lease.owner(),
                Phase::Submitting,
                None,
                None,
            )
            .unwrap();
        let receipt = Receipt {
            schema_version: 1,
            event_id: event.event_id.clone(),
            target_generation: target.generation,
            target_digest: target.digest.clone(),
            message_digest: crate::protocol::digest(&event.message),
            sent_utc: now(),
            evidence: "EXACT_USER_MESSAGE_APPENDED".into(),
        };
        store
            .record_exact_receipt_timer(&event.event_id, &receipt)
            .unwrap();
        let sent = store
            .transition(
                &event.event_id,
                lease.owner(),
                Phase::Sent,
                Some(receipt),
                None,
            )
            .unwrap();
        let path = store
            .root()
            .join(format!("deliveries/{}.json", event.event_id));
        let timer = store.root().join(format!("turns/{}.json", event.event_id));
        let before = std::fs::read(&path).unwrap();
        let timer_before = std::fs::read(&timer).unwrap();
        require_delivery(&store, "alpha", &target, &sent, Mode::SentDiagnostics).unwrap();
        for mode in [
            Mode::Advisory,
            Mode::Receipt,
            Mode::ResponseOwnerHeld,
            Mode::AppMenu,
            Mode::Trace,
            Mode::HistoricalDiagnostics,
            Mode::HistoricalTrace,
        ] {
            assert!(require_delivery(&store, "alpha", &target, &sent, mode).is_err());
        }
        assert!(require_delivery(&store, "beta", &target, &sent, Mode::SentDiagnostics).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(std::fs::read(&timer).unwrap(), timer_before);
        for case in [
            "missing-ref",
            "extra-ref",
            "empty-grant",
            "invalid-grant",
            "long-grant",
            "event-id",
            "unknown",
            "digest",
            "generation",
            "receipt",
        ] {
            let mut changed = sent.clone();
            match case {
                "missing-ref" => changed.event.audit_references.clear(),
                "extra-ref" => changed
                    .event
                    .audit_references
                    .push("catdesk-review-v1:other".into()),
                "empty-grant" => changed.event.audit_references[0] = "catdesk-review-v1:".into(),
                "invalid-grant" => {
                    changed.event.audit_references[0] = "catdesk-review-v1:bad/grant".into()
                }
                "long-grant" => {
                    changed.event.audit_references[0] =
                        format!("catdesk-review-v1:{}", "a".repeat(129))
                }
                "event-id" => changed.event.event_id = format!("wake-intent-{}", "a".repeat(64)),
                "unknown" => {
                    changed.phase = Phase::Submitting;
                    changed.receipt = None;
                }
                "digest" => changed.message_digest = "b".repeat(64),
                "generation" => changed.event.target_generation += 1,
                _ => changed.receipt.as_mut().unwrap().evidence = "UNVERIFIED".into(),
            }
            crate::store::atomic(&path, &changed).unwrap();
            let changed_bytes = std::fs::read(&path).unwrap();
            assert!(
                require_delivery(&store, "alpha", &target, &changed, Mode::SentDiagnostics)
                    .is_err(),
                "{case}"
            );
            assert_eq!(std::fs::read(&path).unwrap(), changed_bytes);
            assert_eq!(std::fs::read(&timer).unwrap(), timer_before);
        }
        crate::store::atomic(&path, &sent).unwrap();
        std::fs::remove_file(&timer).unwrap();
        assert!(require_delivery(&store, "alpha", &target, &sent, Mode::SentDiagnostics).is_err());
        assert!(!timer.exists());
        assert_eq!(std::fs::read(path).unwrap(), before);
    }

    #[test]
    fn four_artifact_layout_needs_only_matching_sibling_bridge_not_source_or_probe() {
        let root = std::env::temp_dir().join(format!(
            "wake-reader-package-{}-{}",
            std::process::id(),
            now()
        ));
        std::fs::create_dir(&root).unwrap();
        let source = root.join("absent-source/wake_bridge.py");
        let bridge = root.join("wake_bridge.py");
        std::fs::write(&bridge, b"reviewed").unwrap();
        let expected = format!("{:x}", Sha256::digest(b"reviewed"));
        assert_eq!(
            verified_packaged_primitives(&source, &root, &expected).unwrap(),
            bridge
        );
        assert!(!root.join("wake_readiness_visual_probe.py").exists());
        std::fs::write(&bridge, b"changed").unwrap();
        assert_eq!(
            verified_packaged_primitives(&source, &root, &expected).unwrap_err(),
            "READINESS_SOURCE_HASH_MISMATCH"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn packaged_observer_survives_source_edits_but_bad_adjacent_never_falls_back() {
        let root = std::env::temp_dir().join(format!(
            "readiness-artifact-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let source = root.join("source.py");
        let adjacent = root.join("browser-observer");
        std::fs::write(&source, b"reviewed").unwrap();
        let expected = format!("{:x}", Sha256::digest(b"reviewed"));
        assert_eq!(
            verified_primitives(&source, &adjacent, &expected).unwrap(),
            source
        );
        std::fs::create_dir(&adjacent).unwrap();
        let retained = adjacent.join("wake_bridge.py");
        std::fs::write(&retained, b"reviewed").unwrap();
        std::fs::write(&source, b"later source revision").unwrap();
        assert_eq!(
            verified_primitives(&source, &adjacent, &expected).unwrap(),
            retained
        );
        std::fs::write(&source, b"reviewed").unwrap();
        std::fs::write(&retained, b"unreviewed").unwrap();
        assert_eq!(
            verified_primitives(&source, &adjacent, &expected).unwrap_err(),
            "READINESS_SOURCE_HASH_MISMATCH"
        );
        let probe_source = root.join("wake_readiness_visual_probe.py");
        std::fs::write(&probe_source, b"reviewed").unwrap();
        // Once adjacent ownership is selected, missing/bad scripts cannot
        // silently fall back to mutable source, even if that source matches.
        assert!(
            verified_observer_asset(
                &probe_source,
                &adjacent,
                "wake_readiness_visual_probe.py",
                &expected
            )
            .is_err()
        );
        let probe_adjacent = adjacent.join("wake_readiness_visual_probe.py");
        std::fs::write(&probe_adjacent, b"reviewed").unwrap();
        assert_eq!(
            verified_observer_asset(
                &probe_source,
                &adjacent,
                "wake_readiness_visual_probe.py",
                &expected
            )
            .unwrap(),
            probe_adjacent
        );
        std::fs::write(&probe_adjacent, b"unreviewed").unwrap();
        assert_eq!(
            verified_observer_asset(
                &probe_source,
                &adjacent,
                "wake_readiness_visual_probe.py",
                &expected
            )
            .unwrap_err(),
            "READINESS_SOURCE_HASH_MISMATCH"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ambiguous_ordinary_inspection_preserves_delivery_and_refuses_changed_identity() {
        for phase in [Phase::Claimed, Phase::Submitting, Phase::Attention] {
            let (store, lease) = super::super::scheduler::tests::fixture("ordinary-inspection");
            drop(lease);
            atomic(
                &store.root().join("control.json"),
                &Control {
                    schema_version: 1,
                    desired: "STOPPED".into(),
                },
            )
            .unwrap();
            let target = store.config().unwrap().targets["alpha"].clone();
            let event = store
                .produce_expected_with_audit(
                    &format!("web-work-{}", "a".repeat(64)),
                    "alpha",
                    "engineering_attention",
                    "ordinary invitation",
                    &target,
                    &[],
                )
                .unwrap();
            let host = store.host_lock().unwrap();
            let claimed = store.claim(&event, &host).unwrap();
            let delivery = if phase == Phase::Claimed {
                claimed.clone()
            } else {
                store
                    .transition(
                        &event.event_id,
                        &claimed.owner,
                        phase,
                        None,
                        Some("retained-uncertainty".into()),
                    )
                    .unwrap()
            };
            drop(host);
            let path = store
                .root()
                .join("deliveries")
                .join(format!("{}.json", event.event_id));
            let before = std::fs::read(&path).unwrap();
            require_delivery(&store, "alpha", &target, &delivery, Mode::Advisory).unwrap();
            for field in ["project", "digest", "message", "phase", "event", "target"] {
                let mut changed = delivery.clone();
                match field {
                    "project" => changed.event.project_id = "beta".into(),
                    "digest" => changed.message_digest = "f".repeat(64),
                    "message" => changed.event.message = "foreign instruction".into(),
                    "phase" => changed.phase = Phase::Sent,
                    "event" => changed.event.event_id = format!("web-work-{}", "b".repeat(64)),
                    _ => changed.target = Target::new(2, target.url.clone()).unwrap(),
                }
                assert!(
                    require_delivery(&store, "alpha", &target, &changed, Mode::Advisory).is_err()
                );
            }
            #[cfg(windows)]
            assert_eq!(
                inspect_registered_delivery_readiness(
                    &store,
                    "alpha",
                    &target,
                    &delivery,
                    &|| Err("GUARD_CANCELLED".into())
                )
                .unwrap_err(),
                "GUARD_CANCELLED"
            );
            assert_eq!(std::fs::read(&path).unwrap(), before);
            assert_eq!(store.delivery(&event.event_id).unwrap(), Some(delivery));
        }
    }

    #[test]
    fn readiness_selection_refuses_running_or_changed_project_without_browser() {
        let root = std::env::temp_dir().join(format!(
            "readiness-selection-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = Store::open(&root).unwrap();
        store.initialize().unwrap();
        let target = Target::new(1, "https://chatgpt.com/c/readiness-fixture".into()).unwrap();
        atomic(
            &root.join("control.json"),
            &Control {
                schema_version: 1,
                desired: "RUNNING".into(),
            },
        )
        .unwrap();
        assert_eq!(
            require_selection(&store, "alpha", &target).unwrap_err(),
            "READINESS_REQUIRES_STOPPED_WAKE"
        );
        atomic(
            &root.join("control.json"),
            &Control {
                schema_version: 1,
                desired: "STOPPED".into(),
            },
        )
        .unwrap();
        // No target registration is permission to observe an arbitrary URL.
        assert!(require_selection(&store, "alpha", &target).is_err());
        let actual = store.set_target("alpha", 0, &target.url).unwrap();
        require_selection(&store, "alpha", &actual).unwrap();
        assert_eq!(
            require_selection(&store, "beta", &actual).unwrap_err(),
            "READINESS_REGISTERED_TARGET_CHANGED"
        );
        let changed = store
            .set_target("alpha", 1, "https://chatgpt.com/c/other-fixture")
            .unwrap();
        assert_eq!(
            require_selection(&store, "alpha", &actual).unwrap_err(),
            "READINESS_REGISTERED_TARGET_CHANGED"
        );
        require_selection(&store, "alpha", &changed).unwrap();
        #[cfg(windows)]
        {
            // Real file leases refuse before package/interpreter admission.
            let host = store.host_lock().unwrap();
            assert_eq!(
                inspect_registered_readiness(&store, "alpha", &changed, &|| Ok(())).unwrap_err(),
                "HOST_ALREADY_RUNNING"
            );
            drop(host);
            let browser = acquire_browser_quiescence(&store).unwrap();
            assert_eq!(
                inspect_registered_readiness(&store, "alpha", &changed, &|| Ok(())).unwrap_err(),
                "BROWSER_SESSION_BUSY"
            );
            drop(browser);
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
