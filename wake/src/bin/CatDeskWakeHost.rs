use catdesk_wake::{
    Result,
    install_authority::{InstallStoreGuard, require_install_mutation_broker},
    runtime,
    store::Store,
};
use std::path::Path;

#[cfg(windows)]
#[derive(Debug, Eq, PartialEq)]
enum InstallBrokerAction {
    Preflight,
    Result {
        generation: u64,
        request_sha256: String,
    },
    StartOnce,
    StartLocalOnce,
    Bootstrap {
        preflight_only: bool,
        approval: std::path::PathBuf,
        approval_sha256: String,
        public_key_sha256: String,
    },
    Submit(std::path::PathBuf),
    SubmitLocal(std::path::PathBuf),
    PreflightSignedSelection(std::path::PathBuf),
    PreflightSigningInput(std::path::PathBuf),
    PreflightLocalIntake(std::path::PathBuf),
    PreflightLocalUpdate(std::path::PathBuf),
    UpdateLocalOnce(std::path::PathBuf),
}

#[cfg(windows)]
fn parse_install_broker_action(args: &[String]) -> Result<Option<InstallBrokerAction>> {
    if args.first().map(String::as_str) != Some("install-broker") {
        return Ok(None);
    }
    match args {
        [_, action] if action == "preflight" => Ok(Some(InstallBrokerAction::Preflight)),
        [_, action, generation, hash]
            if action == "result"
                && generation.bytes().all(|b| b.is_ascii_digit())
                && hash.len() == 64
                && hash
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) =>
        {
            Ok(Some(InstallBrokerAction::Result {
                generation: generation
                    .parse::<u64>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or("WAKE_INSTALL_BROKER_ARGUMENTS_INVALID")?,
                request_sha256: hash.clone(),
            }))
        }
        [_, action] if action == "start-once" => Ok(Some(InstallBrokerAction::StartOnce)),
        [_, action] if action == "start-local-once" => {
            Ok(Some(InstallBrokerAction::StartLocalOnce))
        }
        [
            _,
            action,
            file_flag,
            path,
            hash_flag,
            approval_sha256,
            key_flag,
            public_key_sha256,
        ] if matches!(action.as_str(), "bootstrap" | "bootstrap-preflight")
            && file_flag == "--approval-file"
            && hash_flag == "--expected-approval-sha256"
            && key_flag == "--expected-public-key-sha256"
            && !path.is_empty()
            && !path.chars().any(char::is_control)
            && Path::new(path).is_absolute()
            && [approval_sha256, public_key_sha256].iter().all(|value| {
                value.len() == 64
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            }) =>
        {
            Ok(Some(InstallBrokerAction::Bootstrap {
                preflight_only: action == "bootstrap-preflight",
                approval: path.into(),
                approval_sha256: approval_sha256.clone(),
                public_key_sha256: public_key_sha256.clone(),
            }))
        }
        [_, action, flag, path]
            if ((matches!(action.as_str(), "submit" | "preflight-signed-selection")
                && flag == "--approval-file")
                || (matches!(
                    action.as_str(),
                    "submit-local"
                        | "preflight-local-intake"
                        | "preflight-local-update"
                        | "update-local-once"
                ) && flag == "--request-file")
                || (action == "preflight-signing-input" && flag == "--payload-file"))
                && !path.is_empty()
                && !path.chars().any(char::is_control)
                && Path::new(path).is_absolute() =>
        {
            Ok(Some(match action.as_str() {
                "submit-local" => InstallBrokerAction::SubmitLocal(path.into()),
                "preflight-signing-input" => {
                    InstallBrokerAction::PreflightSigningInput(path.into())
                }
                "preflight-signed-selection" => {
                    InstallBrokerAction::PreflightSignedSelection(path.into())
                }
                "preflight-local-intake" => InstallBrokerAction::PreflightLocalIntake(path.into()),
                "preflight-local-update" => InstallBrokerAction::PreflightLocalUpdate(path.into()),
                "update-local-once" => InstallBrokerAction::UpdateLocalOnce(path.into()),
                _ => InstallBrokerAction::Submit(path.into()),
            }))
        }
        _ => Err("WAKE_INSTALL_BROKER_ARGUMENTS_INVALID".into()),
    }
}

#[cfg(windows)]
fn read_frozen_broker_request(path: &Path) -> Result<Vec<u8>> {
    use std::{
        io::Read,
        os::windows::fs::{MetadataExt, OpenOptionsExt},
    };
    let metadata =
        std::fs::symlink_metadata(path).map_err(|_| "WAKE_INSTALL_APPROVAL_UNAVAILABLE")?;
    if !metadata.is_file()
        || metadata.file_attributes() & 0x400 != 0
        || metadata.len() == 0
        || metadata.len() > 16 * 1024
    {
        return Err("WAKE_INSTALL_APPROVAL_INVALID".into());
    }
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .custom_flags(0x0020_0000)
        .open(path)
        .map_err(|_| "WAKE_INSTALL_APPROVAL_UNAVAILABLE")?;
    let mut bytes = Vec::new();
    (&mut file)
        .take(16 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "WAKE_INSTALL_APPROVAL_UNAVAILABLE")?;
    if bytes.is_empty() || bytes.len() > 16 * 1024 {
        return Err("WAKE_INSTALL_APPROVAL_INVALID".into());
    }
    Ok(bytes)
}

#[cfg(windows)]
fn install_broker_action(args: &[String]) -> Result<Option<serde_json::Value>> {
    use catdesk_wake::{
        install_broker_client::{
            connect_fixed_broker_for_approval, submit_fixed_local_update_on_running_broker,
        },
        install_broker_policy::load_fixed_broker_policy_read_only,
        install_broker_preflight::inspect_fixed_broker_read_only,
    };
    let Some(action) = parse_install_broker_action(args)? else {
        return Ok(None);
    };
    if let InstallBrokerAction::Result {
        generation,
        request_sha256,
    } = &action
    {
        return catdesk_wake::install_broker_ledger::inspect_fixed_same_state_result(
            *generation,
            request_sha256,
        )
        .map(Some);
    }
    // First provisioning cannot require the already-installed broker. Its
    // separate native entry verifies exact frozen enrollment, elevated owner,
    // existing state identity, absent destinations and pinned parent safety.
    if let InstallBrokerAction::Bootstrap {
        preflight_only,
        approval,
        approval_sha256,
        public_key_sha256,
    } = &action
    {
        use catdesk_wake::install_broker_bootstrap::{
            bootstrap_fixed_broker, preflight_fixed_broker,
        };
        return if *preflight_only {
            preflight_fixed_broker(approval, approval_sha256, public_key_sha256)
        } else {
            bootstrap_fixed_broker(approval, approval_sha256, public_key_sha256)
        }
        .map(Some);
    }
    if let InstallBrokerAction::PreflightSigningInput(path) = &action {
        let bytes = read_frozen_broker_request(path)?;
        return catdesk_wake::install_broker_approval::same_state::inspect_unsigned_signing_input_v3(&bytes).map(Some);
    }
    if action == InstallBrokerAction::StartOnce {
        return catdesk_wake::install_broker_lifecycle::start_fixed_broker_once().map(Some);
    }
    if action == InstallBrokerAction::StartLocalOnce {
        return catdesk_wake::install_broker_lifecycle::start_fixed_broker_for_local_update()
            .map(Some);
    }
    if let InstallBrokerAction::PreflightSignedSelection(path) = &action {
        let request = read_frozen_broker_request(path)?;
        return catdesk_wake::install_broker_client::inspect_fresh_signed_selection(&request)
            .map(Some);
    }
    if let InstallBrokerAction::PreflightLocalIntake(path) = &action {
        let request = read_frozen_broker_request(path)?;
        return catdesk_wake::install_broker_client::inspect_local_user_review_intake(&request)
            .map(Some);
    }
    if let InstallBrokerAction::PreflightLocalUpdate(path) = &action {
        let request = read_frozen_broker_request(path)?;
        return catdesk_wake::install_broker_client::inspect_fresh_local_user_update(&request)
            .map(Some);
    }
    if let InstallBrokerAction::UpdateLocalOnce(path) = &action {
        let request = read_frozen_broker_request(path)?;
        return catdesk_wake::install_broker_client::update_fixed_broker_local_once(&request)
            .map(Some);
    }
    let preflight = inspect_fixed_broker_read_only()?;
    let policy = load_fixed_broker_policy_read_only()?;
    let local_update = matches!(action, InstallBrokerAction::SubmitLocal(_));
    match action {
        InstallBrokerAction::Preflight => Ok(Some(
            serde_json::json!({"action":"install_broker_preflight",
            "broker":preflight,"policy":policy.readback()?,"sameState":policy.same_state_configuration_status()?,
            "stateStoreOpened":false,"serviceStarted":false,"installationAttempted":false}),
        )),
        InstallBrokerAction::Submit(path) | InstallBrokerAction::SubmitLocal(path) => {
            let bytes = read_frozen_broker_request(&path)?;
            // Fixed policy/service/pipe attestation precedes the one write.
            // No state-root, service-start, signing or settings argument exists.
            if local_update {
                submit_fixed_local_update_on_running_broker(&policy, &bytes).map(Some)
            } else {
                connect_fixed_broker_for_approval(&policy)?
                    .submit_same_state_approval_v3(&bytes)
                    .map(Some)
            }
        }
        _ => Err("WAKE_INSTALL_BROKER_ARGUMENTS_INVALID".into()),
    }
}

#[cfg(not(windows))]
fn install_broker_action(args: &[String]) -> Result<Option<serde_json::Value>> {
    if args.first().map(String::as_str) == Some("install-broker") {
        Err("WAKE_BROKER_WINDOWS_REQUIRED".into())
    } else {
        Ok(None)
    }
}

fn open_runtime_store(root: &Path) -> Result<Store> {
    #[cfg(feature = "test-support")]
    if let Some(parent) = std::env::var_os("CATDESK_WAKE_TEST_ONLY_ROOT_PARENT") {
        return Store::open_scoped_for_test(root, Path::new(&parent));
    }
    Store::open(root)
}

fn guarded_install_store(
    root: &Path,
    pid: &str,
    fingerprint: &str,
) -> Result<(InstallStoreGuard, Store)> {
    let pid = pid
        .parse()
        .map_err(|_| "WAKE_STORE_AUTHORITY_PROCESS_INVALID")?;
    let guard = InstallStoreGuard::acquire(root, pid, fingerprint)?;
    guard.require_lock_owner_proof()?;
    // A reviewed host is not an authorization decision for the requesting
    // process. Keep every CLI install mutation closed until a protected broker
    // and independent package approval are deployed.
    require_install_mutation_broker(root)?;
    let store = open_runtime_store(root)?;
    guard.recheck_live()?;
    Ok((guard, store))
}

// Stdio::null directs the resident host's own output to NUL, but on Windows
// it does not exclude *other* inheritable handles from CreateProcess. Keep the
// short-lived CLI's redirected pipes usable here without passing them to --host.
#[cfg(windows)]
fn isolate_cli_pipes() -> Result<()> {
    use std::ffi::c_void;
    const STD_INPUT_HANDLE: u32 = -10_i32 as u32;
    const STD_OUTPUT_HANDLE: u32 = -11_i32 as u32;
    const STD_ERROR_HANDLE: u32 = -12_i32 as u32;
    const FILE_TYPE_PIPE: u32 = 3;
    const HANDLE_FLAG_INHERIT: u32 = 1;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(which: u32) -> *mut c_void;
        fn GetFileType(handle: *mut c_void) -> u32;
        fn SetHandleInformation(handle: *mut c_void, mask: u32, flags: u32) -> i32;
    }
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: borrowed process handles, before launching any worker.
        // Change only the inheritance bit. Never close or redirect a stream.
        let handle = unsafe { GetStdHandle(which) };
        if handle.is_null() {
            continue;
        }
        if handle as isize == -1
            || (unsafe { GetFileType(handle) } == FILE_TYPE_PIPE
                && unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) } == 0)
        {
            return Err("HOST_CLI_PIPE_ISOLATION_FAILED".into());
        }
    }
    Ok(())
}

fn main() {
    if let Err(error) = execute() {
        println!("{}", serde_json::json!({"error": error}));
        std::process::exit(1);
    }
}
fn execute() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Broker operations resolve only the fixed protected policy/service. Do
    // this before default_root/Store::open can initialize an unrelated store.
    if let Some(result) = install_broker_action(&args)? {
        println!("{result}");
        return Ok(());
    }
    if let [command, workspace] = args.as_slice()
        && command == "--dev-foreground-host"
    {
        return catdesk_wake::development_runtime::run_foreground_host(Path::new(workspace));
    }
    if let [command, workspace] = args.as_slice()
        && command == "--dev-host"
    {
        return catdesk_wake::development_runtime::run_host(Path::new(workspace));
    }
    let root = runtime::default_root()?;
    #[cfg(feature = "test-support")]
    if args.as_slice() == ["test-owner-proof-host"] {
        use std::io::Write;
        let store = open_runtime_store(&root)?;
        let root_pin = catdesk_wake::install_authority::HostRootPin::acquire(store.root())?;
        let lease = store.host_lock()?;
        let _proof = catdesk_wake::install_authority::HostOwnerProofServer::start(
            store.root(),
            &root_pin,
            &lease,
        )?;
        println!("OWNER_PROOF_READY");
        std::io::stdout()
            .flush()
            .map_err(|_| "OWNER_PROOF_TEST_READY_FAILED")?;
        std::thread::sleep(std::time::Duration::from_secs(60));
        return Ok(());
    }
    if args.as_slice() == ["store-provenance"] {
        println!(
            "{}",
            serde_json::to_string(&runtime::store_provenance(&root)?)
                .map_err(|_| "STATUS_SERIALIZATION_FAILED")?
        );
        return Ok(());
    }
    // The authority guard is acquired before Store::open, which may create
    // missing state subdirectories. Its root and lock handles stay open until
    // the native operation completes, so pathname retargeting cannot turn a
    // successful preflight into a write to a different store.
    match args.as_slice() {
        [command, pid, fingerprint]
            if command == "install-authority-probe" || command == "install-object-probe" =>
        {
            let pid: u32 = pid
                .parse()
                .map_err(|_| "WAKE_STORE_AUTHORITY_PROCESS_INVALID")?;
            let guard = InstallStoreGuard::acquire_for_probe(&root, pid, fingerprint)?;
            guard.recheck_live()?;
            if command == "install-authority-probe" {
                guard.require_lock_owner_proof()?;
            }
            println!(
                "{}",
                serde_json::json!({
                    "objectMatch": true,
                    "lockOwnerProven": command == "install-authority-probe"
                })
            );
            return Ok(());
        }
        [command, pid, fingerprint] if command == "install-init" => {
            let (guard, store) = guarded_install_store(&root, pid, fingerprint)?;
            store.initialize()?;
            guard.recheck_live()?;
            println!("{}", serde_json::json!({"ok":true}));
            return Ok(());
        }
        [command, workspace, pid, fingerprint] if command == "install-set-source" => {
            let (guard, store) = guarded_install_store(&root, pid, fingerprint)?;
            runtime::set_review_source(&store, workspace)?;
            guard.recheck_live()?;
            println!("{}", serde_json::json!({"ok":true}));
            return Ok(());
        }
        [
            command,
            staging,
            expected,
            host_hash,
            gui_hash,
            adapter_hash,
            bridge_hash,
            pid,
            fingerprint,
        ] if command == "publish-reviewed-install" => {
            let expected_hashes = runtime::ReviewedInstallExpectedHashes::new(
                host_hash,
                gui_hash,
                adapter_hash,
                bridge_hash,
            )?;
            let (guard, store) = guarded_install_store(&root, pid, fingerprint)?;
            let publication = runtime::publish_reviewed_install(
                &store,
                &guard,
                staging,
                expected,
                &expected_hashes,
            )?;
            guard.recheck_live()?;
            println!(
                "{}",
                serde_json::to_string(&publication).map_err(|_| "STATUS_SERIALIZATION_FAILED")?
            );
            return Ok(());
        }
        [
            command,
            host_hash,
            gui_hash,
            adapter_hash,
            bridge_hash,
            pid,
            fingerprint,
        ] if command == "activate-reviewed-install" => {
            let expected_hashes = runtime::ReviewedInstallExpectedHashes::new(
                host_hash,
                gui_hash,
                adapter_hash,
                bridge_hash,
            )?;
            let (guard, store) = guarded_install_store(&root, pid, fingerprint)?;
            let handoff = runtime::activate_reviewed_install(&store, &guard, &expected_hashes)?;
            println!(
                "{}",
                serde_json::to_string(&handoff).map_err(|_| "STATUS_SERIALIZATION_FAILED")?
            );
            return Ok(());
        }
        [command, ..]
            if matches!(
                command.as_str(),
                "install-authority-probe"
                    | "install-object-probe"
                    | "install-init"
                    | "install-set-source"
                    | "publish-reviewed-install"
                    | "activate-reviewed-install"
                    | "register-install"
                    | "init"
                    | "set-source"
            ) =>
        {
            return Err("CLI_ARGUMENTS_INVALID".into());
        }
        _ => {}
    }
    let store = open_runtime_store(&root)?;
    match args.as_slice() {
        [command] if command == "reviewed-install-status" => {
            println!(
                "{}",
                serde_json::to_string(&runtime::reviewed_install_status(&store)?)
                    .map_err(|_| "STATUS_SERIALIZATION_FAILED")?
            );
            return Ok(());
        }
        [command, id] if command == "retry-pre-submit" => store.retry_pre_submit(id)?,
        [command, id] if command == "event-status" => {
            println!(
                "{}",
                serde_json::json!({
                    "delivery": store.delivery(id)?,
                    "timer": store.timer(id)?,
                })
            );
            return Ok(());
        }
        [command] if command == "readiness-history" => {
            println!(
                "{}",
                serde_json::to_string(&runtime::readiness_history(&store)?)
                    .map_err(|_| "STATUS_SERIALIZATION_FAILED")?
            );
            return Ok(());
        }
        [command] if command == "queue-health" => {
            println!(
                "{}",
                serde_json::to_string(&runtime::queue_health(&store)?)
                    .map_err(|_| "STATUS_SERIALIZATION_FAILED")?
            );
            return Ok(());
        }
        [command, id, generation, digest] if command == "test-event" => {
            let config = store.config()?;
            let mut expected = config
                .targets
                .get("catdesk")
                .cloned()
                .ok_or("TARGET_NOT_CONFIGURED")?;
            expected.generation = generation
                .parse()
                .map_err(|_| "CONFIG_GENERATION_INVALID")?;
            expected.digest = digest.clone();
            let message = format!(
                "MANUAL WAKE DEBUG — CatDesk diagnostic test-event {} — NOT natural acceptance.",
                id
            );
            #[cfg(windows)]
            isolate_cli_pipes()?;
            let event = store.produce_expected(id, "catdesk", "test", &message, &expected)?;
            runtime::start_installed(&store)?;
            println!(
                "{}",
                serde_json::to_string(&event).map_err(|_| "EVENT_SERIALIZATION_FAILED")?
            );
            return Ok(());
        }
        [command] if command == "--host" => runtime::run_resilient(&store)?,
        // Logon and stack recovery may heal a running owner, but only an
        // explicit start may override an operator stop or pause. Keep the
        // intent read and start under the same native install lease.
        [command] if command == "recover-if-running" => {
            #[cfg(windows)]
            isolate_cli_pipes()?;
            let requested = runtime::start_installed_only_if_desired_running(&store)?;
            println!(
                "{}",
                serde_json::json!({"ok":true,"runningRequested":requested})
            );
            return Ok(());
        }
        [command] if command == "start" => {
            #[cfg(windows)]
            isolate_cli_pipes()?;
            runtime::start_installed(&store)?;
        }
        [command] if command == "pause" => runtime::control(&store, "PAUSED")?,
        [command] if command == "resume" => runtime::control(&store, "RUNNING")?,
        [command] if command == "stop" => runtime::control(&store, "STOPPED")?,
        [command] if command == "status" => {
            println!(
                "{}",
                serde_json::to_string(&runtime::status(&store)?)
                    .map_err(|_| "STATUS_SERIALIZATION_FAILED")?
            );
            return Ok(());
        }
        [command, expected, url] if command == "set-target" => {
            let target = store.set_target(
                "catdesk",
                expected.parse().map_err(|_| "CONFIG_GENERATION_INVALID")?,
                url,
            )?;
            println!(
                "{}",
                serde_json::to_string(&target).map_err(|_| "CONFIG_SERIALIZATION_FAILED")?
            );
            return Ok(());
        }
        [command, url] if command == "validate-target" => {
            catdesk_wake::protocol::validate_target(url)?
        }
        _ => return Err("CLI_ARGUMENTS_INVALID".into()),
    }
    println!("{}", serde_json::json!({"ok": true}));
    Ok(())
}

#[cfg(all(test, windows))]
mod install_broker_cli_tests {
    use super::*;
    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| (*v).into()).collect()
    }
    #[test]
    fn fixed_native_broker_cli_has_no_root_service_or_signing_override() {
        assert_eq!(
            parse_install_broker_action(&args(&["install-broker", "preflight"])).unwrap(),
            Some(InstallBrokerAction::Preflight)
        );
        assert_eq!(
            parse_install_broker_action(&args(&["install-broker", "start-once"])).unwrap(),
            Some(InstallBrokerAction::StartOnce)
        );
        assert_eq!(
            parse_install_broker_action(&args(&["install-broker", "start-local-once"])).unwrap(),
            Some(InstallBrokerAction::StartLocalOnce)
        );
        assert_eq!(
            parse_install_broker_action(&args(&[
                "install-broker",
                "preflight-local-intake",
                "--request-file",
                r"C:\frozen.json"
            ]))
            .unwrap(),
            Some(InstallBrokerAction::PreflightLocalIntake(
                r"C:\frozen.json".into()
            ))
        );
        for values in [
            vec![
                "install-broker",
                "preflight-local-intake",
                "--request-file",
                "relative.json",
            ],
            vec![
                "install-broker",
                "preflight-local-intake",
                "--root",
                r"C:\state",
            ],
            vec![
                "install-broker",
                "preflight-local-intake",
                "--request-file",
                r"C:\frozen.json",
                "--start",
            ],
        ] {
            assert!(parse_install_broker_action(&args(&values)).is_err());
        }
        assert_eq!(
            parse_install_broker_action(&args(&[
                "install-broker",
                "preflight-local-update",
                "--request-file",
                r"C:\frozen.json"
            ]))
            .unwrap(),
            Some(InstallBrokerAction::PreflightLocalUpdate(
                r"C:\frozen.json".into()
            ))
        );
        assert!(
            parse_install_broker_action(&args(&[
                "install-broker",
                "preflight-local-update",
                "--root",
                r"C:\state"
            ]))
            .is_err()
        );
        assert_eq!(
            parse_install_broker_action(&args(&[
                "install-broker",
                "update-local-once",
                "--request-file",
                r"C:\frozen.json"
            ]))
            .unwrap(),
            Some(InstallBrokerAction::UpdateLocalOnce(
                r"C:\frozen.json".into()
            ))
        );
        for (flag, path) in [("--root", r"C:\state"), ("--request-file", "relative.json")] {
            assert!(
                parse_install_broker_action(&args(&[
                    "install-broker",
                    "update-local-once",
                    flag,
                    path
                ]))
                .is_err()
            );
        }
        let unsigned = [
            "install-broker",
            "preflight-signing-input",
            "--payload-file",
            r"C:\unsigned.json",
        ];
        assert_eq!(
            parse_install_broker_action(&args(&unsigned)).unwrap(),
            Some(InstallBrokerAction::PreflightSigningInput(
                r"C:\unsigned.json".into()
            ))
        );
        for (flag, path) in [
            ("--approval-file", r"C:\unsigned.json"),
            ("--payload-file", "relative.json"),
        ] {
            assert!(
                parse_install_broker_action(&args(&[
                    "install-broker",
                    "preflight-signing-input",
                    flag,
                    path
                ]))
                .is_err()
            );
        }
        let preflight = [
            "install-broker",
            "preflight-signed-selection",
            "--approval-file",
            r"C:\frozen.json",
        ];
        assert_eq!(
            parse_install_broker_action(&args(&preflight)).unwrap(),
            Some(InstallBrokerAction::PreflightSignedSelection(
                r"C:\frozen.json".into()
            ))
        );
        for (flag, file) in [
            ("--root", r"C:\state"),
            ("--approval-file", "relative.json"),
        ] {
            assert!(
                parse_install_broker_action(&args(&[
                    "install-broker",
                    "preflight-signed-selection",
                    flag,
                    file
                ]))
                .is_err()
            );
        }
        let digest = "a".repeat(64);
        assert_eq!(
            parse_install_broker_action(&args(&["install-broker", "result", "3", &digest]))
                .unwrap(),
            Some(InstallBrokerAction::Result {
                generation: 3,
                request_sha256: digest.clone(),
            })
        );
        assert!(matches!(
            parse_install_broker_action(&args(&[
                "install-broker",
                "submit-local",
                "--request-file",
                r"C:\frozen.json"
            ]))
            .unwrap(),
            Some(InstallBrokerAction::SubmitLocal(_))
        ));
        assert!(matches!(
            parse_install_broker_action(&args(&[
                "install-broker",
                "submit",
                "--approval-file",
                r"C:\frozen.json"
            ]))
            .unwrap(),
            Some(InstallBrokerAction::Submit(_))
        ));
        for values in [
            vec!["install-broker"],
            vec!["install-broker", "preflight", "--start"],
            vec!["install-broker", "result", "0", &digest],
            vec!["install-broker", "result", "3", "short"],
            vec!["install-broker", "result", "3", &digest, "--start"],
            vec![
                "install-broker",
                "submit",
                "--approval-file",
                "relative.json",
            ],
            vec!["install-broker", "submit", "--root", r"C:\state"],
            vec![
                "install-broker",
                "submit-local",
                "--approval-file",
                r"C:\frozen.json",
            ],
            vec![
                "install-broker",
                "submit",
                "--request-file",
                r"C:\frozen.json",
            ],
            vec![
                "install-broker",
                "submit-local",
                "--request-file",
                "relative.json",
            ],
            vec!["install-broker", "start-local-once", "--root", r"C:\state"],
            vec![
                "install-broker",
                "submit",
                "--approval-file",
                r"C:\frozen.json",
                "--sign",
            ],
        ] {
            assert!(parse_install_broker_action(&args(&values)).is_err());
        }
        assert_eq!(
            parse_install_broker_action(&args(&["status"])).unwrap(),
            None
        );
    }

    #[test]
    fn first_broker_bootstrap_cli_requires_both_frozen_identity_domains() {
        let digest = "a".repeat(64);
        let key = "b".repeat(64);
        let valid = args(&[
            "install-broker",
            "bootstrap-preflight",
            "--approval-file",
            r"C:\frozen.json",
            "--expected-approval-sha256",
            &digest,
            "--expected-public-key-sha256",
            &key,
        ]);
        assert!(matches!(
            parse_install_broker_action(&valid).unwrap(),
            Some(InstallBrokerAction::Bootstrap {
                preflight_only: true,
                ..
            })
        ));
        let mut execute = valid.clone();
        execute[1] = "bootstrap".into();
        assert!(matches!(
            parse_install_broker_action(&execute).unwrap(),
            Some(InstallBrokerAction::Bootstrap {
                preflight_only: false,
                ..
            })
        ));
        for index in [2, 3, 4, 5, 6, 7] {
            let mut bad = valid.clone();
            bad[index] = "invalid".into();
            assert!(parse_install_broker_action(&bad).is_err());
        }
        let mut extra = valid;
        extra.push("--root".into());
        assert!(parse_install_broker_action(&extra).is_err());
    }
}
