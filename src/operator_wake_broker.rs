//! Wake maintenance submission in the existing CatDesk controller process.
//!
//! The legacy inventory intentionally refuses live CatDeskWakeHost.exe actors.
//! A Host-named installer client waiting for that broker therefore cannot be
//! the submission process. The signed route never starts the service. Only
//! the existing native local updater may start it for an admitted fresh request.
//! Neither route renames a host, exempts a PID, signs or retries a submission.

use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{fs::File, io::Read, path::PathBuf};

const MAX_ENVELOPE: usize = 16 * 1024;
const ARGUMENTS: &str = "WAKE_MAINTENANCE_ARGUMENTS_INVALID";

pub(crate) fn refusal(error: &str) -> Value {
    // Forward only native category tokens, never an arbitrary OS/path/body.
    let code = if (error.starts_with("WAKE_")
        || error.starts_with("HOST_INSTALL_")
        || error == "WEB_DEVELOPMENT_INSTALLED_OPERATION_UNAVAILABLE")
        && (3..=96).contains(&error.len())
        && error
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    {
        error
    } else {
        "WAKE_MAINTENANCE_REFUSED_INSPECT_RECORDS"
    };
    serde_json::json!({"error":code})
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Action {
    Preflight,
    Submit(Submission),
    PreflightLocal(Submission),
    UpdateLocalOnce(Submission),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Submission {
    approval: PathBuf,
    expected_sha256: String,
}

pub(crate) fn parse(args: &[String]) -> Result<Action, String> {
    if args == ["operator", "wake-broker", "preflight"] {
        return Ok(Action::Preflight);
    }
    if args.len() != 7 || args[..2] != ["operator", "wake-broker"] {
        return Err(ARGUMENTS.into());
    }
    let action: fn(Submission) -> Action =
        match (args[2].as_str(), args[3].as_str(), args[5].as_str()) {
            ("submit-signed-selection", "--approval-file", "--expected-approval-sha256") => {
                Action::Submit
            }
            ("preflight-local-update", "--request-file", "--expected-request-sha256") => {
                Action::PreflightLocal
            }
            ("update-local-once", "--request-file", "--expected-request-sha256") => {
                Action::UpdateLocalOnce
            }
            _ => return Err(ARGUMENTS.into()),
        };
    if args[4].is_empty()
        || args[4].len() > 4096
        || args[4].chars().any(char::is_control)
        || !local_absolute_path(&args[4])
        || args[6].len() != 64
        || !args[6]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(ARGUMENTS.into());
    }
    Ok(action(Submission {
        approval: args[4].clone().into(),
        expected_sha256: args[6].clone(),
    }))
}

fn local_absolute_path(value: &str) -> bool {
    use std::path::{Component, Path};
    let path = Path::new(value);
    if !path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, Component::CurDir | Component::ParentDir))
    {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    }
    #[cfg(not(windows))]
    true
}

fn require_controller_role(image: &std::path::Path) -> Result<(), String> {
    if !image
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("catdesk.exe"))
    {
        return Err("WAKE_MAINTENANCE_CONTROLLER_ROLE_REQUIRED".into());
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SignedFrame {
    payload: Value,
    signature_hex: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalFrame {
    authorization: String,
    payload: Value,
}

// The same bounded file handle and hash check protect both disjoint formats.
fn with_frozen_bytes(
    action: Submission,
    submit_once: impl FnOnce(&[u8]) -> Result<Value, String>,
) -> Result<Value, String> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Hold the exact consumed bytes against write/delete while the one
        // native submission runs. No later operation consumes the pathname.
        options.share_mode(1).custom_flags(0x0020_0000);
    }
    let mut file = options
        .open(&action.approval)
        .map_err(|_| "WAKE_MAINTENANCE_ENVELOPE_UNAVAILABLE")?;
    let metadata = file
        .metadata()
        .map_err(|_| "WAKE_MAINTENANCE_ENVELOPE_UNAVAILABLE")?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err("WAKE_MAINTENANCE_ENVELOPE_UNSAFE".into());
        }
    }
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > MAX_ENVELOPE as u64 {
        return Err("WAKE_MAINTENANCE_ENVELOPE_SIZE_INVALID".into());
    }
    let raw = read_bounded(&mut file)?;
    if raw.len() as u64 != metadata.len()
        || format!("{:x}", Sha256::digest(&raw)) != action.expected_sha256
    {
        return Err("WAKE_MAINTENANCE_ENVELOPE_HASH_MISMATCH".into());
    }
    let result = submit_once(&raw);
    drop(file);
    result
}

fn with_frozen_request(
    action: Submission,
    submit_once: impl FnOnce(&[u8]) -> Result<Value, String>,
) -> Result<Value, String> {
    with_frozen_bytes(action, |raw| {
        let frame: SignedFrame =
            serde_json::from_slice(raw).map_err(|_| "WAKE_MAINTENANCE_SIGNED_FRAME_INVALID")?;
        if frame.signature_hex.len() != 128
            || !frame
                .signature_hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || frame.payload["schemaVersion"] != 3
            || frame.payload["operation"] != "SELECT_SAME_STATE_RELEASE"
        {
            return Err("WAKE_MAINTENANCE_SIGNED_FRAME_INVALID".into());
        }
        // This framing/hash check grants no signature or transaction authority.
        // Native policy/service/pipe attestation and the broker verify the original
        // complete signed bytes. The wrapper retains its durable one-shot fence.
        submit_once(raw)
    })
}

fn with_local_selection(
    action: Submission,
    check_or_submit: impl FnOnce(&[u8]) -> Result<Value, String>,
) -> Result<Value, String> {
    with_frozen_bytes(action, |raw| {
        // Only ordinary selection. The native decoder independently checks
        // every field and canonical byte before policy or service access.
        let frame: LocalFrame =
            serde_json::from_slice(raw).map_err(|_| "WAKE_MAINTENANCE_LOCAL_FRAME_INVALID")?;
        if frame.authorization != "LOCAL_USER_POLICY"
            || frame.payload["schemaVersion"] != 3
            || frame.payload["operation"] != "SELECT_SAME_STATE_RELEASE"
            || frame.payload["rollbackAuthority"]["mode"] != "VERIFIED_WORKING_PREVIOUS"
        {
            return Err("WAKE_MAINTENANCE_LOCAL_FRAME_INVALID".into());
        }
        check_or_submit(raw)
    })
}

fn read_bounded(file: &mut File) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    file.take(MAX_ENVELOPE as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "WAKE_MAINTENANCE_ENVELOPE_UNAVAILABLE")?;
    if bytes.len() > MAX_ENVELOPE {
        return Err("WAKE_MAINTENANCE_ENVELOPE_SIZE_INVALID".into());
    }
    Ok(bytes)
}

pub(crate) fn execute(action: Action) -> Result<Value, String> {
    require_controller_role(
        &std::env::current_exe().map_err(|_| "WAKE_MAINTENANCE_CONTROLLER_ROLE_UNAVAILABLE")?,
    )?;
    #[cfg(windows)]
    {
        match action {
            Action::Preflight => {
                let broker =
                    catdesk_wake::install_broker_preflight::inspect_fixed_broker_read_only()?;
                let policy =
                    catdesk_wake::install_broker_policy::load_fixed_broker_policy_read_only()?;
                Ok(serde_json::json!({
                    "action":"wake_broker_maintenance_preflight",
                    "contract":"CATDESK_WAKE_BROKER_MAINTENANCE_V1",
                    "signedSelectionSubmissionSupported":true,
                    "broker":broker,"policy":policy.readback()?,
                    "sameState":policy.same_state_configuration_status()?,
                    "stateStoreOpened":false,"serviceStarted":false,
                    "approvalSubmitted":false,"installationAttempted":false
                }))
            }
            Action::PreflightLocal(submission) => with_local_selection(
                submission,
                catdesk_wake::install_broker_client::inspect_fresh_local_user_update,
            ),
            Action::UpdateLocalOnce(submission) => with_local_selection(
                submission,
                catdesk_wake::install_broker_client::update_fixed_broker_local_once,
            ),
            Action::Submit(submission) => with_frozen_request(submission, |raw| {
                catdesk_wake::install_broker_preflight::inspect_fixed_broker_read_only()?;
                let policy =
                    catdesk_wake::install_broker_policy::load_fixed_broker_policy_read_only()?;
                catdesk_wake::install_broker_client::connect_fixed_broker_for_approval(&policy)?
                    .submit_same_state_approval_v3(raw)
            }),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = action;
        Err("WAKE_BROKER_WINDOWS_REQUIRED".into())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);

    struct Fixture {
        root: PathBuf,
        input: PathBuf,
    }
    impl Fixture {
        fn new(raw: &[u8]) -> (Self, Submission) {
            let root = std::env::temp_dir().join(format!(
                "catdesk-maintenance-frame-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::SeqCst)
            ));
            std::fs::create_dir(&root).unwrap();
            let input = root.join("envelope.json");
            std::fs::write(&input, raw).unwrap();
            let action = Submission {
                approval: input.clone(),
                expected_sha256: format!("{:x}", Sha256::digest(raw)),
            };
            (Self { root, input }, action)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let cleanup =
                std::fs::remove_file(&self.input).and_then(|()| std::fs::remove_dir(&self.root));
            if let Err(error) = cleanup {
                eprintln!("fixture retained after cleanup refusal: {error}");
                if !std::thread::panicking() {
                    panic!("fixture cleanup did not complete: {error}");
                }
            }
        }
    }
    fn raw() -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({"payload":{"schemaVersion":3,"operation":"SELECT_SAME_STATE_RELEASE"},"signatureHex":"a".repeat(128)})).unwrap()
    }
    fn arguments() -> Vec<String> {
        [
            "operator",
            "wake-broker",
            "submit-signed-selection",
            "--approval-file",
            r"C:\fixed\envelope.json",
            "--expected-approval-sha256",
            &"a".repeat(64),
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    }
    #[test]
    fn exact_closed_arguments_and_controller_role() {
        assert!(parse(&arguments()).is_ok());
        assert_eq!(
            parse(&["operator".into(), "wake-broker".into(), "preflight".into()]),
            Ok(Action::Preflight)
        );
        assert!(matches!(
            crate::operator_facade::parse_operator_action(arguments()),
            Ok(Some(crate::operator_facade::OperatorAction::WakeBroker(_)))
        ));
        for index in 0..7 {
            let mut args = arguments();
            match index {
                0 => {
                    args.push("--start".into());
                }
                1 => args[2] = "retry".into(),
                2 => args[4] = "relative.json".into(),
                3 => args[6] = "A".repeat(64),
                4 => args[5] = "--hash".into(),
                5 => args[4] = r"\\untrusted\share\envelope.json".into(),
                _ => args[4] = r"C:\fixed\..\envelope.json".into(),
            }
            assert!(parse(&args).is_err());
        }
        assert!(require_controller_role(std::path::Path::new(r"C:\qualified\catdesk.exe")).is_ok());
        assert!(
            require_controller_role(std::path::Path::new(r"C:\qualified\CatDeskWakeHost.exe"))
                .is_err()
        );
    }
    #[test]
    fn refusal_preserves_native_categories_without_arbitrary_diagnostics() {
        for code in [
            ARGUMENTS,
            "WAKE_SAME_STATE_RESULT_UNKNOWN_NO_RETRY",
            "WAKE_BROKER_CLIENT_TOKEN_UNPROVEN",
            "HOST_INSTALL_ACCESS_DENIED",
            "WEB_DEVELOPMENT_INSTALLED_OPERATION_UNAVAILABLE",
        ] {
            assert_eq!(refusal(code), serde_json::json!({"error":code}));
        }
        for private in [
            r"WAKE_REFUSED: C:\private\path",
            "WAKE_REFUSED\nPRIVATE_BODY",
            "PRIVATE_EXECUTION_KEY",
            "WAKE_lowercase",
            &format!("WAKE_{}", "X".repeat(96)),
        ] {
            assert_eq!(
                refusal(private),
                serde_json::json!({"error":"WAKE_MAINTENANCE_REFUSED_INSPECT_RECORDS"})
            );
        }
    }
    #[test]
    fn other_operations_and_invalid_signatures_refuse_before_transport() {
        for (field, value) in [
            (
                "operation",
                Value::String("ROLLBACK_SAME_STATE_RELEASE".into()),
            ),
            ("schemaVersion", Value::from(2)),
        ] {
            let mut frame: Value = serde_json::from_slice(&raw()).unwrap();
            frame["payload"][field] = value;
            let (_f, action) = Fixture::new(&serde_json::to_vec(&frame).unwrap());
            assert!(with_frozen_request(action, |_| panic!("must not submit")).is_err());
        }
        let mut frame: Value = serde_json::from_slice(&raw()).unwrap();
        frame["signatureHex"] = Value::String("g".repeat(128));
        let (_f, action) = Fixture::new(&serde_json::to_vec(&frame).unwrap());
        assert!(with_frozen_request(action, |_| panic!("must not submit")).is_err());
    }
    #[test]
    fn hash_or_frame_refusal_never_reaches_submission() {
        let (_f, mut action) = Fixture::new(&raw());
        action.expected_sha256 = "0".repeat(64);
        assert_eq!(
            with_frozen_request(action, |_| panic!("must not submit")).unwrap_err(),
            "WAKE_MAINTENANCE_ENVELOPE_HASH_MISMATCH"
        );
        for raw in [b"{}".to_vec(), vec![b'x';MAX_ENVELOPE+1], b"".to_vec(), serde_json::to_vec(&serde_json::json!({"payload":{"schemaVersion":3,"operation":"SELECT_SAME_STATE_RELEASE"},"signatureHex":"a".repeat(128),"authorization":"LOCAL_USER_POLICY"})).unwrap()] {
            let (_f,action)=Fixture::new(&raw);
            assert!(with_frozen_request(action, |_| panic!("must not submit")).is_err());
        }
    }
    #[test]
    fn exact_bytes_held_and_single_call_even_on_unknown_result() {
        let bytes = raw();
        let (f, action) = Fixture::new(&bytes);
        let mut calls = 0;
        let error = with_frozen_request(action, |received| {
            calls += 1;
            assert_eq!(received, bytes);
            assert!(std::fs::write(&f.input, b"changed").is_err());
            Err("WAKE_SAME_STATE_RESULT_UNKNOWN_NO_RETRY".into())
        })
        .unwrap_err();
        assert_eq!(calls, 1);
        assert_eq!(error, "WAKE_SAME_STATE_RESULT_UNKNOWN_NO_RETRY");
        std::fs::write(&f.input, b"released").unwrap();
    }

    #[test]
    fn local_selection_verbs_pin_operation_hash_and_request_domain() {
        let mut args = arguments();
        args[3] = "--request-file".into();
        args[5] = "--expected-request-sha256".into();
        assert!(parse(&args).is_err());
        for verb in ["preflight-local-update", "update-local-once"] {
            args[2] = verb.into();
            assert!(matches!(
                crate::operator_facade::parse_operator_action(args.clone()),
                Ok(Some(crate::operator_facade::OperatorAction::WakeBroker(action)))
                    if matches!((verb, &action),
                        ("preflight-local-update",Action::PreflightLocal(_)) |
                        ("update-local-once",Action::UpdateLocalOnce(_)))
            ));
            for (i, value) in [
                (3, "--approval-file"),
                (5, "--expected-approval-sha256"),
                (4, r"\\server\share\request"),
                (4, r"C:\fixed\..\request"),
                (6, "bad"),
            ] {
                let mut wrong = args.clone();
                wrong[i] = value.into();
                assert!(parse(&wrong).is_err());
            }
            let mut extra = args.clone();
            extra.push("--retry".into());
            assert!(parse(&extra).is_err());
        }
        let frame = serde_json::json!({"authorization":"LOCAL_USER_POLICY","payload":{
            "schemaVersion":3,"operation":"SELECT_SAME_STATE_RELEASE",
            "rollbackAuthority":{"mode":"VERIFIED_WORKING_PREVIOUS"}
        }});
        let bytes = serde_json::to_vec(&frame).unwrap();
        let (f, request) = Fixture::new(&bytes);
        assert!(with_frozen_request(request.clone(), |_| panic!("wrong domain")).is_err());
        let mut changed = request.clone();
        changed.expected_sha256 = "0".repeat(64);
        assert!(with_local_selection(changed, |_| panic!("wrong hash")).is_err());
        let mut calls = 0;
        let error = with_local_selection(request.clone(), |received| {
            calls += 1;
            assert_eq!(received, bytes);
            assert!(std::fs::write(&f.input, b"changed").is_err());
            Err("WAKE_SAME_STATE_RESULT_UNKNOWN_NO_RETRY".into())
        })
        .unwrap_err();
        assert_eq!(
            (calls, error.as_str()),
            (1, "WAKE_SAME_STATE_RESULT_UNKNOWN_NO_RETRY")
        );
        // The synthetic frame lacks the native V3 fields. Both public verbs
        // must refuse it in the pure decoder, before opening policy or SCM.
        use catdesk_wake::install_broker_client::{
            inspect_fresh_local_user_update, update_fixed_broker_local_once,
        };
        for action in [
            inspect_fresh_local_user_update,
            update_fixed_broker_local_once,
        ] {
            assert_eq!(
                with_local_selection(request.clone(), action).unwrap_err(),
                "WAKE_SAME_STATE_REQUEST_INVALID"
            );
        }
        for i in 0..4 {
            let mut wrong = frame.clone();
            match i {
                0 => wrong["payload"]["operation"] = "ROLLBACK_SAME_STATE_RELEASE".into(),
                1 => {
                    wrong["payload"]["rollbackAuthority"]["mode"] =
                        "REVIEWED_SOURCE_RECONSTRUCTION".into()
                }
                2 => wrong["signatureHex"] = "0".repeat(128).into(),
                _ => wrong["authorization"] = "other".into(),
            }
            let (_f, action) = Fixture::new(&serde_json::to_vec(&wrong).unwrap());
            assert!(with_local_selection(action, |_| panic!("invalid selection")).is_err());
        }
        let (_f, action) = Fixture::new(&raw());
        assert!(with_local_selection(action, |_| panic!("signed frame")).is_err());
    }

    struct InertActor {
        child: Option<Child>,
        image: PathBuf,
    }
    impl InertActor {
        fn start(root: &std::path::Path, name: &str) -> Self {
            let image = root.join(name);
            // Test-only inert OS fixture, never a proposed renamed installer.
            std::fs::copy(r"C:\Windows\System32\cmd.exe", &image).unwrap();
            let child = Command::new(&image)
                .args(["/d", "/q", "/c", "set /p CATDESK_FIXTURE_WAIT="])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(0x0800_0000)
                .spawn()
                .unwrap();
            Self {
                child: Some(child),
                image,
            }
        }
        fn process(&mut self) -> &mut Child {
            self.child.as_mut().unwrap()
        }
        fn finish(&mut self) -> std::io::Result<()> {
            if let Some(mut child) = self.child.take() {
                // This exact owned set/p fixture exits on its stdin EOF.
                drop(child.stdin.take());
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
                while child.try_wait()?.is_none() && std::time::Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                if child.try_wait()?.is_none() {
                    child.kill()?;
                }
                child.wait()?;
                drop(child); // Close the retained image/process handle first.
            }
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
            loop {
                match std::fs::remove_file(&self.image) {
                    Ok(()) => return Ok(()),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                    Err(e)
                        if matches!(e.raw_os_error(), Some(5 | 32 | 33))
                            && std::time::Instant::now() < deadline =>
                    {
                        std::thread::sleep(std::time::Duration::from_millis(10))
                    }
                    Err(e) => return Err(e),
                }
            }
        }
    }
    impl Drop for InertActor {
        fn drop(&mut self) {
            if let Err(error) = self.finish() {
                eprintln!("owned actor/image retained after cleanup refusal: {error}");
                if !std::thread::panicking() {
                    panic!("owned actor cleanup unproven: {error}");
                }
            }
        }
    }
    #[test]
    fn real_native_inventory_refuses_host_named_client_but_keeps_controller_separate() {
        use catdesk_wake::install_broker_legacy_owner::{
            LegacyOwnerDispositionV1, inspect_legacy_owner_candidates,
        };
        let (fixture, _) = Fixture::new(&raw());
        let mut host = InertActor::start(&fixture.root, "CatDeskWakeHost.exe");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            assert!(
                host.process().try_wait().unwrap().is_none(),
                "inert named actor exited before observation"
            );
            let observed = inspect_legacy_owner_candidates();
            if observed
                .processes
                .iter()
                .any(|p| p.pid == host.process().id())
            {
                assert_ne!(
                    observed.disposition,
                    LegacyOwnerDispositionV1::NoMatchingNamedProcessInSnapshot
                );
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "named fixture not observed by actual native inventory"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        drop(host);
        let mut controller = InertActor::start(&fixture.root, "catdesk.exe");
        assert!(controller.process().try_wait().unwrap().is_none());
        assert!(
            !inspect_legacy_owner_candidates()
                .processes
                .iter()
                .any(|p| p.pid == controller.process().id())
        );
        drop(controller);
    }
    #[test]
    fn busy_fixture_image_is_preserved_until_its_exact_handle_is_released() {
        use std::os::windows::fs::OpenOptionsExt;
        let (fixture, _) = Fixture::new(&raw());
        let image = fixture.root.join("owned-inert-image.exe");
        std::fs::write(&image, b"inert fixture").unwrap();
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&image)
            .unwrap();
        let mut actor = InertActor {
            child: None,
            image: image.clone(),
        };
        assert!(actor.finish().is_err());
        assert!(image.is_file());
        drop(held);
        actor.finish().unwrap();
        assert!(!image.exists());
        drop(actor);
    }
}
