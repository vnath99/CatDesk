//! Closed, local-only operator actions that must finish before CatDesk starts
//! its TUI, daemon, or MCP listener.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::command::{self, CommandResult};
use crate::mcp;

#[path = "operator_web_cli.rs"]
mod web;

#[path = "operator_development_backend.rs"]
mod development_backend;

#[path = "operator_installed_backend.rs"]
mod installed_backend;
#[path = "operator_wake_broker.rs"]
mod wake_broker;

pub(crate) fn wake_broker_refusal(error: &str) -> serde_json::Value {
    wake_broker::refusal(error)
}
#[cfg(windows)]
#[path = "operator_review_observation.rs"]
mod review_observation;
pub(crate) use installed_backend::diagnostic_error_code as installed_backend_error_code;

#[cfg(windows)]
pub(crate) use installed_backend::{
    backend_command as promotion_source_command, verify_mcp_at as verify_promotion_source_mcp,
};

pub(crate) use web::WebWorkLease;
#[cfg(all(test, windows))]
pub(crate) use web::native_continuation_fixture;

#[cfg(test)]
pub(crate) fn read_web_status(workspace: &Path) -> Result<serde_json::Value, String> {
    web::read_status(workspace)
}

pub(crate) fn read_web_summary(workspace: &Path) -> Result<serde_json::Value, String> {
    web::read_summary(workspace)
}

pub(crate) fn start_web_auto_scheduler(state: crate::state::SharedState) {
    web::start_auto_scheduler(state);
}

pub(crate) fn start_scoped_web_auto_scheduler(
    state: crate::state::SharedState,
    projects: std::collections::BTreeSet<String>,
) {
    web::start_scoped_auto_scheduler(state, projects);
}

pub(crate) async fn stop_web_auto_scheduler(state: crate::state::SharedState) {
    web::stop_auto_scheduler(state).await;
}

pub(crate) async fn join_web_auto_schedulers(tasks: Vec<tokio::task::JoinHandle<()>>) {
    web::join_auto_schedulers(tasks).await;
}

pub(crate) fn registry_rollover_status(workspace: &Path, project: &str) -> serde_json::Value {
    web::registry_rollover_status(workspace, project)
}

pub(crate) fn capture_web_context_expected_guarded(
    workspace: &Path,
    project: &str,
    expected: (u64, &str),
    keep_running: &dyn Fn() -> Result<(), String>,
) -> Result<serde_json::Value, String> {
    web::capture_context_expected_guarded(workspace, project, expected, keep_running)
}

pub(crate) fn read_web_review_expected_guarded(
    workspace: &Path,
    project: &str,
    event_id: &str,
    expected: (u64, &str),
    keep_running: &dyn Fn() -> Result<(), String>,
) -> Result<serde_json::Value, String> {
    web::read_review_guarded(workspace, project, event_id, Some(expected), keep_running)
}

#[cfg(test)]
pub(crate) fn capture_web_context_with_snapshot<F>(
    workspace: &Path,
    project: &str,
    expected: (u64, &str),
    keep_running: &dyn Fn() -> Result<(), String>,
    snapshot: F,
) -> Result<serde_json::Value, String>
where
    F: FnOnce(
        &catdesk_wake::store::Store,
        &str,
        &catdesk_wake::protocol::Target,
        &dyn Fn() -> Result<(), String>,
    ) -> Result<serde_json::Value, String>,
{
    web::capture_context_with_snapshot(workspace, project, Some(expected), keep_running, snapshot)
}

pub(crate) fn acquire_web_work_lease(
    workspace: &Path,
    project: &str,
) -> Result<web::WebWorkLease, String> {
    web::acquire_web_work_lease(workspace, project)
}

const REPAIR_TIMEOUT_MS: u64 = 10 * 60 * 1000;
const MAX_REPAIR_SCRIPT_BYTES: u64 = 128 * 1024;
const REPAIR_SUCCESS_MARKER: &str = "WAKE_BRIDGE_ENV_REPAIRED";
const MAX_REPAIR_OUTPUT_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OperatorAction {
    WakeBroker(wake_broker::Action),
    Codex(crate::operator_codex_cli::OperatorCodexAction),
    Web(web::WebAction),
    WebDevelopment(WebDevelopmentAction),
    InstalledBackend {
        maximum_seconds: u64,
    },
    InstalledProject(installed_backend::ProjectOptions),
    InstalledCentral(installed_backend::CentralOptions),
    SetWakeTarget {
        conversation_url: String,
        expected_current_target_sha256: Option<String>,
    },
    SetDesignatedChatTarget {
        conversation_url: String,
        expected_current_target_sha256: String,
    },
    ReviewedBuild(ReviewedBuildOperatorAction),
    PromoteReviewedBackend {
        candidate_sha256: String,
    },
    ResolveReviewedBackendPromotion {
        candidate_sha256: String,
    },
    ObserveReviewedBackendPromotion {
        candidate_sha256: String,
    },
    ReleasePair(ReleasePairOperatorAction),
    RepairWakeBridgeEnvironment,
    CoreHostAcceptancePreflight,
    Supervisor(crate::supervisor_lifecycle::SupervisorOperatorActionV1),
    ProjectControl {
        operation: &'static str,
        arguments: serde_json::Value,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WebDevelopmentAction {
    Prepare {
        package: PathBuf,
        python_runtime: PathBuf,
    },
    UpdatePackage {
        package: PathBuf,
    },
    RecoverPackage,
    RecordVerification {
        input_file: PathBuf,
    },
    Enqueue {
        project_id: String,
        event_id: String,
        message_file: PathBuf,
    },
    Retry {
        project_id: String,
        event_id: String,
    },
    Login {
        project_id: String,
        initial_intent_id: Option<String>,
    },
    InspectReadiness {
        project_id: String,
        initial_intent_id: Option<String>,
        frozen_request: Option<(PathBuf, String)>,
    },
    InspectReviewRequest {
        workflow: PathBuf,
        expected_sha256: String,
        turn: usize,
        preflight_only: bool,
    },
    ReconcileLogin {
        project_id: String,
        initial_intent_id: Option<String>,
        marker_sha256: String,
        execute: bool,
    },
    ReconcileRootView {
        authority_sha256: String,
        root_view_sha256: Option<String>,
        execute: bool,
    },
    Status,
    Start,
    Stop,
    Run,
    RunBounded {
        maximum_seconds: u64,
    },
    RunPausedBounded {
        maximum_seconds: u64,
    },
    RunBackend {
        maximum_seconds: u64,
    },
    RunProjectBackend(development_backend::ProjectOptions),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReviewedBuildOperatorAction {
    Prepare { review_record_id: String },
    Confirm { confirmation_token: String },
    Result,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReleasePairOperatorAction {
    Prepare {
        review_record_id: String,
        build_path: PathBuf,
        expected_sha256: String,
    },
    Confirm {
        confirmation_token: String,
    },
    PrepareStopped {
        review_record_id: String,
        build_path: PathBuf,
        expected_sha256: String,
    },
    ConfirmStopped {
        confirmation_token: String,
    },
    ResumeStopped {
        transaction_id: String,
    },
    RollbackStopped {
        transaction_id: String,
    },
    ResultStopped,
    InspectFailedPromotion {
        transaction_id: String,
    },
    InspectCompletedPromotion {
        transaction_id: String,
        receipt_sha256: Option<String>,
    },
    RetireFailedPromotion {
        transaction_id: String,
        evidence_sha256: String,
    },
    RetireCompletedPromotion {
        transaction_id: String,
        evidence_sha256: String,
        receipt_sha256: Option<String>,
    },
    InspectCompletedHandoff {
        transaction_id: String,
        receipt_sha256: String,
    },
    RetireCompletedHandoff {
        transaction_id: String,
        receipt_sha256: String,
        evidence_sha256: String,
    },
    QualifyPromotionSource {
        transaction_id: String,
        evidence_sha256: String,
    },
    Result,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RepairInvocation {
    pub(crate) program: PathBuf,
    pub(crate) args: Vec<String>,
    pub(crate) workspace: PathBuf,
}

pub(crate) fn parse_operator_action(
    args: impl IntoIterator<Item = String>,
) -> Result<Option<OperatorAction>, String> {
    let args = args.into_iter().collect::<Vec<_>>();
    if args.first().map(String::as_str) == Some("codex") {
        let mut canonical = vec!["operator".to_string()];
        canonical.extend(args);
        return crate::operator_codex_cli::parse_action(&canonical)
            .map(OperatorAction::Codex)
            .map(Some);
    }
    if args.first().map(String::as_str) != Some("operator") {
        return Ok(None);
    }
    match args.get(1).map(String::as_str) {
        Some("wake-broker") => wake_broker::parse(&args).map(OperatorAction::WakeBroker).map(Some),
        Some("installed-backend") => {
            if args.get(2).map(String::as_str) == Some("run-central") {
                return installed_backend::parse_central_options(&args)
                    .map(OperatorAction::InstalledCentral)
                    .map(Some);
            }
            if args.get(2).map(String::as_str) == Some("run-project") {
                return installed_backend::parse_project_options(&args)
                    .map(OperatorAction::InstalledProject)
                    .map(Some);
            }
            if args.len() != 5 || args[2] != "run" || args[3] != "--max-runtime-seconds" {
                return Err("installed-backend requires run --max-runtime-seconds <1..180>".into());
            }
            let maximum_seconds = args[4]
                .parse::<u64>()
                .ok()
                .filter(|value| (1..=180).contains(value))
                .ok_or("installed-backend requires run --max-runtime-seconds <1..180>")?;
            Ok(Some(OperatorAction::InstalledBackend { maximum_seconds }))
        }
        Some("web-dev-runtime") => parse_web_development_action(&args)
            .map(OperatorAction::WebDevelopment)
            .map(Some),
        Some("web") => web::parse(&args).map(OperatorAction::Web).map(Some),
        Some("codex") => crate::operator_codex_cli::parse_action(&args)
            .map(OperatorAction::Codex)
            .map(Some),
        Some("supervisor") => crate::supervisor_lifecycle::parse_supervisor_operator_action(&args)
            .map(OperatorAction::Supervisor)
            .map(Some),
        Some("core-acceptance") => parse_core_host_acceptance_action(&args),
        Some("wake-target") => parse_wake_target_action(&args),
        Some("designated-chat-target") => parse_designated_chat_target_action(&args),
        Some("reviewed-build") => parse_reviewed_build_action(&args),
        Some(action @ ("promote" | "promote-resolve" | "promote-result"))
            if args.len() == 3
                && args[2].len() == 64
                && args[2].bytes().all(|byte| byte.is_ascii_hexdigit()) =>
        {
            let candidate_sha256 = args[2].to_ascii_lowercase();
            Ok(Some(match action {
                "promote-resolve" => {
                    OperatorAction::ResolveReviewedBackendPromotion { candidate_sha256 }
                }
                "promote-result" => {
                    OperatorAction::ObserveReviewedBackendPromotion { candidate_sha256 }
                }
                _ => OperatorAction::PromoteReviewedBackend { candidate_sha256 },
            }))
        }
        Some("promote" | "promote-resolve" | "promote-result") => {
            Err("operator promote requires one full artifact SHA-256".into())
        }
        Some("release-pair") => parse_release_pair_action(&args),
        Some("repair-wake-bridge-environment") if args.len() == 2 => {
            Ok(Some(OperatorAction::RepairWakeBridgeEnvironment))
        }
        Some("repair-wake-bridge-environment") => {
            Err("operator repair wake bridge environment accepts no arguments".into())
        }
        Some("project") => parse_project_control_action(&args),
        _ => Err("unknown operator action".into()),
    }
}

fn parse_web_development_action(args: &[String]) -> Result<WebDevelopmentAction, String> {
    let initial_intent = |args: &[String]| -> Result<Option<String>, String> {
        match args {
            [] => Ok(None),
            [flag, id] if flag == "--initial-intent-id" && catdesk_wake::protocol::valid_id(id) => {
                Ok(Some(id.clone()))
            }
            _ => Err("DEV_LOGIN_INITIAL_INTENT_ARGUMENTS_INVALID".into()),
        }
    };
    match args.get(2).map(String::as_str) {
        Some("reconcile-root-view") => {
            let hash = |v: &str| v.len() == 64
                && v.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
            match &args[3..] {
                [authority_flag, authority] if authority_flag == "--expected-authority-sha256"
                    && hash(authority) => Ok(WebDevelopmentAction::ReconcileRootView {
                        authority_sha256: authority.clone(), root_view_sha256: None, execute: false,
                    }),
                [authority_flag, authority, view_flag, view, execute]
                    if authority_flag == "--expected-authority-sha256" && hash(authority)
                    && view_flag == "--expected-root-view-sha256" && hash(view)
                    && execute == "--execute" => Ok(WebDevelopmentAction::ReconcileRootView {
                        authority_sha256: authority.clone(), root_view_sha256: Some(view.clone()), execute: true,
                    }),
                _ => Err("reconcile-root-view requires --expected-authority-sha256 <sha256>; execution additionally requires --expected-root-view-sha256 <sha256> --execute".into()),
            }
        }
        Some("reconcile-login") if (7..=10).contains(&args.len())
            && args[3] == "--project-id" && args[5] == "--expected-marker-sha256"
            && catdesk_wake::protocol::valid_id(&args[4])
            && args[6].len() == 64
            && args[6].bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            => {
                let execute = args.last().is_some_and(|last| last == "--execute");
                Ok(WebDevelopmentAction::ReconcileLogin {
                    project_id: args[4].clone(), marker_sha256: args[6].clone(), execute,
                    initial_intent_id: initial_intent(&args[7..args.len()-usize::from(execute)])?,
                })
            }
        Some("inspect-readiness") if args.len() == 7 && args[3] == "--project-id"
            && catdesk_wake::protocol::valid_id(&args[4]) =>
            Ok(WebDevelopmentAction::InspectReadiness { project_id: args[4].clone(),
                initial_intent_id: initial_intent(&args[5..])?, frozen_request: None }),
        Some("inspect-readiness") if matches!(args.len(),5|9) && args[3]=="--project-id"
            && catdesk_wake::protocol::valid_id(&args[4])
            && (args.len()==5 || (args[5]=="--frozen-observation-file" && args[7]=="--expected-request-sha256"
                && !args[6].is_empty() && args[6].len()<=4096 && !args[6].chars().any(char::is_control)
                && args[8].len()==64
                && args[8].bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b)))) =>
            Ok(WebDevelopmentAction::InspectReadiness {project_id:args[4].clone(), initial_intent_id:None,
                frozen_request:if args.len()==9 {Some((PathBuf::from(&args[6]),args[8].clone()))}else{None}}),
        Some("inspect-review-request") if matches!(args.len(),9|10) && args[3]=="--workflow-intent"
            && args[5]=="--expected-workflow-sha256" && args[7]=="--turn"
            && !args[4].is_empty() && args[4].len()<=4096 && !args[4].chars().any(char::is_control)
            && args[6].len()==64 && args[6].bytes().all(|b| b.is_ascii_digit()||(b'a'..=b'f').contains(&b))
            && args[8].parse::<usize>().is_ok_and(|n|(1..=8).contains(&n))
            && (args.len()==9 || args[9]=="--preflight") =>
            Ok(WebDevelopmentAction::InspectReviewRequest {workflow:PathBuf::from(&args[4]),
                expected_sha256:args[6].clone(),turn:args[8].parse().map_err(|_|"review turn required")?,
                preflight_only:args.len()==10}),
        Some("login") if matches!(args.len(), 5 | 7)
            && args[3] == "--project-id"
            && catdesk_wake::protocol::valid_id(&args[4]) => Ok(WebDevelopmentAction::Login {
                project_id: args[4].clone(), initial_intent_id: initial_intent(&args[5..])?,
            }),
        Some("retry") if args.len() == 7
            && args[3] == "--project-id" && args[5] == "--event-id"
            && catdesk_wake::protocol::valid_id(&args[4])
            && catdesk_wake::protocol::valid_id(&args[6])
            && args[6].starts_with("dev-") => Ok(WebDevelopmentAction::Retry {
                project_id: args[4].clone(), event_id: args[6].clone(),
            }),
        Some("enqueue") if args.len() == 9
            && args[3] == "--project-id" && args[5] == "--event-id" && args[7] == "--message-file"
            && catdesk_wake::protocol::valid_id(&args[4])
            && catdesk_wake::protocol::valid_id(&args[6])
            && args[6].starts_with("dev-")
            && !args[8].is_empty() && args[8].len() <= 4096
            && !args[8].chars().any(char::is_control) => Ok(WebDevelopmentAction::Enqueue {
                project_id: args[4].clone(), event_id: args[6].clone(), message_file: PathBuf::from(&args[8]),
            }),
        Some("prepare")
            if args.len() == 7
                && args[3] == "--package"
                && args[5] == "--python-runtime"
                && [&args[4], &args[6]].iter().all(|value| {
                    !value.is_empty() && value.len() <= 4096
                        && !value.chars().any(char::is_control)
                }) => Ok(WebDevelopmentAction::Prepare {
                    package: PathBuf::from(&args[4]),
                    python_runtime: PathBuf::from(&args[6]),
                }),
        Some("update-package") if args.len() == 5
            && args[3] == "--package"
            && !args[4].is_empty() && args[4].len() <= 4096
            && !args[4].chars().any(char::is_control) => Ok(WebDevelopmentAction::UpdatePackage {
                package: PathBuf::from(&args[4]),
            }),
        Some("status") if args.len() == 3 => Ok(WebDevelopmentAction::Status),
        Some("recover-package") if args.len() == 3 => Ok(WebDevelopmentAction::RecoverPackage),
        Some("record-verification") if args.len() == 5
            && args[3] == "--input-file"
            && !args[4].is_empty() && args[4].len() <= 4096
            && !args[4].chars().any(char::is_control) => Ok(WebDevelopmentAction::RecordVerification {
                input_file: PathBuf::from(&args[4]),
            }),
        Some("start") if args.len() == 3 => Ok(WebDevelopmentAction::Start),
        Some("stop") if args.len() == 3 => Ok(WebDevelopmentAction::Stop),
        Some("run") if args.len() == 3 => Ok(WebDevelopmentAction::Run),
        Some("run-backend") if args.len() == 3 => Ok(WebDevelopmentAction::RunBackend { maximum_seconds: 180 }),
        Some("run-project-backend") => development_backend::parse_project_options(args)
            .map(WebDevelopmentAction::RunProjectBackend),
        Some("run-backend") if args.len() == 5 && args[3] == "--max-runtime-seconds" => {
            let maximum_seconds = args[4].parse::<u64>().ok()
                .filter(|seconds| (1..=900).contains(seconds))
                .ok_or("DEV_BACKEND_BUDGET_INVALID")?;
            Ok(WebDevelopmentAction::RunBackend { maximum_seconds })
        }
        Some("run") if args.len() == 5 && args[3] == "--max-runtime-seconds" => {
            let maximum_seconds = args[4].parse::<u64>().ok()
                .filter(|seconds| (1..=900).contains(seconds))
                .ok_or("WEB_DEVELOPMENT_FOREGROUND_BUDGET_INVALID")?;
            Ok(WebDevelopmentAction::RunBounded { maximum_seconds })
        }
        Some("run-paused") if args.len() == 5 && args[3] == "--max-runtime-seconds" => {
            let maximum_seconds = args[4].parse::<u64>().ok()
                .filter(|seconds| (1..=180).contains(seconds))
                .ok_or("WEB_DEVELOPMENT_PAUSED_BUDGET_INVALID")?;
            Ok(WebDevelopmentAction::RunPausedBounded { maximum_seconds })
        }
        _ => Err("WEB_DEVELOPMENT_ARGUMENTS_INVALID: use prepare --package <directory> --python-runtime <directory>, update-package --package <directory>, recover-package, record-verification --input-file <file>, login --project-id <id> [--initial-intent-id <id>], enqueue --project-id <id> --event-id <id> --message-file <file>, retry --project-id <id> --event-id dev-<id>, status, start, stop, run, run-paused --max-runtime-seconds <1..180>, or run-backend [--max-runtime-seconds <1..900>]".into()),
    }
}

fn login_web_development(
    workspace: &Path,
    project_id: &str,
    initial_intent: Option<&str>,
) -> Result<serde_json::Value, String> {
    let workspace = workspace
        .canonicalize()
        .map_err(|_| "DEV_WORKSPACE_UNAVAILABLE")?;
    let root = catdesk_wake::development_runtime::root_for_workspace(&workspace)?
        .ok_or("DEV_RUNTIME_NOT_PREPARED")?;
    if let Some(intent) = initial_intent {
        #[cfg(not(windows))]
        {
            let _ = intent;
            return Err("DEV_RUNTIME_PLATFORM_UNSUPPORTED".into());
        }
        #[cfg(windows)]
        {
            let (proof, check) = web::prepared_login(&workspace, project_id, intent)?;
            return catdesk_wake::development_runtime::login_initial(&workspace, &proof, check);
        }
    }
    let target = mcp::operator_read_project_web_target(&workspace, project_id)
        .map_err(|_| "DEV_RUNTIME_PAIRED_TARGET_REQUIRED")?
        .ok_or("DEV_RUNTIME_PAIRED_TARGET_REQUIRED")?;
    catdesk_wake::development_runtime::validate_selected_target_isolation(
        &workspace,
        &root,
        &target.url,
    )?;
    catdesk_wake::development_runtime::login(&workspace, &target.url)
}

fn inspect_web_development_readiness(
    workspace: &Path,
    project_id: &str,
    frozen_request: Option<(&Path, &str)>,
    initial_intent: Option<&str>,
) -> Result<serde_json::Value, String> {
    let workspace = workspace
        .canonicalize()
        .map_err(|_| "DEV_WORKSPACE_UNAVAILABLE")?;
    let root = catdesk_wake::development_runtime::root_for_workspace(&workspace)?
        .ok_or("DEV_RUNTIME_NOT_PREPARED")?;
    if let Some(intent) = initial_intent {
        if frozen_request.is_some() {
            return Err("DEV_INITIAL_READINESS_ARGUMENTS_INVALID".into());
        }
        #[cfg(windows)]
        {
            let (proof, check) = web::prepared_login(&workspace, project_id, intent)?;
            let mut result = catdesk_wake::development_runtime::inspect_initial_readiness(
                &workspace, &proof, check,
            )?;
            result["projectId"] = json!(project_id);
            result["intentId"] = json!(intent);
            return Ok(result);
        }
        #[cfg(not(windows))]
        {
            let _ = intent;
            return Err("DEV_RUNTIME_PLATFORM_UNSUPPORTED".into());
        }
    }
    let lease = acquire_web_work_lease(&workspace, project_id)?;
    let target = mcp::operator_read_project_web_target(&workspace, project_id)
        .map_err(|_| "DEV_RUNTIME_PAIRED_TARGET_REQUIRED")?
        .ok_or("DEV_RUNTIME_PAIRED_TARGET_REQUIRED")?;
    let expected = catdesk_wake::protocol::Target::new(target.generation, target.url.clone())?;
    if expected.digest != target.sha256 {
        return Err("DEV_READINESS_TARGET_CHANGED".into());
    }
    lease.check_target(&expected)?;
    catdesk_wake::development_runtime::validate_selected_target_isolation(
        &workspace,
        &root,
        &target.url,
    )?;
    let mut result = catdesk_wake::development_runtime::inspect_readiness_with_frozen_request(
        &workspace,
        &target.url,
        frozen_request,
    )?;
    lease.check_target(&expected)?;
    let after = mcp::operator_read_project_web_target(&workspace, project_id)
        .map_err(|_| "DEV_READINESS_TARGET_CHANGED")?
        .ok_or("DEV_READINESS_TARGET_CHANGED")?;
    if after.generation != target.generation
        || after.url != target.url
        || after.sha256 != target.sha256
    {
        return Err("DEV_READINESS_TARGET_CHANGED".into());
    }
    result["projectId"] = json!(project_id);
    result["targetGeneration"] = json!(target.generation);
    result["targetDigest"] = json!(target.sha256);
    Ok(result)
}

fn reconcile_web_development_login(
    workspace: &Path,
    project: &str,
    marker_sha256: &str,
    execute: bool,
    initial_intent: Option<&str>,
) -> Result<serde_json::Value, String> {
    if let Some(intent) = initial_intent {
        #[cfg(not(windows))]
        {
            let _ = intent;
            return Err("DEV_RUNTIME_PLATFORM_UNSUPPORTED".into());
        }
        #[cfg(windows)]
        {
            let (proof, check) = web::prepared_login(workspace, project, intent)?;
            return catdesk_wake::development_runtime::reconcile_initial_login(
                workspace,
                marker_sha256,
                execute,
                &proof,
                check,
            );
        }
    }
    let mut result = catdesk_wake::development_runtime::reconcile_login(
        workspace,
        marker_sha256,
        execute,
        |store| {
            let target = mcp::operator_read_login_recovery_target(workspace, project, store)
                .map_err(|error| match error {
                    mcp::DesignatedChatTargetErrorV1::ProtectedStateMismatch => {
                        "DEV_LOGIN_RECOVERY_TARGET_PAIR_MISMATCH"
                    }
                    _ => "DEV_LOGIN_RECOVERY_TARGET_UNAVAILABLE",
                })?
                .ok_or("DEV_LOGIN_RECOVERY_PROJECT_TARGET_REQUIRED")?;
            catdesk_wake::protocol::Target::new(target.generation, target.url)
        },
    )?;
    result["projectId"] = json!(project);
    Ok(result)
}

/// Explicit controlled work for live development tests. It uses the same
/// paired target and durable queue as normal delivery, but never manufactures
/// a natural review record or a delivery receipt.
fn enqueue_web_development(
    workspace: &Path,
    project: &str,
    event: &str,
    message_file: &Path,
) -> Result<serde_json::Value, String> {
    let workspace = workspace
        .canonicalize()
        .map_err(|_| "DEV_WORKSPACE_UNAVAILABLE")?;
    let root = catdesk_wake::development_runtime::root_for_workspace(&workspace)?
        .ok_or("DEV_RUNTIME_NOT_PREPARED")?;
    let target = mcp::operator_read_project_web_target(&workspace, project)
        .map_err(|_| "DEV_RUNTIME_PAIRED_TARGET_REQUIRED")?
        .ok_or("DEV_RUNTIME_PAIRED_TARGET_REQUIRED")?;
    catdesk_wake::development_runtime::validate_selected_target_isolation(
        &workspace,
        &root,
        &target.url,
    )?;
    let input = if message_file.is_absolute() {
        message_file.to_path_buf()
    } else {
        workspace.join(message_file)
    };
    let metadata = fs::symlink_metadata(&input).map_err(|_| "DEV_MESSAGE_UNAVAILABLE")?;
    if !metadata.is_file() || path_is_reparse_or_symlink(&metadata) || metadata.len() > 32 * 1024 {
        return Err("DEV_MESSAGE_INVALID".into());
    }
    let input = input
        .canonicalize()
        .map_err(|_| "DEV_MESSAGE_UNAVAILABLE")?;
    if !input.starts_with(&workspace) {
        return Err("DEV_MESSAGE_OUTSIDE_WORKSPACE".into());
    }
    if input.starts_with(workspace.join(".catdesk")) || input.starts_with(workspace.join(".git")) {
        return Err("DEV_MESSAGE_PRIVATE_STATE_REFUSED".into());
    }
    let mut bytes = Vec::new();
    fs::File::open(&input)
        .map_err(|_| "DEV_MESSAGE_UNAVAILABLE")?
        .take(32 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "DEV_MESSAGE_UNAVAILABLE")?;
    if bytes.is_empty() || bytes.len() > 32 * 1024 {
        return Err("DEV_MESSAGE_INVALID".into());
    }
    let body = String::from_utf8(bytes).map_err(|_| "DEV_MESSAGE_INVALID")?;
    let body = body.split_whitespace().collect::<Vec<_>>().join(" ");
    if body.is_empty() {
        return Err("DEV_MESSAGE_INVALID".into());
    }
    let message = format!(
        "DEVELOPMENT CONTROLLED WORK — project {project} — event {event}. {body} This is an isolated development event, not evidence of installed release or natural review acceptance."
    );
    if message.len() > 2048 {
        return Err("DEV_MESSAGE_TOO_LONG".into());
    }
    let store = catdesk_wake::store::Store::open(&root)?;
    let expected = catdesk_wake::protocol::Target::new(target.generation, target.url)?;
    catdesk_wake::development_runtime::validate_selected_target_isolation(
        &workspace,
        store.root(),
        &expected.url,
    )?;
    let produced = store.produce_expected(event, project, "test", &message, &expected)?;
    Ok(
        json!({"mode":"DEVELOPMENT_UNPROTECTED","status":"QUEUED","eventId":produced.event_id,
        "projectId":project,"targetGeneration":expected.generation,"targetDigest":expected.digest,
        "deliveryProved":false,"naturalReviewProved":false}),
    )
}

fn retry_pre_submit_checked(
    store: &catdesk_wake::store::Store,
    project: &str,
    event: &str,
    expected: &catdesk_wake::protocol::Target,
) -> Result<(), String> {
    use catdesk_wake::store::Phase;
    if !catdesk_wake::protocol::valid_id(project)
        || !catdesk_wake::protocol::valid_id(event)
        || !event.starts_with("dev-")
    {
        return Err("DEV_RETRY_EVENT_INVALID".into());
    }
    if store.config()?.targets.get(project) != Some(expected) {
        return Err("DEV_RETRY_TARGET_MISMATCH".into());
    }
    let delivery = store.delivery(event)?.ok_or("DEV_RETRY_DELIVERY_MISSING")?;
    if delivery.event.event_id != event || delivery.event.project_id != project {
        return Err("DEV_RETRY_EVENT_PROJECT_MISMATCH".into());
    }
    let prefix = format!("DEVELOPMENT CONTROLLED WORK — project {project} — event {event}. ");
    if delivery.event.event_type != "test" || !delivery.event.message.starts_with(&prefix) {
        return Err("DEV_RETRY_NOT_CONTROLLED_EVENT".into());
    }
    if delivery.target != *expected || delivery.event.target_generation != expected.generation {
        return Err("DEV_RETRY_TARGET_MISMATCH".into());
    }
    if delivery.phase != Phase::Attention || delivery.receipt.is_some() {
        return Err("SUBMISSION_RETRY_REFUSED".into());
    }
    if !store
        .events()?
        .iter()
        .any(|queued| queued == &delivery.event)
    {
        return Err("DEV_RETRY_QUEUE_EVENT_MISSING".into());
    }
    // Wake repeats the phase, receipt and exact current-target checks under
    // its transaction lock. No event is cloned, retargeted or resubmitted here.
    store.retry_pre_submit(event)
}

fn retry_web_development(
    workspace: &Path,
    project: &str,
    event: &str,
) -> Result<serde_json::Value, String> {
    let workspace = workspace
        .canonicalize()
        .map_err(|_| "DEV_WORKSPACE_UNAVAILABLE")?;
    let root = catdesk_wake::development_runtime::root_for_workspace(&workspace)?
        .ok_or("DEV_RUNTIME_NOT_PREPARED")?;
    let target = mcp::operator_read_project_web_target(&workspace, project)
        .map_err(|_| "DEV_RUNTIME_PAIRED_TARGET_REQUIRED")?
        .ok_or("DEV_RUNTIME_PAIRED_TARGET_REQUIRED")?;
    catdesk_wake::development_runtime::validate_selected_target_isolation(
        &workspace,
        &root,
        &target.url,
    )?;
    let store = catdesk_wake::store::Store::open(&root)?;
    let expected = catdesk_wake::protocol::Target::new(target.generation, target.url)?;
    if expected.digest != target.sha256 {
        return Err("DEV_RETRY_TARGET_MISMATCH".into());
    }
    catdesk_wake::development_runtime::validate_selected_target_isolation(
        &workspace,
        store.root(),
        &expected.url,
    )?;
    retry_pre_submit_checked(&store, project, event, &expected)?;
    Ok(
        json!({"mode":"DEVELOPMENT_UNPROTECTED","status":"RETRY_COMMITTED",
        "projectId":project,"eventId":event,"targetGeneration":expected.generation,
        "targetDigest":expected.digest,"deliveryProved":false}),
    )
}

fn parse_release_pair_action(args: &[String]) -> Result<Option<OperatorAction>, String> {
    let action = match args.get(2).map(String::as_str) {
        Some("prepare" | "prepare-stopped")
            if args.len() == 9
                && args[3] == "--review-record-id"
                && args[5] == "--build-path"
                && args[7] == "--expected-sha256"
                && valid_reviewed_build_operator_value(&args[4])
                && args[6].len() <= 4096
                && args[8].len() == 64
                && args[8].bytes().all(|byte| byte.is_ascii_hexdigit()) =>
        {
            let fields = (
                args[4].clone(),
                PathBuf::from(&args[6]),
                args[8].to_ascii_lowercase(),
            );
            if args[2] == "prepare-stopped" {
                ReleasePairOperatorAction::PrepareStopped {
                    review_record_id: fields.0,
                    build_path: fields.1,
                    expected_sha256: fields.2,
                }
            } else {
                ReleasePairOperatorAction::Prepare {
                    review_record_id: args[4].clone(),
                    build_path: PathBuf::from(&args[6]),
                    expected_sha256: args[8].to_ascii_lowercase(),
                }
            }
        }
        Some("confirm")
            if args.len() == 5
                && args[3] == "--confirmation-token"
                && valid_reviewed_build_operator_value(&args[4]) =>
        {
            ReleasePairOperatorAction::Confirm {
                confirmation_token: args[4].clone(),
            }
        }
        Some("result") if args.len() == 3 => ReleasePairOperatorAction::Result,
        Some("confirm-stopped")
            if args.len() == 5
                && args[3] == "--confirmation-token"
                && valid_reviewed_build_operator_value(&args[4]) =>
        {
            ReleasePairOperatorAction::ConfirmStopped {
                confirmation_token: args[4].clone(),
            }
        }
        Some("resume-stopped")
            if args.len() == 5
                && args[3] == "--transaction-id"
                && args[4].len() == 32
                && args[4].bytes().all(|b| b.is_ascii_hexdigit()) =>
        {
            ReleasePairOperatorAction::ResumeStopped {
                transaction_id: args[4].clone(),
            }
        }
        Some("rollback-stopped")
            if args.len() == 5
                && args[3] == "--transaction-id"
                && args[4].len() == 32
                && args[4].bytes().all(|b| b.is_ascii_hexdigit()) =>
        {
            ReleasePairOperatorAction::RollbackStopped {
                transaction_id: args[4].clone(),
            }
        }
        Some("result-stopped") if args.len() == 3 => ReleasePairOperatorAction::ResultStopped,
        Some(command @ ("inspect-completed-handoff" | "retire-completed-handoff"))
            if args.len()
                == (if command == "inspect-completed-handoff" {
                    7
                } else {
                    9
                })
                && args[3] == "--transaction-id"
                && args[5] == "--expected-receipt-sha256"
                && args[4].len() == 32
                && args[4]
                    .bytes()
                    .all(|v| v.is_ascii_hexdigit() && !v.is_ascii_uppercase())
                && args[6].len() == 64
                && args[6]
                    .bytes()
                    .all(|v| v.is_ascii_hexdigit() && !v.is_ascii_uppercase())
                && (command == "inspect-completed-handoff"
                    || (args[7] == "--expected-evidence-sha256"
                        && args[8].len() == 64
                        && args[8]
                            .bytes()
                            .all(|v| v.is_ascii_hexdigit() && !v.is_ascii_uppercase()))) =>
        {
            if command == "inspect-completed-handoff" {
                ReleasePairOperatorAction::InspectCompletedHandoff {
                    transaction_id: args[4].clone(),
                    receipt_sha256: args[6].clone(),
                }
            } else {
                ReleasePairOperatorAction::RetireCompletedHandoff {
                    transaction_id: args[4].clone(),
                    receipt_sha256: args[6].clone(),
                    evidence_sha256: args[8].clone(),
                }
            }
        }
        Some(command @ ("inspect-failed-promotion" | "inspect-completed-promotion"))
            if (args.len() == 5
                || (command == "inspect-completed-promotion"
                    && args.len() == 7
                    && args[5] == "--expected-receipt-sha256"
                    && args[6].len() == 64
                    && args[6]
                        .bytes()
                        .all(|v| v.is_ascii_hexdigit() && !v.is_ascii_uppercase())))
                && args[3] == "--transaction-id"
                && args[4].len() == 32
                && args[4]
                    .bytes()
                    .all(|v| v.is_ascii_hexdigit() && !v.is_ascii_uppercase()) =>
        {
            if command == "inspect-completed-promotion" {
                ReleasePairOperatorAction::InspectCompletedPromotion {
                    transaction_id: args[4].clone(),
                    receipt_sha256: args.get(6).cloned(),
                }
            } else {
                ReleasePairOperatorAction::InspectFailedPromotion {
                    transaction_id: args[4].clone(),
                }
            }
        }
        Some(
            command @ ("retire-failed-promotion"
            | "retire-completed-promotion"
            | "qualify-promotion-source"),
        ) if (args.len() == 7
            || (command == "retire-completed-promotion"
                && args.len() == 9
                && args[7] == "--expected-receipt-sha256"
                && args[8].len() == 64
                && args[8]
                    .bytes()
                    .all(|v| v.is_ascii_hexdigit() && !v.is_ascii_uppercase())))
            && args[3] == "--transaction-id"
            && args[5] == "--expected-evidence-sha256"
            && args[4].len() == 32
            && args[4]
                .bytes()
                .all(|v| v.is_ascii_hexdigit() && !v.is_ascii_uppercase())
            && args[6].len() == 64
            && args[6]
                .bytes()
                .all(|v| v.is_ascii_hexdigit() && !v.is_ascii_uppercase()) =>
        {
            if command == "qualify-promotion-source" {
                ReleasePairOperatorAction::QualifyPromotionSource {
                    transaction_id: args[4].clone(),
                    evidence_sha256: args[6].clone(),
                }
            } else if command == "retire-completed-promotion" {
                ReleasePairOperatorAction::RetireCompletedPromotion {
                    transaction_id: args[4].clone(),
                    evidence_sha256: args[6].clone(),
                    receipt_sha256: args.get(8).cloned(),
                }
            } else {
                ReleasePairOperatorAction::RetireFailedPromotion {
                    transaction_id: args[4].clone(),
                    evidence_sha256: args[6].clone(),
                }
            }
        }
        _ => return Err("operator release-pair accepts only fixed actions".into()),
    };
    Ok(Some(OperatorAction::ReleasePair(action)))
}

fn parse_reviewed_build_action(args: &[String]) -> Result<Option<OperatorAction>, String> {
    let action = args
        .get(2)
        .map(String::as_str)
        .ok_or_else(|| "operator reviewed build requires a fixed action".to_string())?;
    let parsed = match action {
        "prepare" => ReviewedBuildOperatorAction::Prepare {
            review_record_id: parse_reviewed_build_single_value(args, "--review-record-id")?,
        },
        "confirm" => ReviewedBuildOperatorAction::Confirm {
            confirmation_token: parse_reviewed_build_single_value(args, "--confirmation-token")?,
        },
        "result" if args.len() == 3 => ReviewedBuildOperatorAction::Result,
        "result" => return Err("operator reviewed build result accepts no arguments".into()),
        _ => return Err("operator reviewed build accepts only fixed actions".into()),
    };
    Ok(Some(OperatorAction::ReviewedBuild(parsed)))
}

fn parse_reviewed_build_single_value(
    args: &[String],
    expected_flag: &str,
) -> Result<String, String> {
    let value = (args.len() == 5 && args.get(3).map(String::as_str) == Some(expected_flag))
        .then(|| args[4].clone())
        .filter(|value| valid_reviewed_build_operator_value(value))
        .ok_or_else(|| "operator reviewed build arguments are invalid".to_string())?;
    Ok(value)
}

fn valid_reviewed_build_operator_value(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn reviewed_build_request(action: &ReviewedBuildOperatorAction) -> serde_json::Value {
    match action {
        ReviewedBuildOperatorAction::Prepare { review_record_id } => {
            json!({"action":"PREFLIGHT","recordId":review_record_id})
        }
        ReviewedBuildOperatorAction::Confirm { confirmation_token } => {
            json!({"action":"CONFIRM","confirmationToken":confirmation_token})
        }
        ReviewedBuildOperatorAction::Result => json!({"action":"RESULT"}),
    }
}

/// The core acceptance reader has no options.  In particular it cannot be
/// turned into a browser, target, supervisor, or host-lifecycle operation by
/// caller-supplied text.
fn parse_core_host_acceptance_action(args: &[String]) -> Result<Option<OperatorAction>, String> {
    if args.len() == 3
        && args.first().map(String::as_str) == Some("operator")
        && args.get(1).map(String::as_str) == Some("core-acceptance")
        && args.get(2).map(String::as_str) == Some("preflight")
    {
        Ok(Some(OperatorAction::CoreHostAcceptancePreflight))
    } else {
        Err("operator core-acceptance accepts only the fixed preflight action".into())
    }
}

fn parse_project_control_action(args: &[String]) -> Result<Option<OperatorAction>, String> {
    let command = args.get(2).map(String::as_str);
    let action = args.get(3).map(String::as_str);
    let (operation, allowed): (&str, &[&str]) = match (command, action) {
        (Some("chat-target"), Some("bind")) => (
            "autonomy_project_registry_chat_target_bind",
            &[
                "--project-id",
                "--conversation-url",
                "--expected-current-target-sha256",
            ],
        ),
        (Some("registration"), Some("preflight")) => (
            "autonomy_project_registry_preflight",
            &[
                "--project-id",
                "--workspace",
                "--git-identity",
                "--verification-profile",
                "--model-id",
            ],
        ),
        (Some("registration"), Some("confirm")) => (
            "autonomy_project_registry_confirm",
            &["--confirmation-token"],
        ),
        (Some("thread-adoption"), Some("preflight")) => (
            "autonomy_project_thread_adoption_preflight",
            &["--project-id", "--workspace"],
        ),
        (Some("thread-adoption"), Some("confirm")) => (
            "autonomy_project_thread_adoption_confirm",
            &["--confirmation-token", "--candidate-handle"],
        ),
        (Some("thread-rotation"), Some("preflight")) => (
            "autonomy_project_thread_rotation_preflight",
            &["--project-id", "--workspace"],
        ),
        (Some("thread-rotation"), Some("confirm")) => (
            "autonomy_project_thread_rotation_confirm",
            &["--confirmation-token", "--candidate-handle"],
        ),
        _ => return Err("operator project accepts only reviewed fixed actions".into()),
    };
    let mut values = std::collections::BTreeMap::new();
    let mut index = 4;
    while index < args.len() {
        let flag = args
            .get(index)
            .ok_or_else(|| "operator project arguments are invalid".to_string())?;
        let value = args
            .get(index + 1)
            .ok_or_else(|| format!("{flag} requires a value"))?;
        index += 2;
        if !allowed.contains(&flag.as_str())
            || values.insert(flag.as_str(), value.clone()).is_some()
            || value.is_empty()
            || value.len() > 4096
        {
            return Err("operator project arguments are invalid".into());
        }
    }
    let required = match operation {
        "autonomy_project_registry_chat_target_bind" => {
            ["--project-id", "--conversation-url"].as_slice()
        }
        "autonomy_project_registry_preflight" => [
            "--project-id",
            "--workspace",
            "--git-identity",
            "--verification-profile",
        ]
        .as_slice(),
        "autonomy_project_registry_confirm" => ["--confirmation-token"].as_slice(),
        "autonomy_project_thread_adoption_preflight"
        | "autonomy_project_thread_rotation_preflight" => {
            ["--project-id", "--workspace"].as_slice()
        }
        _ => ["--confirmation-token", "--candidate-handle"].as_slice(),
    };
    if !required.iter().all(|flag| values.contains_key(flag)) {
        return Err("operator project arguments are incomplete".into());
    }
    let arguments = json!({
        "projectId": values.get("--project-id"), "conversationUrl": values.get("--conversation-url"),
        "expectedCurrentTargetSha256": values.get("--expected-current-target-sha256"), "workspace": values.get("--workspace"),
        "gitIdentity": values.get("--git-identity"), "verificationProfile": values.get("--verification-profile"),
        "modelId": values.get("--model-id"),
        "confirmationToken": values.get("--confirmation-token"), "candidateHandle": values.get("--candidate-handle"),
    });
    Ok(Some(OperatorAction::ProjectControl {
        operation,
        arguments,
    }))
}

fn parse_wake_target_action(args: &[String]) -> Result<Option<OperatorAction>, String> {
    if args.get(2).map(String::as_str) != Some("set") {
        return Err("operator wake target requires the fixed `set` action".into());
    }
    let mut conversation_url = None;
    let mut expected_current_target_sha256 = None;
    let mut index = 3;
    while index < args.len() {
        let option = &args[index];
        index += 1;
        let value = args
            .get(index)
            .ok_or_else(|| format!("{option} requires a value"))?
            .clone();
        index += 1;
        match option.as_str() {
            "--conversation-url" if conversation_url.is_none() => conversation_url = Some(value),
            "--expected-current-target-sha256" if expected_current_target_sha256.is_none() => {
                expected_current_target_sha256 = Some(value)
            }
            "--conversation-url" | "--expected-current-target-sha256" => {
                return Err(format!("{option} may only be supplied once"));
            }
            _ => return Err("operator wake target accepts only fixed options".into()),
        }
    }
    let conversation_url = conversation_url
        .ok_or_else(|| "operator wake target requires --conversation-url".to_string())?;
    Ok(Some(OperatorAction::SetWakeTarget {
        conversation_url,
        expected_current_target_sha256,
    }))
}

fn parse_designated_chat_target_action(args: &[String]) -> Result<Option<OperatorAction>, String> {
    if args.get(2).map(String::as_str) != Some("set") {
        return Err("operator designated chat target requires the fixed `set` action".into());
    }
    let mut conversation_url = None;
    let mut expected_current_target_sha256 = None;
    let mut index = 3;
    while index < args.len() {
        let option = &args[index];
        index += 1;
        let value = args
            .get(index)
            .ok_or_else(|| format!("{option} requires a value"))?
            .clone();
        index += 1;
        match option.as_str() {
            "--conversation-url" if conversation_url.is_none() => conversation_url = Some(value),
            "--expected-current-target-sha256" if expected_current_target_sha256.is_none() => {
                expected_current_target_sha256 = Some(value)
            }
            "--conversation-url" | "--expected-current-target-sha256" => {
                return Err(format!("{option} may only be supplied once"));
            }
            _ => return Err("operator designated chat target accepts only fixed options".into()),
        }
    }
    Ok(Some(OperatorAction::SetDesignatedChatTarget {
        conversation_url: conversation_url.ok_or_else(|| {
            "operator designated chat target requires --conversation-url".to_string()
        })?,
        expected_current_target_sha256: expected_current_target_sha256.ok_or_else(|| {
            "operator designated chat target requires --expected-current-target-sha256".to_string()
        })?,
    }))
}

pub(crate) async fn execute_operator_action(
    action: OperatorAction,
    workspace: &Path,
) -> Result<serde_json::Value, String> {
    // A development control workspace cannot accidentally operate the
    // installed supervisor, release slots, or legacy global Wake controls.
    if !matches!(&action, OperatorAction::WebDevelopment(_))
        && catdesk_wake::development_runtime::root_for_workspace(workspace)?.is_some()
        && !matches!(
            &action,
            OperatorAction::Web(_)
                | OperatorAction::Codex(_)
                | OperatorAction::ProjectControl { .. }
        )
    {
        return Err("WEB_DEVELOPMENT_INSTALLED_OPERATION_UNAVAILABLE".into());
    }
    match action {
        OperatorAction::WakeBroker(action) => wake_broker::execute(action),
        OperatorAction::WebDevelopment(action) => {
            use catdesk_wake::development_runtime;
            match action {
                WebDevelopmentAction::Prepare {
                    package,
                    python_runtime,
                } => development_runtime::prepare(workspace, &package, &python_runtime),
                WebDevelopmentAction::UpdatePackage { package } => {
                    development_runtime::update_package(workspace, &package)
                }
                WebDevelopmentAction::RecoverPackage => {
                    development_runtime::recover_package(workspace)
                }
                WebDevelopmentAction::RecordVerification { input_file } => {
                    development_runtime::record_release_verification(workspace, &input_file)
                }
                WebDevelopmentAction::Enqueue {
                    project_id,
                    event_id,
                    message_file,
                } => enqueue_web_development(workspace, &project_id, &event_id, &message_file),
                WebDevelopmentAction::Retry {
                    project_id,
                    event_id,
                } => retry_web_development(workspace, &project_id, &event_id),
                WebDevelopmentAction::Login {
                    project_id,
                    initial_intent_id,
                } => login_web_development(workspace, &project_id, initial_intent_id.as_deref()),
                WebDevelopmentAction::InspectReadiness {
                    project_id,
                    initial_intent_id,
                    frozen_request,
                } => inspect_web_development_readiness(
                    workspace,
                    &project_id,
                    frozen_request
                        .as_ref()
                        .map(|(path, hash)| (path.as_path(), hash.as_str())),
                    initial_intent_id.as_deref(),
                ),
                WebDevelopmentAction::ReconcileLogin {
                    project_id,
                    initial_intent_id,
                    marker_sha256,
                    execute,
                } => reconcile_web_development_login(
                    workspace,
                    &project_id,
                    &marker_sha256,
                    execute,
                    initial_intent_id.as_deref(),
                ),
                WebDevelopmentAction::InspectReviewRequest {
                    workflow,
                    expected_sha256,
                    turn,
                    preflight_only,
                } => review_observation::inspect(
                    workspace,
                    &workflow,
                    &expected_sha256,
                    turn,
                    preflight_only,
                ),
                WebDevelopmentAction::ReconcileRootView {
                    authority_sha256,
                    root_view_sha256,
                    execute,
                } => development_runtime::reconcile_root_view(
                    workspace,
                    &authority_sha256,
                    root_view_sha256.as_deref(),
                    execute,
                ),
                WebDevelopmentAction::Status => development_runtime::status(workspace),
                WebDevelopmentAction::Start => development_runtime::start(workspace),
                WebDevelopmentAction::Stop => development_runtime::stop(workspace),
                WebDevelopmentAction::Run => development_runtime::run_foreground(workspace),
                WebDevelopmentAction::RunBounded { maximum_seconds } => {
                    development_runtime::run_foreground_bounded(workspace, maximum_seconds)
                }
                WebDevelopmentAction::RunPausedBounded { maximum_seconds } => {
                    development_runtime::run_foreground_paused_bounded(workspace, maximum_seconds)
                }
                WebDevelopmentAction::RunBackend { maximum_seconds } => {
                    development_backend::run(workspace, maximum_seconds).await
                }
                WebDevelopmentAction::RunProjectBackend(options) => {
                    development_backend::run_project(workspace, options).await
                }
            }
        }
        OperatorAction::Web(action) => web::execute(action, workspace).await,
        OperatorAction::InstalledBackend { maximum_seconds } => {
            installed_backend::run(workspace, maximum_seconds).await
        }
        OperatorAction::InstalledProject(options) => {
            installed_backend::run_project(workspace, options).await
        }
        OperatorAction::InstalledCentral(options) => {
            installed_backend::run_central(workspace, options).await
        }
        OperatorAction::Codex(action) => {
            crate::operator_codex_cli::execute_action(action, workspace).await
        }
        OperatorAction::Supervisor(action) => {
            let _ = workspace;
            Ok(crate::supervisor_lifecycle::execute_supervisor_operator_action(action))
        }
        OperatorAction::CoreHostAcceptancePreflight => Ok(
            crate::core_host_acceptance_preflight::read_fixed_core_host_acceptance_preflight(
                workspace,
            )
            .as_json(),
        ),
        OperatorAction::SetWakeTarget {
            conversation_url,
            expected_current_target_sha256,
        } => {
            let workspace = workspace
                .canonicalize()
                .map_err(|_| "operator workspace is unavailable".to_string())?;
            let result = mcp::operator_set_wake_target(
                &workspace,
                &conversation_url,
                expected_current_target_sha256.as_deref(),
            )?;
            Ok(json!({
                "action": "wake_target_set",
                "status": "success",
                "targetSha256": result.target_sha256,
                "hostPathIdentity": result.host_path_identity,
            }))
        }
        OperatorAction::SetDesignatedChatTarget {
            conversation_url,
            expected_current_target_sha256,
        } => {
            let workspace = workspace
                .canonicalize()
                .map_err(|_| "operator workspace is unavailable".to_string())?;
            let result = mcp::operator_update_designated_chat_target(
                &workspace,
                &conversation_url,
                &expected_current_target_sha256,
            )
            .map_err(|_| "designated ChatGPT target update was rejected".to_string())?;
            Ok(json!({
                "action": "designated_chat_target_set",
                "status": "success",
                "targetSha256": result.sha256,
                "targetUrl": result.url,
            }))
        }
        OperatorAction::ResolveReviewedBackendPromotion { candidate_sha256 } => {
            #[cfg(windows)]
            {
                if let Some(receipt) = crate::daemon_reload::existing_local_promotion_receipt(
                    workspace,
                    &candidate_sha256,
                )? {
                    return Ok(receipt);
                }
                let release = crate::reviewed_build::active_reviewed_promotion_candidate(
                    workspace,
                    &candidate_sha256,
                )?;
                Ok(json!({
                    "state":"PROMOTION_CANDIDATE_RESOLVED",
                    "buildAttemptId":release.build_attempt_id,
                    "candidateSha256":release.candidate_sha256,
                }))
            }
            #[cfg(not(windows))]
            {
                let _ = candidate_sha256;
                Err("reviewed backend promotion requires Windows".into())
            }
        }
        OperatorAction::ObserveReviewedBackendPromotion { candidate_sha256 } => {
            #[cfg(windows)]
            {
                crate::daemon_reload::observe_local_reviewed_promotion(workspace, &candidate_sha256)
                    .map_err(|_| "REVIEWED_PROMOTION_RESULT_UNVERIFIED_NO_RETRY".into())
            }
            #[cfg(not(windows))]
            {
                let _ = candidate_sha256;
                Err("REVIEWED_PROMOTION_RESULT_UNVERIFIED_NO_RETRY".into())
            }
        }
        OperatorAction::PromoteReviewedBackend { candidate_sha256 } => {
            #[cfg(windows)]
            {
                crate::delegated::autonomy_supervisor::promote_active_backend(
                    workspace,
                    &candidate_sha256,
                )
            }
            #[cfg(not(windows))]
            {
                let _ = candidate_sha256;
                Err("reviewed backend promotion requires Windows".into())
            }
        }
        OperatorAction::ReviewedBuild(action) => {
            let workspace = workspace
                .canonicalize()
                .map_err(|_| "operator workspace is unavailable".to_string())?;
            let request = reviewed_build_request(&action);
            let result = crate::delegated::autonomy_supervisor::handle_tool(
                "catdesk_reviewed_build",
                request,
                &workspace,
            )
            .map_err(|_| "reviewed build operation was rejected".to_string())?;
            match action {
                ReviewedBuildOperatorAction::Prepare { .. } => Ok(json!({
                    "action":"reviewed_build_prepare",
                    "state":result.get("state").cloned(),
                    "confirmationToken":result.get("confirmationToken").cloned(),
                })),
                ReviewedBuildOperatorAction::Confirm { .. } => Ok(json!({
                    "action":"reviewed_build_confirm",
                    "state":result.get("state").cloned(),
                })),
                ReviewedBuildOperatorAction::Result => Ok(json!({
                    "action":"reviewed_build_result",
                    "state":result.get("state").cloned(),
                })),
            }
        }
        OperatorAction::ReleasePair(action) => {
            let workspace = workspace
                .canonicalize()
                .map_err(|_| "operator workspace is unavailable".to_string())?;
            let stopped_prepare =
                matches!(&action, ReleasePairOperatorAction::PrepareStopped { .. });
            let stopped_transaction = if stopped_prepare {
                Some(crate::daemon_reload::stopped::enter_controller(
                    &workspace, "prepare", None,
                )?)
            } else {
                None
            };
            match action {
                ReleasePairOperatorAction::Prepare {
                    review_record_id,
                    build_path,
                    expected_sha256,
                }
                | ReleasePairOperatorAction::PrepareStopped {
                    review_record_id,
                    build_path,
                    expected_sha256,
                } => {
                    let request = json!({"action":"PREFLIGHT","recordId":review_record_id,"buildPath":build_path,"expectedSha256":expected_sha256});
                    crate::delegated::autonomy_supervisor::handle_tool(
                        "catdesk_reviewed_build_promotion",
                        request,
                        &workspace,
                    )
                    .map_err(|_| "independent reviewed build preflight was rejected".to_string())?;
                    if stopped_prepare {
                        let preflight = crate::daemon_reload::stopped::prepare(
                            &workspace,
                            &stopped_transaction
                                .as_ref()
                                .ok_or("stopped controller transaction unavailable")?
                                .transaction_id,
                        )?;
                        return Ok(
                            json!({"action":"release_pair_prepare_stopped","state":"PREFLIGHT_READY",
                            "mode":"QUALIFIED_STOPPED","profile":"HEADLESS_LOCAL","confirmationToken":preflight.confirmation_token,
                            "expiresAtUnix":preflight.expires_at_unix,"candidateSha256":preflight.candidate_sha256(),"tunnelAction":"none"}),
                        );
                    }
                    let preflight =
                        crate::daemon_reload::prepare_release_pair_reconcile(&workspace)?;
                    Ok(
                        json!({"action":"release_pair_prepare","state":"PREFLIGHT_READY","confirmationToken":preflight.confirmation_token,"expiresAtUnix":preflight.expires_at_unix,"candidateSha256":preflight.authorization.candidate_sha256,"tunnelAction":"none"}),
                    )
                }
                ReleasePairOperatorAction::Confirm { confirmation_token } => {
                    let result = crate::daemon_reload::confirm_release_pair_reconcile(
                        &workspace,
                        &confirmation_token,
                    )?;
                    Ok(
                        json!({"action":"release_pair_confirm","state":result.state,"candidateSha256":result.candidate_sha256,"tunnelAction":"none"}),
                    )
                }
                ReleasePairOperatorAction::Result => {
                    let result = crate::daemon_reload::release_pair_reconcile_result(&workspace)?;
                    let state = match result.as_ref() {
                        Some(result) => result.state.as_str(),
                        None if crate::daemon_reload::release_pair_reconcile_claimed(
                            &workspace,
                        )? =>
                        {
                            "CLAIMED_OUTCOME_UNPROVEN_OPERATOR_ATTENTION"
                        }
                        None => "RESULT_UNAVAILABLE",
                    };
                    Ok(
                        json!({"action":"release_pair_result","state":state,"candidateSha256":result.as_ref().map(|result| result.candidate_sha256.as_str()),"tunnelAction":"none"}),
                    )
                }
                ReleasePairOperatorAction::ConfirmStopped { confirmation_token } => {
                    let result = tokio::task::spawn_blocking(move || {
                        crate::daemon_reload::stopped::confirm(
                            &workspace,
                            Some(&confirmation_token),
                            false,
                        )
                    })
                    .await
                    .map_err(|_| "stopped controller requires recovery")??;
                    Ok(
                        json!({"action":"release_pair_confirm_stopped","result":result,"tunnelAction":"none"}),
                    )
                }
                ReleasePairOperatorAction::ResumeStopped { transaction_id } => {
                    let result = tokio::task::spawn_blocking(move || {
                        crate::daemon_reload::stopped::confirm(
                            &workspace,
                            Some(&transaction_id),
                            true,
                        )
                    })
                    .await
                    .map_err(|_| "stopped controller requires recovery")??;
                    Ok(
                        json!({"action":"release_pair_resume_stopped","result":result,"tunnelAction":"none"}),
                    )
                }
                ReleasePairOperatorAction::ResultStopped => {
                    Ok(json!({"action":"release_pair_result_stopped",
                    "result":crate::daemon_reload::stopped::result(&workspace)?,"tunnelAction":"none"}))
                }
                ReleasePairOperatorAction::RollbackStopped { transaction_id } => {
                    let result = tokio::task::spawn_blocking(move || {
                        crate::daemon_reload::stopped::rollback(&workspace, &transaction_id)
                    })
                    .await
                    .map_err(|_| "stopped controller requires recovery")??;
                    Ok(
                        json!({"action":"release_pair_rollback_stopped","result":result,"tunnelAction":"none"}),
                    )
                }
                ReleasePairOperatorAction::InspectFailedPromotion { transaction_id } => {
                    #[cfg(windows)]
                    return tokio::task::spawn_blocking(move || {
                        crate::daemon_reload::retirement::inspect(&workspace, &transaction_id)
                    })
                    .await
                    .map_err(|_| "promotion retirement inspection failed")?;
                    #[cfg(not(windows))]
                    {
                        let _ = transaction_id;
                        Err("promotion retirement requires Windows".into())
                    }
                }
                ReleasePairOperatorAction::InspectCompletedPromotion {
                    transaction_id,
                    receipt_sha256,
                } => {
                    #[cfg(windows)]
                    return tokio::task::spawn_blocking(move || {
                        crate::daemon_reload::retirement::inspect_completed(
                            &workspace,
                            &transaction_id,
                            receipt_sha256.as_deref(),
                        )
                    })
                    .await
                    .map_err(|_| "completed promotion inspection failed")?;
                    #[cfg(not(windows))]
                    {
                        let _ = (transaction_id, receipt_sha256);
                        Err("completed promotion retirement requires Windows".into())
                    }
                }
                ReleasePairOperatorAction::RetireCompletedPromotion {
                    transaction_id,
                    evidence_sha256,
                    receipt_sha256,
                } => {
                    #[cfg(windows)]
                    return tokio::task::spawn_blocking(move || {
                        crate::daemon_reload::retirement::retire_completed(
                            &workspace,
                            &transaction_id,
                            &evidence_sha256,
                            receipt_sha256.as_deref(),
                        )
                    })
                    .await
                    .map_err(|_| "completed promotion retirement requires recovery")?;
                    #[cfg(not(windows))]
                    {
                        let _ = (transaction_id, evidence_sha256, receipt_sha256);
                        Err("completed promotion retirement requires Windows".into())
                    }
                }
                ReleasePairOperatorAction::InspectCompletedHandoff {
                    transaction_id,
                    receipt_sha256,
                } => {
                    #[cfg(windows)]
                    return tokio::task::spawn_blocking(move || {
                        crate::daemon_reload::retirement::inspect_completed_handoff(
                            &workspace,
                            &transaction_id,
                            &receipt_sha256,
                        )
                    })
                    .await
                    .map_err(|_| "completed handoff inspection failed")?;
                    #[cfg(not(windows))]
                    {
                        let _ = (transaction_id, receipt_sha256);
                        Err("completed handoff retirement requires Windows".into())
                    }
                }
                ReleasePairOperatorAction::RetireCompletedHandoff {
                    transaction_id,
                    receipt_sha256,
                    evidence_sha256,
                } => {
                    #[cfg(windows)]
                    return tokio::task::spawn_blocking(move || {
                        crate::daemon_reload::retirement::retire_completed_handoff(
                            &workspace,
                            &transaction_id,
                            &receipt_sha256,
                            &evidence_sha256,
                        )
                    })
                    .await
                    .map_err(|_| "completed handoff retirement requires recovery")?;
                    #[cfg(not(windows))]
                    {
                        let _ = (transaction_id, receipt_sha256, evidence_sha256);
                        Err("completed handoff retirement requires Windows".into())
                    }
                }
                ReleasePairOperatorAction::RetireFailedPromotion {
                    transaction_id,
                    evidence_sha256,
                } => {
                    #[cfg(windows)]
                    return tokio::task::spawn_blocking(move || {
                        crate::daemon_reload::retirement::retire(
                            &workspace,
                            &transaction_id,
                            &evidence_sha256,
                        )
                    })
                    .await
                    .map_err(|_| "promotion retirement requires recovery")?;
                    #[cfg(not(windows))]
                    {
                        let _ = (transaction_id, evidence_sha256);
                        Err("promotion retirement requires Windows".into())
                    }
                }
                ReleasePairOperatorAction::QualifyPromotionSource {
                    transaction_id,
                    evidence_sha256,
                } => {
                    #[cfg(windows)]
                    return tokio::task::spawn_blocking(move || {
                        crate::daemon_reload::retirement::qualify_stopped_source(
                            &workspace,
                            &transaction_id,
                            &evidence_sha256,
                        )
                    })
                    .await
                    .map_err(|_| "promotion source qualification failed")?;
                    #[cfg(not(windows))]
                    {
                        let _ = (transaction_id, evidence_sha256);
                        Err("promotion source qualification requires Windows".into())
                    }
                }
            }
        }
        OperatorAction::RepairWakeBridgeEnvironment => {
            let workspace = workspace
                .canonicalize()
                .map_err(|_| "operator workspace is unavailable".to_string())?;
            let invocation = repair_wake_bridge_invocation(&workspace)?;
            let result = run_wake_repair_process(invocation).await?;
            if !valid_repair_result(&result) {
                return Err("wake bridge environment repair requires operator attention".into());
            }
            Ok(json!({
                "action": "repair_wake_bridge_environment",
                "status": "success",
            }))
        }
        OperatorAction::ProjectControl {
            operation,
            arguments,
        } => {
            let workspace = workspace
                .canonicalize()
                .map_err(|_| "operator workspace is unavailable".to_string())?;
            let result = crate::delegated::autonomy_supervisor::handle_tool(
                operation, arguments, &workspace,
            )
            .map_err(|error| {
                crate::delegated::codex_app_server::registration_error_code(&error).to_string()
            })?;
            Ok(redacted_project_control_result(operation, result))
        }
    }
}

fn redacted_project_control_result(
    operation: &str,
    result: serde_json::Value,
) -> serde_json::Value {
    let field = |name: &str| result.get(name).cloned();
    match operation {
        "autonomy_project_registry_chat_target_bind" => {
            json!({"action":"project_chat_target_bind","status":"success","projectId":field("projectId"),"targetSha256":field("chatgptTargetSha256")})
        }
        "autonomy_project_registry_preflight" => {
            json!({"action":"project_registration_preflight","status":"success","confirmationToken":field("confirmationToken"),"expiresAtUnix":field("expiresAtUnix"),"confirmationFingerprint":field("confirmationFingerprint")})
        }
        "autonomy_project_registry_confirm" => {
            json!({"action":"project_registration_confirm","status":"success","projectId":field("projectId")})
        }
        "autonomy_project_thread_adoption_preflight" => {
            json!({"action":"project_thread_adoption_preflight","status":"success","confirmationToken":field("confirmationToken"),"expiresAtUnix":field("expiresAtUnix"),"candidates":field("candidates")})
        }
        "autonomy_project_thread_rotation_preflight" => {
            json!({"action":"project_thread_rotation_preflight","status":"success","confirmationToken":field("confirmationToken"),"expiresAtUnix":field("expiresAtUnix"),"previousThreadFingerprint":field("previousThreadFingerprint"),"candidates":field("candidates")})
        }
        "autonomy_project_thread_rotation_confirm" => {
            json!({"action":"project_thread_rotation_confirm","status":"success","projectId":field("projectId"),"model":field("model"),"reasoningEffort":field("reasoningEffort")})
        }
        _ => {
            json!({"action":"project_thread_adoption_confirm","status":"success","projectId":field("projectId")})
        }
    }
}

fn path_is_reparse_or_symlink(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    false
}

fn checked_regular_directory(path: &Path) -> Result<(), String> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|_| "fixed wake repair boundary is unavailable".to_string())?;
    if !metadata.is_dir() || path_is_reparse_or_symlink(&metadata) {
        return Err("fixed wake repair boundary is unsafe".into());
    }
    Ok(())
}

pub(crate) fn repair_wake_bridge_invocation(workspace: &Path) -> Result<RepairInvocation, String> {
    let workspace = workspace
        .canonicalize()
        .map(command::normalize_windows_verbatim_path)
        .map_err(|_| "fixed wake repair boundary is unavailable".to_string())?;
    checked_regular_directory(&workspace)?;
    let scripts = workspace.join("scripts");
    checked_regular_directory(&scripts)?;
    let expected = scripts.join("repair_wake_bridge_environment.ps1");
    let metadata = fs::symlink_metadata(&expected)
        .map_err(|_| "fixed wake repair script is unavailable".to_string())?;
    if !metadata.is_file()
        || path_is_reparse_or_symlink(&metadata)
        || metadata.len() == 0
        || metadata.len() > MAX_REPAIR_SCRIPT_BYTES
    {
        return Err("fixed wake repair script is unsafe".into());
    }
    let canonical = expected
        .canonicalize()
        .map(command::normalize_windows_verbatim_path)
        .map_err(|_| "fixed wake repair script is unavailable".to_string())?;
    if canonical != expected {
        return Err("fixed wake repair script is unsafe".into());
    }
    Ok(RepairInvocation {
        program: trusted_windows_powershell(&workspace)?,
        args: vec![
            "-NoLogo".into(),
            "-NoProfile".into(),
            "-NonInteractive".into(),
            "-ExecutionPolicy".into(),
            "Bypass".into(),
            "-File".into(),
            expected.to_string_lossy().into_owned(),
        ],
        workspace,
    })
}

pub(crate) fn trusted_windows_powershell(workspace: &Path) -> Result<PathBuf, String> {
    #[cfg(windows)]
    {
        let system_root = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .ok_or_else(|| "trusted Windows PowerShell is unavailable".to_string())?;
        resolve_trusted_windows_powershell(&system_root, workspace)
    }
    #[cfg(not(windows))]
    {
        let _ = workspace;
        Err("trusted Windows PowerShell is unavailable".into())
    }
}

/// Fixed reviewed-promotion invocation. The caller supplies only a canonical
/// workspace candidate and an opaque Rust-issued authorization ID; no shell,
/// script, executable, credential, or tunnel selection is accepted.
pub(crate) fn reviewed_promotion_invocation(
    workspace: &Path,
    candidate: &Path,
    authorization_id: &str,
    transaction_id: &str,
) -> Result<RepairInvocation, String> {
    reviewed_promotion_invocation_with_profile(
        workspace,
        candidate,
        authorization_id,
        transaction_id,
        false,
    )
}

pub(crate) fn reviewed_promotion_invocation_with_profile(
    workspace: &Path,
    candidate: &Path,
    authorization_id: &str,
    transaction_id: &str,
    local_backend_only: bool,
) -> Result<RepairInvocation, String> {
    if authorization_id.len() != 32
        || !authorization_id
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err("reviewed promotion authorization is invalid".into());
    }
    if transaction_id.len() != 32 || !transaction_id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("reviewed promotion transaction is invalid".into());
    }
    let workspace = workspace
        .canonicalize()
        .map(command::normalize_windows_verbatim_path)
        .map_err(|_| "reviewed promotion workspace is unavailable".to_string())?;
    checked_regular_directory(&workspace)?;
    let script = workspace
        .join("scripts")
        .join("promote-reviewed-catdesk-build.ps1");
    let script_meta = fs::symlink_metadata(&script)
        .map_err(|_| "reviewed promotion script is unavailable".to_string())?;
    if !script_meta.is_file()
        || path_is_reparse_or_symlink(&script_meta)
        || script_meta.len() == 0
        || script_meta.len() > MAX_REPAIR_SCRIPT_BYTES
    {
        return Err("reviewed promotion script is unsafe".into());
    }
    let script = script
        .canonicalize()
        .map(command::normalize_windows_verbatim_path)
        .map_err(|_| "reviewed promotion script is unavailable".to_string())?;
    if !script.starts_with(&workspace) {
        return Err("reviewed promotion script is unsafe".into());
    }
    let candidate = candidate
        .canonicalize()
        .map(command::normalize_windows_verbatim_path)
        .map_err(|_| "reviewed promotion candidate is unavailable".to_string())?;
    let candidate_meta = fs::symlink_metadata(&candidate)
        .map_err(|_| "reviewed promotion candidate is unavailable".to_string())?;
    if !candidate.starts_with(&workspace)
        || !candidate_meta.is_file()
        || path_is_reparse_or_symlink(&candidate_meta)
    {
        return Err("reviewed promotion candidate is unsafe".into());
    }
    let mut args = vec![
        "-NoLogo".into(),
        "-NoProfile".into(),
        "-NonInteractive".into(),
        "-ExecutionPolicy".into(),
        "Bypass".into(),
        "-File".into(),
        script.to_string_lossy().into_owned(),
        "-BuildPath".into(),
        candidate.to_string_lossy().into_owned(),
        "-Workspace".into(),
        workspace.to_string_lossy().into_owned(),
        "-Execute".into(),
        "-AuthorizationToken".into(),
        authorization_id.into(),
        "-TransactionId".into(),
        transaction_id.into(),
    ];
    if local_backend_only {
        args.push("-BackendOnly".into());
    }
    Ok(RepairInvocation {
        program: trusted_windows_powershell(&workspace)?,
        args,
        workspace,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReleasePairPhase {
    Empty,
    Stage,
    Probe,
    Commit,
    Rollback,
    StoppedEmpty,
    StoppedStage,
    StoppedProbe,
    StoppedCommit,
    StoppedRollback,
}

/// The detached native worker supplies only fixed phase/identity values. Each
/// invocation finishes before a daemon is launched or released from its Job.
pub(crate) fn release_pair_invocation(
    workspace: &Path,
    phase: ReleasePairPhase,
    authorization_id: &str,
    transaction_id: &str,
    owner_pid: Option<u32>,
    owner_started_at_utc: Option<&str>,
) -> Result<RepairInvocation, String> {
    if authorization_id.len() != 32
        || transaction_id.len() != 32
        || !authorization_id
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
        || !transaction_id.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err("release-pair worker identity is invalid".into());
    }
    if matches!(
        phase,
        ReleasePairPhase::Probe | ReleasePairPhase::Commit | ReleasePairPhase::StoppedProbe
    ) != owner_pid.is_some()
        || owner_started_at_utc
            .is_some_and(|value| value.len() > 64 || value.bytes().any(|b| !b.is_ascii_graphic()))
        || (phase == ReleasePairPhase::Commit && owner_started_at_utc.is_none())
        || (matches!(
            phase,
            ReleasePairPhase::Empty
                | ReleasePairPhase::Stage
                | ReleasePairPhase::Rollback
                | ReleasePairPhase::StoppedEmpty
                | ReleasePairPhase::StoppedStage
                | ReleasePairPhase::StoppedCommit
                | ReleasePairPhase::StoppedRollback
        ) && (owner_pid.is_some() || owner_started_at_utc.is_some()))
    {
        return Err("release-pair phase arguments are invalid".into());
    }
    let workspace = workspace
        .canonicalize()
        .map(command::normalize_windows_verbatim_path)
        .map_err(|_| "release-pair workspace is unavailable".to_string())?;
    checked_regular_directory(&workspace)?;
    let script = workspace.join("scripts/reconcile-reviewed-catdesk-release-pair.ps1");
    let metadata = fs::symlink_metadata(&script)
        .map_err(|_| "fixed release-pair script is unavailable".to_string())?;
    if !metadata.is_file()
        || path_is_reparse_or_symlink(&metadata)
        || metadata.len() == 0
        || metadata.len() > MAX_REPAIR_SCRIPT_BYTES
    {
        return Err("fixed release-pair script is unsafe".into());
    }
    let script = script
        .canonicalize()
        .map(command::normalize_windows_verbatim_path)
        .map_err(|_| "fixed release-pair script is unavailable".to_string())?;
    if !script.starts_with(&workspace) {
        return Err("fixed release-pair script is unsafe".into());
    }
    let mut args = vec![
        "-NoLogo".into(),
        "-NoProfile".into(),
        "-NonInteractive".into(),
        "-ExecutionPolicy".into(),
        "Bypass".into(),
        "-File".into(),
        script.to_string_lossy().into_owned(),
        "-Workspace".into(),
        workspace.to_string_lossy().into_owned(),
        "-Phase".into(),
        match phase {
            ReleasePairPhase::Empty => "Empty",
            ReleasePairPhase::Stage => "Stage",
            ReleasePairPhase::Probe => "Probe",
            ReleasePairPhase::Commit => "Commit",
            ReleasePairPhase::Rollback => "Rollback",
            ReleasePairPhase::StoppedEmpty => "StoppedEmpty",
            ReleasePairPhase::StoppedStage => "StoppedStage",
            ReleasePairPhase::StoppedProbe => "StoppedProbe",
            ReleasePairPhase::StoppedCommit => "StoppedCommit",
            ReleasePairPhase::StoppedRollback => "StoppedRollback",
        }
        .into(),
        "-AuthorizationId".into(),
        authorization_id.into(),
        "-TransactionId".into(),
        transaction_id.into(),
    ];
    if let Some(pid) = owner_pid {
        args.extend(["-OwnerPid".into(), pid.to_string()]);
    }
    if let Some(start) = owner_started_at_utc {
        args.extend(["-OwnerStartedAtUtc".into(), start.into()]);
    }
    Ok(RepairInvocation {
        program: trusted_windows_powershell(&workspace)?,
        args,
        workspace,
    })
}

fn resolve_trusted_windows_powershell(
    system_root: &Path,
    workspace: &Path,
) -> Result<PathBuf, String> {
    if !system_root.is_absolute() {
        return Err("trusted Windows PowerShell is unavailable".into());
    }
    let system_root = system_root
        .canonicalize()
        .map(command::normalize_windows_verbatim_path)
        .map_err(|_| "trusted Windows PowerShell is unavailable".to_string())?;
    let workspace = workspace
        .canonicalize()
        .map(command::normalize_windows_verbatim_path)
        .map_err(|_| "trusted Windows PowerShell is unavailable".to_string())?;
    if system_root.starts_with(&workspace) {
        return Err("trusted Windows PowerShell is unsafe".into());
    }
    checked_regular_directory(&system_root)?;
    let expected = system_root
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    let metadata = fs::symlink_metadata(&expected)
        .map_err(|_| "trusted Windows PowerShell is unavailable".to_string())?;
    if !metadata.is_file() || path_is_reparse_or_symlink(&metadata) {
        return Err("trusted Windows PowerShell is unsafe".into());
    }
    let canonical = expected
        .canonicalize()
        .map(command::normalize_windows_verbatim_path)
        .map_err(|_| "trusted Windows PowerShell is unavailable".to_string())?;
    if canonical != expected || canonical.starts_with(&workspace) {
        return Err("trusted Windows PowerShell is unsafe".into());
    }
    Ok(canonical)
}

async fn run_wake_repair_process(invocation: RepairInvocation) -> Result<CommandResult, String> {
    tokio::task::spawn_blocking(move || run_fixed_powershell_invocation_blocking(invocation))
        .await
        .map_err(|_| "wake bridge environment repair requires operator attention".to_string())?
}

pub(crate) fn run_fixed_powershell_invocation_blocking(
    invocation: RepairInvocation,
) -> Result<CommandResult, String> {
    let started = Instant::now();
    let mut child = Command::new(&invocation.program)
        .args(&invocation.args)
        .current_dir(&invocation.workspace)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| "wake bridge environment repair requires operator attention".to_string())?;
    #[cfg(windows)]
    let mut job = match WindowsKillOnCloseJob::assign(&child) {
        Ok(job) => job,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
    };

    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let stdout_reader = thread::spawn(move || bounded_reader(stdout));
    let stderr_reader = thread::spawn(move || bounded_reader(stderr));
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(_) => {
                #[cfg(windows)]
                let _ = terminate_and_wait_tree(
                    || job.close_kill_tree(),
                    || {
                        child.wait().map(|_| ()).map_err(|_| {
                            "wake bridge environment repair requires operator attention".to_string()
                        })
                    },
                );
                #[cfg(not(windows))]
                {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                return Err("wake bridge environment repair requires operator attention".into());
            }
        }
        if started.elapsed() >= Duration::from_millis(REPAIR_TIMEOUT_MS) {
            timed_out = true;
            #[cfg(windows)]
            terminate_and_wait_tree(
                || job.close_kill_tree(),
                || {
                    child.wait().map(|_| ()).map_err(|_| {
                        "wake bridge environment repair requires operator attention".to_string()
                    })
                },
            )?;
            #[cfg(not(windows))]
            {
                child.kill().map_err(|_| {
                    "wake bridge environment repair requires operator attention".to_string()
                })?;
                child.wait().map_err(|_| {
                    "wake bridge environment repair requires operator attention".to_string()
                })?;
            }
            break child
                .try_wait()
                .map_err(|_| {
                    "wake bridge environment repair requires operator attention".to_string()
                })?
                .ok_or_else(|| {
                    "wake bridge environment repair requires operator attention".to_string()
                })?;
        }
        thread::sleep(Duration::from_millis(20));
    };
    #[cfg(windows)]
    job.close_after_exit();
    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    if stdout.overflow || stderr.overflow || stdout.read_failed || stderr.read_failed {
        return Err("wake bridge environment repair requires operator attention".into());
    }
    Ok(CommandResult {
        stdout: stdout.text,
        stderr: stderr.text,
        success: !timed_out && status.success(),
        exit_code: status.code(),
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

#[derive(Default)]
struct BoundedOutput {
    text: String,
    overflow: bool,
    read_failed: bool,
}

fn bounded_reader<R: Read>(mut reader: R) -> BoundedOutput {
    let mut bytes = Vec::new();
    let mut buffer = [0_u8; 4096];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Err(_) => {
                return BoundedOutput {
                    text: String::from_utf8_lossy(&bytes).into_owned(),
                    overflow: false,
                    read_failed: true,
                };
            }
            Ok(count) if bytes.len() < MAX_REPAIR_OUTPUT_BYTES => {
                let available = MAX_REPAIR_OUTPUT_BYTES - bytes.len();
                bytes.extend_from_slice(&buffer[..count.min(available)]);
                if count > available {
                    return BoundedOutput {
                        text: String::from_utf8_lossy(&bytes).into_owned(),
                        overflow: true,
                        read_failed: false,
                    };
                }
            }
            Ok(_) => {
                return BoundedOutput {
                    text: String::from_utf8_lossy(&bytes).into_owned(),
                    overflow: true,
                    read_failed: false,
                };
            }
        }
    }
    BoundedOutput {
        text: String::from_utf8_lossy(&bytes).into_owned(),
        overflow: false,
        read_failed: false,
    }
}

fn terminate_and_wait_tree<T, W>(terminate: T, wait: W) -> Result<(), String>
where
    T: FnOnce() -> Result<(), String>,
    W: FnOnce() -> Result<(), String>,
{
    // Waiting for the direct child is required even if the tree termination
    // operation reports an error.  Returning early here could leave the
    // PowerShell parent alive while we report attention to the operator.
    let termination = terminate();
    let waiting = wait();
    termination.and(waiting)
}

#[cfg(windows)]
struct WindowsKillOnCloseJob(*mut std::ffi::c_void);

#[cfg(windows)]
impl WindowsKillOnCloseJob {
    fn assign(child: &std::process::Child) -> Result<Self, String> {
        use std::os::windows::io::AsRawHandle;
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err("wake bridge environment repair requires operator attention".into());
        }
        let mut information = JobObjectExtendedLimitInformation::default();
        information.basic.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let configured = unsafe {
            SetInformationJobObject(
                handle,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                &mut information as *mut _ as *mut _,
                std::mem::size_of::<JobObjectExtendedLimitInformation>() as u32,
            )
        };
        let assigned = configured != 0
            && unsafe { AssignProcessToJobObject(handle, child.as_raw_handle() as *mut _) } != 0;
        if !assigned {
            unsafe { CloseHandle(handle) };
            return Err("wake bridge environment repair requires operator attention".into());
        }
        Ok(Self(handle))
    }

    fn close_kill_tree(&mut self) -> Result<(), String> {
        if self.0.is_null() {
            return Err("wake bridge environment repair requires operator attention".into());
        }
        let handle = std::mem::replace(&mut self.0, std::ptr::null_mut());
        if unsafe { CloseHandle(handle) } == 0 {
            return Err("wake bridge environment repair requires operator attention".into());
        }
        Ok(())
    }

    fn close_after_exit(&mut self) {
        if !self.0.is_null() {
            let handle = std::mem::replace(&mut self.0, std::ptr::null_mut());
            unsafe { CloseHandle(handle) };
        }
    }
}

#[cfg(windows)]
impl Drop for WindowsKillOnCloseJob {
    fn drop(&mut self) {
        self.close_after_exit();
    }
}

#[cfg(windows)]
const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: i32 = 9;
#[cfg(windows)]
const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct JobObjectBasicLimitInformation {
    per_process_user_time_limit: i64,
    per_job_user_time_limit: i64,
    limit_flags: u32,
    minimum_working_set_size: usize,
    maximum_working_set_size: usize,
    active_process_limit: u32,
    affinity: usize,
    priority_class: u32,
    scheduling_class: u32,
}

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct IoCounters {
    read_operation_count: u64,
    write_operation_count: u64,
    other_operation_count: u64,
    read_transfer_count: u64,
    write_transfer_count: u64,
    other_transfer_count: u64,
}

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct JobObjectExtendedLimitInformation {
    basic: JobObjectBasicLimitInformation,
    io: IoCounters,
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory_used: usize,
    peak_job_memory_used: usize,
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateJobObjectW(
        attributes: *const std::ffi::c_void,
        name: *const u16,
    ) -> *mut std::ffi::c_void;
    fn SetInformationJobObject(
        job: *mut std::ffi::c_void,
        information_class: i32,
        information: *mut std::ffi::c_void,
        information_length: u32,
    ) -> i32;
    fn AssignProcessToJobObject(job: *mut std::ffi::c_void, process: *mut std::ffi::c_void) -> i32;
    fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
}

pub(crate) fn valid_repair_result(result: &CommandResult) -> bool {
    result.success
        && result.stderr.trim().is_empty()
        && result.stdout.len() <= MAX_REPAIR_OUTPUT_BYTES
        && result
            .stdout
            .lines()
            .any(|line| line.trim() == REPAIR_SUCCESS_MARKER)
}

#[cfg(test)]
mod tests {
    #[test]
    fn failed_promotion_operator_commands_require_exact_identity_and_digest() {
        let id = "a".repeat(32);
        let hash = "b".repeat(64);
        let inspect = vec![
            "operator".into(),
            "release-pair".into(),
            "inspect-failed-promotion".into(),
            "--transaction-id".into(),
            id.clone(),
        ];
        assert!(super::parse_operator_action(inspect.clone()).is_ok());
        let retire = vec![
            "operator".into(),
            "release-pair".into(),
            "retire-failed-promotion".into(),
            "--transaction-id".into(),
            id,
            "--expected-evidence-sha256".into(),
            hash,
        ];
        assert!(super::parse_operator_action(retire.clone()).is_ok());
        let mut qualify = retire.clone();
        qualify[2] = "qualify-promotion-source".into();
        assert!(super::parse_operator_action(qualify.clone()).is_ok());
        qualify.push("--force".into());
        assert!(super::parse_operator_action(qualify).is_err());
        for index in [3, 4, 5, 6] {
            let mut changed = retire.clone();
            changed[index] = "../unscoped".into();
            assert!(super::parse_operator_action(changed).is_err());
        }
        let mut extra = inspect;
        extra.push("--force".into());
        assert!(super::parse_operator_action(extra).is_err());
    }
    use super::*;
    use serde_json::Value;
    use sha2::Digest;
    use uuid::Uuid;

    #[test]
    fn completed_promotion_cli_requires_exact_transaction_and_evidence() {
        let args = |values: &[&str]| values.iter().map(|v| (*v).to_owned()).collect::<Vec<_>>();
        let id = "a".repeat(32);
        let digest = "b".repeat(64);
        let inspect = args(&[
            "operator",
            "release-pair",
            "inspect-completed-promotion",
            "--transaction-id",
            &id,
        ]);
        assert!(matches!(
            parse_operator_action(inspect.clone()),
            Ok(Some(OperatorAction::ReleasePair(
                ReleasePairOperatorAction::InspectCompletedPromotion { .. }
            )))
        ));
        let retire = args(&[
            "operator",
            "release-pair",
            "retire-completed-promotion",
            "--transaction-id",
            &id,
            "--expected-evidence-sha256",
            &digest,
        ]);
        assert!(matches!(
            parse_operator_action(retire.clone()),
            Ok(Some(OperatorAction::ReleasePair(
                ReleasePairOperatorAction::RetireCompletedPromotion { .. }
            )))
        ));
        for original in [inspect, retire] {
            let mut extra = original.clone();
            extra.push("--force".into());
            assert!(parse_operator_action(extra).is_err());
            let mut foreign = original;
            foreign[4] = "../foreign".into();
            assert!(parse_operator_action(foreign).is_err());
        }
        for invalid in ["", "b", "G", "../foreign"] {
            assert!(
                parse_operator_action(args(&[
                    "operator",
                    "release-pair",
                    "retire-completed-promotion",
                    "--transaction-id",
                    &id,
                    "--expected-evidence-sha256",
                    invalid
                ]))
                .is_err()
            );
        }
    }

    #[test]
    fn completed_promotion_receipt_option_is_explicit_exact_and_completed_only() {
        let tx = "a".repeat(32);
        let evidence = "b".repeat(64);
        let receipt = "c".repeat(64);
        let inspect = vec![
            "operator",
            "release-pair",
            "inspect-completed-promotion",
            "--transaction-id",
            &tx,
            "--expected-receipt-sha256",
            &receipt,
        ]
        .into_iter()
        .map(str::to_string)
        .collect::<Vec<_>>();
        let retire = vec![
            "operator",
            "release-pair",
            "retire-completed-promotion",
            "--transaction-id",
            &tx,
            "--expected-evidence-sha256",
            &evidence,
            "--expected-receipt-sha256",
            &receipt,
        ]
        .into_iter()
        .map(str::to_string)
        .collect::<Vec<_>>();
        assert!(matches!(
            parse_operator_action(inspect.clone()).unwrap(),
            Some(OperatorAction::ReleasePair(ReleasePairOperatorAction::InspectCompletedPromotion {
                transaction_id, receipt_sha256: Some(bound)
            })) if transaction_id == tx && bound == receipt
        ));
        assert!(matches!(
            parse_operator_action(retire.clone()).unwrap(),
            Some(OperatorAction::ReleasePair(ReleasePairOperatorAction::RetireCompletedPromotion {
                transaction_id, evidence_sha256, receipt_sha256: Some(bound)
            })) if transaction_id == tx && evidence_sha256 == evidence && bound == receipt
        ));
        for original in [inspect, retire] {
            for invalid in ["", "../receipt", &"F".repeat(64)] {
                let mut wrong = original.clone();
                *wrong.last_mut().unwrap() = invalid.into();
                assert!(parse_operator_action(wrong).is_err());
            }
            let mut duplicate = original.clone();
            duplicate.extend(["--expected-receipt-sha256".into(), receipt.clone()]);
            assert!(parse_operator_action(duplicate).is_err());
            let mut foreign_mode = original;
            foreign_mode[2] = foreign_mode[2].replace("completed", "failed");
            assert!(parse_operator_action(foreign_mode).is_err());
        }
    }

    #[test]
    fn completed_handoff_cli_requires_frozen_receipt_and_explicit_retirement_evidence() {
        let id = "a".repeat(32);
        let receipt = "b".repeat(64);
        let evidence = "c".repeat(64);
        let inspect = vec![
            "operator",
            "release-pair",
            "inspect-completed-handoff",
            "--transaction-id",
            &id,
            "--expected-receipt-sha256",
            &receipt,
        ];
        let retire = vec![
            "operator",
            "release-pair",
            "retire-completed-handoff",
            "--transaction-id",
            &id,
            "--expected-receipt-sha256",
            &receipt,
            "--expected-evidence-sha256",
            &evidence,
        ];
        let strings = |values: &[&str]| values.iter().map(|v| (*v).to_string()).collect::<Vec<_>>();
        assert!(matches!(
            parse_operator_action(strings(&inspect)),
            Ok(Some(OperatorAction::ReleasePair(
                ReleasePairOperatorAction::InspectCompletedHandoff { .. }
            )))
        ));
        assert!(matches!(
            parse_operator_action(strings(&retire)),
            Ok(Some(OperatorAction::ReleasePair(
                ReleasePairOperatorAction::RetireCompletedHandoff { .. }
            )))
        ));
        for original in [inspect, retire] {
            let mut extra = strings(&original);
            extra.push("--force".into());
            assert!(parse_operator_action(extra).is_err());
            for index in [4, 6] {
                let mut bad = strings(&original);
                bad[index] = "../foreign".into();
                assert!(parse_operator_action(bad).is_err());
            }
            let mut missing = strings(&original);
            missing.pop();
            assert!(parse_operator_action(missing).is_err());
        }
    }

    #[test]
    fn installed_backend_cli_has_only_a_finite_run_action() {
        let args = |values: &[&str]| values.iter().map(|v| (*v).to_owned()).collect::<Vec<_>>();
        for budget in ["1", "180"] {
            assert!(matches!(
                parse_operator_action(args(&[
                    "operator",
                    "installed-backend",
                    "run",
                    "--max-runtime-seconds",
                    budget
                ])),
                Ok(Some(OperatorAction::InstalledBackend { .. }))
            ));
        }
        for budget in ["0", "181", "forever", "-1"] {
            assert!(
                parse_operator_action(args(&[
                    "operator",
                    "installed-backend",
                    "run",
                    "--max-runtime-seconds",
                    budget
                ]))
                .is_err()
            );
        }
        for values in [
            vec!["operator", "installed-backend", "run"],
            vec!["operator", "installed-backend", "start"],
            vec![
                "operator",
                "installed-backend",
                "run",
                "--max-runtime-seconds",
                "60",
                "--helper",
                "anything",
            ],
        ] {
            assert!(parse_operator_action(args(&values)).is_err());
        }
    }

    #[test]
    fn installed_central_cli_dispatches_only_the_closed_control_scope_command() {
        let args = [
            "operator",
            "installed-backend",
            "run-central",
            "--control-workspace",
            "C:/approved-control",
            "--mcp-path",
            "/existing-route/mcp",
            "--max-runtime-seconds",
            "180",
        ]
        .map(String::from)
        .to_vec();
        assert!(matches!(
            parse_operator_action(args.clone()),
            Ok(Some(OperatorAction::InstalledCentral(
                installed_backend::CentralOptions {
                    maximum_seconds: 180,
                    ..
                }
            )))
        ));
        let mut extra = args.clone();
        extra.push("--force".into());
        assert!(parse_operator_action(extra).is_err());
        let mut changed = args;
        changed[6] = "https://other.invalid/mcp".into();
        assert!(parse_operator_action(changed).is_err());
    }

    #[test]
    fn installed_project_cli_is_closed_and_requires_exact_scope() {
        let mut args = vec![
            "operator",
            "installed-backend",
            "run-project",
            "--control-workspace",
            "C:/control",
            "--project-id",
            "alpha",
            "--project-target-generation",
            "1",
            "--project-target-sha256",
            "",
            "--max-runtime-seconds",
            "180",
        ]
        .into_iter()
        .map(String::from)
        .collect::<Vec<_>>();
        args[10] = "a".repeat(64);
        assert!(matches!(
            parse_operator_action(args.clone()),
            Ok(Some(OperatorAction::InstalledProject(_)))
        ));
        for (index, value) in [
            (4, "relative"),
            (6, "../other"),
            (8, "0"),
            (10, "ABC"),
            (12, "181"),
        ] {
            let mut changed = args.clone();
            changed[index] = value.into();
            assert!(parse_operator_action(changed).is_err());
        }
        for extra in ["--project-task-contract", "--executable", "--force"] {
            let mut changed = args.clone();
            changed.push(extra.into());
            assert!(parse_operator_action(changed).is_err());
        }
    }

    #[test]
    fn release_pair_stopped_cli_is_explicit_and_does_not_change_other_prepare_commands() {
        let args = |values: &[&str]| values.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let digest = "a".repeat(64);
        assert!(matches!(
            parse_operator_action(args(&[
                "operator",
                "release-pair",
                "prepare-stopped",
                "--review-record-id",
                "review-1",
                "--build-path",
                "build/catdesk.exe",
                "--expected-sha256",
                &digest
            ])),
            Ok(Some(OperatorAction::ReleasePair(
                ReleasePairOperatorAction::PrepareStopped { .. }
            )))
        ));
        for action in ["confirm-stopped", "resume-stopped", "rollback-stopped"] {
            let flag = if action == "confirm-stopped" {
                "--confirmation-token"
            } else {
                "--transaction-id"
            };
            assert!(
                parse_operator_action(args(&[
                    "operator",
                    "release-pair",
                    action,
                    flag,
                    &"a".repeat(32)
                ]))
                .is_ok()
            );
            assert!(
                parse_operator_action(args(&[
                    "operator",
                    "release-pair",
                    action,
                    "--outside-job-override",
                    "yes"
                ]))
                .is_err()
            );
        }
        assert!(
            parse_operator_action(args(&[
                "operator",
                "web-dev-runtime",
                "prepare-stopped",
                "--package",
                "x",
                "--python-runtime",
                "y"
            ]))
            .is_err()
        );
        assert!(
            parse_operator_action(args(&[
                "operator",
                "release-pair",
                "result-stopped",
                "--workspace",
                "other"
            ]))
            .is_err()
        );
    }

    #[test]
    fn web_development_requires_explicit_fixed_actions() {
        let parsed = parse_operator_action(
            [
                "operator",
                "web-dev-runtime",
                "prepare",
                "--package",
                "C:/dev/package",
                "--python-runtime",
                "C:/dev/python",
            ]
            .map(str::to_string),
        )
        .expect("parse prepare");
        assert!(matches!(
            parsed,
            Some(OperatorAction::WebDevelopment(
                WebDevelopmentAction::Prepare { .. }
            ))
        ));
        assert!(matches!(
            parse_operator_action(
                ["operator", "web-dev-runtime", "update-package", "--package", "C:/dev/new-package"]
                    .map(str::to_string)
            ),
            Ok(Some(OperatorAction::WebDevelopment(
                WebDevelopmentAction::UpdatePackage { package }
            ))) if package == Path::new("C:/dev/new-package")
        ));
        for invalid in [
            vec!["operator", "web-dev-runtime", "update-package"],
            vec![
                "operator",
                "web-dev-runtime",
                "update-package",
                "--package",
                "",
            ],
            vec![
                "operator",
                "web-dev-runtime",
                "update-package",
                "--package",
                "C:/dev/package",
                "--root",
                "C:/production",
            ],
            vec![
                "operator",
                "web-dev-runtime",
                "update-package",
                "--python-runtime",
                "C:/dev/python",
            ],
        ] {
            assert!(parse_operator_action(invalid.into_iter().map(str::to_string)).is_err());
        }
        assert!(matches!(
            parse_operator_action(
                ["operator", "web-dev-runtime", "recover-package"].map(str::to_string)
            ),
            Ok(Some(OperatorAction::WebDevelopment(
                WebDevelopmentAction::RecoverPackage
            )))
        ));
        for action in ["status", "start", "stop", "run", "recover-package"] {
            assert!(
                parse_operator_action(["operator", "web-dev-runtime", action].map(str::to_string))
                    .expect("fixed action")
                    .is_some()
            );
            assert!(
                parse_operator_action(
                    [
                        "operator",
                        "web-dev-runtime",
                        action,
                        "--root",
                        "C:/production"
                    ]
                    .map(str::to_string)
                )
                .is_err()
            );
        }
        for value in ["1", "900"] {
            assert!(matches!(
                parse_operator_action(
                    [
                        "operator",
                        "web-dev-runtime",
                        "run",
                        "--max-runtime-seconds",
                        value
                    ]
                    .map(str::to_string)
                )
                .unwrap(),
                Some(OperatorAction::WebDevelopment(
                    WebDevelopmentAction::RunBounded { .. }
                ))
            ));
        }
        for value in ["0", "901", "-1", "abc", "18446744073709551616"] {
            assert!(
                parse_operator_action(
                    [
                        "operator",
                        "web-dev-runtime",
                        "run",
                        "--max-runtime-seconds",
                        value
                    ]
                    .map(str::to_string)
                )
                .is_err()
            );
        }
        for action in ["install", "resume", "publish-reviewed-install"] {
            assert!(
                parse_operator_action(["operator", "web-dev-runtime", action].map(str::to_string))
                    .is_err()
            );
        }
        assert!(
            parse_operator_action(
                [
                    "operator",
                    "web-dev-runtime",
                    "prepare",
                    "--package",
                    "",
                    "--python-runtime",
                    "C:/python"
                ]
                .map(str::to_string)
            )
            .is_err()
        );
        assert!(matches!(
            parse_operator_action(
                ["operator", "web-dev-runtime", "login", "--project-id", "alpha"]
                    .map(str::to_string)
            ),
            Ok(Some(OperatorAction::WebDevelopment(
                WebDevelopmentAction::Login { project_id, initial_intent_id: None }
            ))) if project_id == "alpha"
        ));
        assert!(matches!(
            parse_operator_action(
                ["operator", "web-dev-runtime", "retry", "--project-id", "alpha", "--event-id", "dev-alpha-1"]
                    .map(str::to_string)
            ),
            Ok(Some(OperatorAction::WebDevelopment(
                WebDevelopmentAction::Retry { project_id, event_id }
            ))) if project_id == "alpha" && event_id == "dev-alpha-1"
        ));
        for invalid in [
            vec![
                "operator",
                "web-dev-runtime",
                "retry",
                "--project-id",
                "alpha",
            ],
            vec![
                "operator",
                "web-dev-runtime",
                "retry",
                "--project-id",
                "alpha",
                "--event-id",
                "ordinary-1",
            ],
            vec![
                "operator",
                "web-dev-runtime",
                "retry",
                "--project-id",
                "../alpha",
                "--event-id",
                "dev-alpha",
            ],
            vec![
                "operator",
                "web-dev-runtime",
                "retry",
                "--project-id",
                "alpha",
                "--event-id",
                "dev-one",
                "--event-id",
                "dev-two",
            ],
            vec![
                "operator",
                "web-dev-runtime",
                "retry",
                "--project-id",
                "alpha",
                "--conversation-url",
                "https://chatgpt.com/c/other",
            ],
        ] {
            assert!(parse_operator_action(invalid.into_iter().map(str::to_string)).is_err());
        }
        for invalid in [
            vec!["operator", "web-dev-runtime", "login"],
            vec![
                "operator",
                "web-dev-runtime",
                "login",
                "--project-id",
                "../alpha",
            ],
            vec![
                "operator",
                "web-dev-runtime",
                "login",
                "--conversation-url",
                "https://chatgpt.com/c/other",
            ],
            vec![
                "operator",
                "web-dev-runtime",
                "login",
                "--project-id",
                "alpha",
                "--root",
                "C:/installed",
            ],
            vec![
                "operator",
                "web-dev-runtime",
                "login",
                "--project-id",
                "alpha",
                "--project-id",
                "beta",
            ],
        ] {
            assert!(parse_operator_action(invalid.into_iter().map(str::to_string)).is_err());
        }
    }

    #[test]
    fn web_development_paused_run_requires_one_bounded_fixed_action() {
        for value in ["1", "180"] {
            assert!(
                matches!(parse_operator_action(["operator","web-dev-runtime","run-paused","--max-runtime-seconds",value].map(str::to_string)).unwrap(),
                Some(OperatorAction::WebDevelopment(WebDevelopmentAction::RunPausedBounded {maximum_seconds})) if maximum_seconds == value.parse::<u64>().unwrap())
            );
        }
        for values in [
            vec!["operator", "web-dev-runtime", "run-paused"],
            vec![
                "operator",
                "web-dev-runtime",
                "run-paused",
                "--max-runtime-seconds",
            ],
            vec![
                "operator",
                "web-dev-runtime",
                "run-paused",
                "--root",
                "C:/other",
            ],
            vec![
                "operator",
                "web-dev-runtime",
                "run-paused",
                "--max-runtime-seconds",
                "10",
                "--root",
                "C:/other",
            ],
            vec![
                "operator",
                "web-dev-runtime",
                "run-paused",
                "--max-runtime-seconds",
                "0",
            ],
            vec![
                "operator",
                "web-dev-runtime",
                "run-paused",
                "--max-runtime-seconds",
                "181",
            ],
            vec![
                "operator",
                "web-dev-runtime",
                "run-paused",
                "--max-runtime-seconds",
                "-1",
            ],
            vec![
                "operator",
                "web-dev-runtime",
                "run-paused",
                "--max-runtime-seconds",
                "18446744073709551616",
            ],
            vec![
                "operator",
                "web-dev-runtime",
                "run-paused",
                "--max-runtime-seconds",
                "abc",
            ],
        ] {
            assert!(parse_operator_action(values.into_iter().map(str::to_owned)).is_err());
        }
    }

    #[test]
    fn web_development_verification_requires_one_explicit_local_input() {
        assert_eq!(
            parse_operator_action(
                [
                    "operator",
                    "web-dev-runtime",
                    "record-verification",
                    "--input-file",
                    "evidence.json"
                ]
                .map(str::to_string)
            ),
            Ok(Some(OperatorAction::WebDevelopment(
                WebDevelopmentAction::RecordVerification {
                    input_file: PathBuf::from("evidence.json"),
                }
            )))
        );
        for invalid in [
            vec!["operator", "web-dev-runtime", "record-verification"],
            vec![
                "operator",
                "web-dev-runtime",
                "record-verification",
                "--input-file",
                "",
            ],
            vec![
                "operator",
                "web-dev-runtime",
                "record-verification",
                "--input-file",
                "bad\nfile",
            ],
            vec![
                "operator",
                "web-dev-runtime",
                "record-verification",
                "--workspace",
                "other",
            ],
            vec![
                "operator",
                "web-dev-runtime",
                "record-verification",
                "--input-file",
                "evidence.json",
                "--force",
            ],
        ] {
            assert!(parse_operator_action(invalid.into_iter().map(str::to_string)).is_err());
        }
    }

    #[test]
    fn development_project_backend_cli_preserves_fixed_scope() {
        let args = [
            "operator",
            "web-dev-runtime",
            "run-project-backend",
            "--project-id",
            "alpha",
            "--project-target-generation",
            "7",
            "--project-target-sha256",
            &"a".repeat(64),
            "--max-runtime-seconds",
            "9",
        ]
        .map(str::to_string);
        let action = parse_operator_action(args).unwrap().unwrap();
        let OperatorAction::WebDevelopment(WebDevelopmentAction::RunProjectBackend(options)) =
            action
        else {
            panic!("wrong action");
        };
        assert_eq!(options.selection.project_id, "alpha");
        assert_eq!(options.selection.target_generation, 7);
        assert!(options.assignment.is_none());
        assert_eq!(options.maximum_seconds, 9);
    }

    #[test]
    fn development_backend_has_only_fixed_bounded_startup_options() {
        assert_eq!(
            parse_operator_action(
                ["operator", "web-dev-runtime", "run-backend"].map(str::to_string)
            ),
            Ok(Some(OperatorAction::WebDevelopment(
                WebDevelopmentAction::RunBackend {
                    maximum_seconds: 180
                }
            )))
        );
        for (budget, expected) in [("1", 1), ("900", 900)] {
            assert_eq!(
                parse_operator_action(
                    [
                        "operator",
                        "web-dev-runtime",
                        "run-backend",
                        "--max-runtime-seconds",
                        budget
                    ]
                    .map(str::to_string)
                ),
                Ok(Some(OperatorAction::WebDevelopment(
                    WebDevelopmentAction::RunBackend {
                        maximum_seconds: expected
                    }
                )))
            );
        }
        for args in [
            vec![
                "operator",
                "web-dev-runtime",
                "run-backend",
                "--max-runtime-seconds",
                "0",
            ],
            vec![
                "operator",
                "web-dev-runtime",
                "run-backend",
                "--max-runtime-seconds",
                "901",
            ],
            vec![
                "operator",
                "web-dev-runtime",
                "run-backend",
                "--max-runtime-seconds",
                "unbounded",
            ],
            vec![
                "operator",
                "web-dev-runtime",
                "run-backend",
                "--port",
                "3200",
            ],
            vec![
                "operator",
                "web-dev-runtime",
                "run-backend",
                "--workspace",
                "other",
            ],
            vec![
                "operator",
                "web-dev-runtime",
                "run-backend",
                "--auth-token",
                "caller-token",
            ],
            vec![
                "operator",
                "web-dev-runtime",
                "run-backend",
                "--max-runtime-seconds",
                "1",
                "--web-auto",
            ],
        ] {
            assert!(parse_operator_action(args.into_iter().map(str::to_string)).is_err());
        }
    }

    #[test]
    fn approved_review_observation_cli_requires_frozen_workflow_and_turn_without_overrides() {
        let valid = [
            "operator",
            "web-dev-runtime",
            "inspect-review-request",
            "--workflow-intent",
            "review-workflow-intent.private.json",
            "--expected-workflow-sha256",
            &"a".repeat(64),
            "--turn",
            "1",
        ]
        .into_iter()
        .map(str::to_string)
        .collect::<Vec<_>>();
        assert!(parse_operator_action(valid.clone()).is_ok());
        let mut preflight = valid.clone();
        preflight.push("--preflight".into());
        assert!(matches!(
            parse_operator_action(preflight),
            Ok(Some(OperatorAction::WebDevelopment(
                WebDevelopmentAction::InspectReviewRequest {
                    preflight_only: true,
                    ..
                }
            )))
        ));
        for turn in ["0", "9", "-1", "1.0"] {
            let mut changed = valid.clone();
            changed[8] = turn.into();
            assert!(parse_operator_action(changed).is_err());
        }
        for flag in ["--url", "--profile", "--send", "--approve", "--claim"] {
            let mut changed = valid.clone();
            changed.extend([flag.into(), "override".into()]);
            assert!(parse_operator_action(changed).is_err());
        }
        let mut changed = valid;
        changed[6] = "0".repeat(63);
        assert!(parse_operator_action(changed).is_err());
    }

    #[test]
    fn web_development_inspect_readiness_requires_only_registered_project() {
        let valid = [
            "operator",
            "web-dev-runtime",
            "inspect-readiness",
            "--project-id",
            "alpha",
        ];
        assert!(parse_operator_action(valid.into_iter().map(str::to_string)).is_ok());
        let mut observation = valid.into_iter().map(str::to_string).collect::<Vec<_>>();
        observation.extend([
            "--frozen-observation-file".into(),
            "original.frozen.txt".into(),
            "--expected-request-sha256".into(),
            "a".repeat(64),
        ]);
        assert!(matches!(
            parse_operator_action(observation.clone()),
            Ok(Some(OperatorAction::WebDevelopment(
                WebDevelopmentAction::InspectReadiness {
                    frozen_request: Some(_),
                    ..
                }
            )))
        ));
        for hash in ["".into(), "A".repeat(64), "a".repeat(63)] {
            let mut changed = observation.clone();
            changed[8] = hash;
            assert!(parse_operator_action(changed).is_err());
        }
        observation.extend(["--url".into(), "https://chatgpt.com/c/other".into()]);
        assert!(parse_operator_action(observation).is_err());
        for flag in ["--profile", "--url", "--message", "--seconds", "--send"] {
            let mut args = valid.into_iter().map(str::to_string).collect::<Vec<_>>();
            args.extend([flag.into(), "override".into()]);
            assert!(parse_operator_action(args).is_err());
        }
    }

    #[test]
    fn web_development_root_view_reconciliation_requires_two_hashes_for_commit() {
        let mut args = vec![
            "operator".into(),
            "web-dev-runtime".into(),
            "reconcile-root-view".into(),
            "--expected-authority-sha256".into(),
            "a".repeat(64),
        ];
        assert!(matches!(
            parse_operator_action(args.clone()),
            Ok(Some(OperatorAction::WebDevelopment(
                WebDevelopmentAction::ReconcileRootView { execute: false, .. }
            )))
        ));
        args.push("--execute".into());
        assert!(parse_operator_action(args.clone()).is_err());
        args.pop();
        args.extend([
            "--expected-root-view-sha256".into(),
            "b".repeat(64),
            "--execute".into(),
        ]);
        assert!(matches!(
            parse_operator_action(args.clone()),
            Ok(Some(OperatorAction::WebDevelopment(
                WebDevelopmentAction::ReconcileRootView { execute: true, .. }
            )))
        ));
        for flag in ["--force", "--profile", "--url", "--package", "--send"] {
            let mut invalid = args.clone();
            invalid.push(flag.into());
            assert!(parse_operator_action(invalid).is_err());
        }
        args[6] = "A".repeat(64);
        assert!(parse_operator_action(args).is_err());
    }

    #[test]
    fn web_development_login_reconciliation_requires_project_hash_and_explicit_commit() {
        let mut args = [
            "operator",
            "web-dev-runtime",
            "reconcile-login",
            "--project-id",
            "alpha",
            "--expected-marker-sha256",
        ]
        .map(str::to_owned)
        .to_vec();
        args.push("a".repeat(64));
        assert!(matches!(
            parse_operator_action(args.clone()),
            Ok(Some(OperatorAction::WebDevelopment(
                WebDevelopmentAction::ReconcileLogin { execute: false, .. }
            )))
        ));
        args.push("--execute".into());
        assert!(matches!(
            parse_operator_action(args.clone()),
            Ok(Some(OperatorAction::WebDevelopment(
                WebDevelopmentAction::ReconcileLogin { execute: true, .. }
            )))
        ));
        for flag in ["--force", "--url", "--profile", "--send"] {
            let mut invalid = args[..7].to_vec();
            invalid.push(flag.into());
            assert!(parse_operator_action(invalid).is_err());
        }
        for hash in ["a".repeat(63), "A".repeat(64), "z".repeat(64)] {
            let mut invalid = args[..7].to_vec();
            invalid[6] = hash;
            assert!(parse_operator_action(invalid).is_err());
        }
    }

    #[test]
    fn initial_home_readiness_cli_requires_explicit_project_intent_and_refuses_extra_modes() {
        let mut args = [
            "operator",
            "web-dev-runtime",
            "inspect-readiness",
            "--project-id",
            "alpha",
            "--initial-intent-id",
            "first",
        ]
        .map(str::to_string)
        .to_vec();
        assert!(
            matches!(parse_operator_action(args.clone()), Ok(Some(OperatorAction::WebDevelopment(
            WebDevelopmentAction::InspectReadiness { project_id, initial_intent_id: Some(intent), frozen_request:None }
        ))) if project_id=="alpha" && intent=="first")
        );
        for extra in [
            "--send",
            "--url",
            "--profile",
            "--inspect-app-menu",
            "--frozen-observation-file",
        ] {
            let mut extended = args.clone();
            extended.push(extra.into());
            assert!(parse_operator_action(extended).is_err());
        }
        args[6] = "../other".into();
        assert!(parse_operator_action(args).is_err());
    }

    #[test]
    fn initial_login_arguments_require_project_intent_and_fixed_destination() {
        let login = [
            "operator",
            "web-dev-runtime",
            "login",
            "--project-id",
            "alpha",
        ];
        let args = |suffix: &[&str]| {
            login
                .iter()
                .chain(suffix)
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
        };
        assert!(
            matches!(parse_operator_action(args(&["--initial-intent-id", "first"])),
            Ok(Some(OperatorAction::WebDevelopment(WebDevelopmentAction::Login {
                project_id, initial_intent_id: Some(intent) }))) if project_id == "alpha" && intent == "first")
        );
        for suffix in [
            vec!["--initial-intent-id"],
            vec!["--initial-intent-id", "../first"],
            vec!["--url", "https://chatgpt.com/"],
            vec!["--initial-intent-id", "first", "--send"],
        ] {
            assert!(parse_operator_action(args(&suffix)).is_err());
        }
        let hash = "a".repeat(64);
        let base = [
            "operator",
            "web-dev-runtime",
            "reconcile-login",
            "--project-id",
            "alpha",
            "--expected-marker-sha256",
            &hash,
            "--initial-intent-id",
            "first",
        ]
        .map(str::to_string)
        .to_vec();
        let mut execute = base.clone();
        execute.push("--execute".into());
        for (args, committed) in [(base, false), (execute, true)] {
            assert!(matches!(parse_operator_action(args),
                Ok(Some(OperatorAction::WebDevelopment(WebDevelopmentAction::ReconcileLogin {
                    initial_intent_id: Some(intent), execute, .. }))) if intent == "first" && execute == committed));
        }
    }

    #[test]
    fn web_development_login_requires_prepared_root_before_any_browser_action() {
        let workspace =
            std::env::temp_dir().join(format!("catdesk-login-unprepared-{}", Uuid::new_v4()));
        fs::create_dir(&workspace).unwrap();
        assert_eq!(
            login_web_development(&workspace, "alpha", None).unwrap_err(),
            "DEV_RUNTIME_NOT_PREPARED"
        );
        assert_eq!(
            inspect_web_development_readiness(&workspace, "alpha", None, None).unwrap_err(),
            "DEV_RUNTIME_NOT_PREPARED"
        );
        fs::remove_dir(workspace).unwrap();
    }

    #[test]
    fn web_development_retry_only_reclaims_exact_pre_submit_project_event() {
        use catdesk_wake::{
            protocol::Target,
            store::{Phase, Store},
        };
        let root = std::env::temp_dir().join(format!("catdesk-dev-retry-{}", Uuid::new_v4()));
        let store = Store::open(&root).unwrap();
        store.initialize().unwrap();
        let alpha = store
            .set_target("alpha", 0, "https://chatgpt.com/c/dev-alpha")
            .unwrap();
        let beta = store
            .set_target("beta", 0, "https://chatgpt.com/c/dev-beta")
            .unwrap();
        let lease = store.host_lock().unwrap();
        for (project, id) in [("alpha", "dev-alpha-1"), ("beta", "dev-beta-1")] {
            let target = if project == "alpha" { &alpha } else { &beta };
            let message = format!(
                "DEVELOPMENT CONTROLLED WORK — project {project} — event {id}. Isolated fixture."
            );
            let event = store
                .produce_expected(id, project, "test", &message, target)
                .unwrap();
            store.claim(&event, &lease).unwrap();
            store
                .transition(
                    id,
                    lease.owner(),
                    Phase::Attention,
                    None,
                    Some("READINESS_ATTENTION".into()),
                )
                .unwrap();
        }
        drop(lease);
        assert_eq!(
            retry_pre_submit_checked(&store, "alpha", "dev-beta-1", &alpha).unwrap_err(),
            "DEV_RETRY_EVENT_PROJECT_MISMATCH"
        );
        assert_eq!(
            retry_pre_submit_checked(
                &store,
                "alpha",
                "dev-alpha-1",
                &Target::new(1, "https://chatgpt.com/c/wrong".into()).unwrap()
            )
            .unwrap_err(),
            "DEV_RETRY_TARGET_MISMATCH"
        );
        assert_eq!(
            store.delivery("dev-alpha-1").unwrap().unwrap().phase,
            Phase::Attention
        );
        assert_eq!(
            store.delivery("dev-beta-1").unwrap().unwrap().phase,
            Phase::Attention
        );
        retry_pre_submit_checked(&store, "alpha", "dev-alpha-1", &alpha).unwrap();
        assert_eq!(
            store.delivery("dev-alpha-1").unwrap().unwrap().phase,
            Phase::Claimed
        );
        assert_eq!(
            store.delivery("dev-beta-1").unwrap().unwrap().phase,
            Phase::Attention
        );
        assert_eq!(
            retry_pre_submit_checked(&store, "alpha", "dev-alpha-1", &alpha).unwrap_err(),
            "SUBMISSION_RETRY_REFUSED"
        );
        assert_eq!(
            retry_pre_submit_checked(&store, "beta", "ordinary-1", &beta).unwrap_err(),
            "DEV_RETRY_EVENT_INVALID"
        );
        let canonical = root.canonicalize().unwrap();
        assert_eq!(
            canonical.parent(),
            Some(std::env::temp_dir().canonicalize().unwrap().as_path())
        );
        assert!(
            canonical
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("catdesk-dev-retry-")
        );
        fs::remove_dir_all(canonical).unwrap();
    }

    fn repair_fixture(label: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("catdesk-operator-{label}-{}", Uuid::new_v4()));
        fs::create_dir_all(root.join("scripts")).expect("fixture scripts");
        fs::write(
            root.join("scripts")
                .join("repair_wake_bridge_environment.ps1"),
            "Write-Output WAKE_BRIDGE_ENV_REPAIRED\n",
        )
        .expect("fixture repair script");
        root
    }

    #[cfg(windows)]
    #[test]
    fn reviewed_promotion_local_backend_profile_changes_only_fixed_switch() {
        let root = repair_fixture("promotion-backend-profile");
        fs::write(
            root.join("scripts/promote-reviewed-catdesk-build.ps1"),
            "# fixture",
        )
        .unwrap();
        let candidate = root.join("candidate.exe");
        fs::write(&candidate, b"inert candidate").unwrap();
        let legacy =
            reviewed_promotion_invocation(&root, &candidate, &"a".repeat(32), &"b".repeat(32))
                .unwrap();
        let local = reviewed_promotion_invocation_with_profile(
            &root,
            &candidate,
            &"a".repeat(32),
            &"b".repeat(32),
            true,
        )
        .unwrap();
        assert_eq!(legacy.program, local.program);
        assert_eq!(legacy.workspace, local.workspace);
        assert_eq!(&local.args[..local.args.len() - 1], legacy.args.as_slice());
        assert_eq!(local.args.last().unwrap(), "-BackendOnly");
        assert!(!legacy.args.iter().any(|arg| arg == "-BackendOnly"));
        fs::remove_dir_all(root).unwrap();
    }

    fn trusted_powershell_fixture(label: &str) -> (PathBuf, PathBuf, PathBuf) {
        let base =
            std::env::temp_dir().join(format!("catdesk-powershell-{label}-{}", Uuid::new_v4()));
        let system_root = base.join("SystemRoot");
        let workspace = base.join("workspace");
        let executable = system_root
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe");
        fs::create_dir_all(executable.parent().expect("PowerShell parent")).expect("system root");
        fs::create_dir_all(&workspace).expect("workspace");
        fs::write(&executable, b"fixture PowerShell").expect("PowerShell fixture");
        (system_root, workspace, executable)
    }

    #[test]
    fn parser_accepts_only_closed_operator_actions() {
        assert!(matches!(
            parse_operator_action(
                [
                    "codex",
                    "status",
                    "--project-id",
                    "catdesk",
                    "--workspace",
                    "C:/work/catdesk",
                ]
                .map(str::to_string)
            ),
            Ok(Some(OperatorAction::Codex(
                crate::operator_codex_cli::OperatorCodexAction::Status(_)
            )))
        ));
        assert_eq!(
            parse_operator_action(
                ["operator", "repair-wake-bridge-environment"].map(str::to_string)
            ),
            Ok(Some(OperatorAction::RepairWakeBridgeEnvironment))
        );
        let action = parse_operator_action(
            [
                "operator",
                "project",
                "thread-adoption",
                "confirm",
                "--confirmation-token",
                "adopt-0123456789abcdef0123456789abcdef",
                "--candidate-handle",
                "candidate-0123456789abcdef0123456789abcdef",
            ]
            .map(str::to_string),
        )
        .expect("parse")
        .expect("action");
        assert!(matches!(
            action,
            OperatorAction::ProjectControl {
                operation: "autonomy_project_thread_adoption_confirm",
                ..
            }
        ));
        let rotation = parse_operator_action(
            [
                "operator",
                "project",
                "thread-rotation",
                "preflight",
                "--project-id",
                "catdesk",
                "--workspace",
                "C:/work/catdesk",
            ]
            .map(str::to_string),
        )
        .expect("parse rotation")
        .expect("rotation action");
        assert!(matches!(
            rotation,
            OperatorAction::ProjectControl {
                operation: "autonomy_project_thread_rotation_preflight",
                ..
            }
        ));
        assert_eq!(
            parse_operator_action(
                [
                    "operator",
                    "wake-target",
                    "set",
                    "--conversation-url",
                    "https://chatgpt.com/c/current-thread",
                    "--expected-current-target-sha256",
                    &"a".repeat(64),
                ]
                .map(str::to_string)
            ),
            Ok(Some(OperatorAction::SetWakeTarget {
                conversation_url: "https://chatgpt.com/c/current-thread".into(),
                expected_current_target_sha256: Some("a".repeat(64)),
            }))
        );
        assert_eq!(
            parse_operator_action(["operator", "core-acceptance", "preflight"].map(str::to_string)),
            Ok(Some(OperatorAction::CoreHostAcceptancePreflight))
        );
        assert_eq!(
            parse_operator_action(
                [
                    "operator",
                    "reviewed-build",
                    "prepare",
                    "--review-record-id",
                    "review-record-0123456789abcdef",
                ]
                .map(str::to_string)
            ),
            Ok(Some(OperatorAction::ReviewedBuild(
                ReviewedBuildOperatorAction::Prepare {
                    review_record_id: "review-record-0123456789abcdef".into(),
                }
            )))
        );
        assert_eq!(
            parse_operator_action(
                [
                    "operator",
                    "reviewed-build",
                    "confirm",
                    "--confirmation-token",
                    "0123456789abcdef0123456789abcdef",
                ]
                .map(str::to_string)
            ),
            Ok(Some(OperatorAction::ReviewedBuild(
                ReviewedBuildOperatorAction::Confirm {
                    confirmation_token: "0123456789abcdef0123456789abcdef".into(),
                }
            )))
        );
        assert_eq!(
            parse_operator_action(["operator", "reviewed-build", "result"].map(str::to_string)),
            Ok(Some(OperatorAction::ReviewedBuild(
                ReviewedBuildOperatorAction::Result
            )))
        );
        for invalid in [
            vec!["operator", "repair-wake-bridge-environment", "extra"],
            vec!["operator", "wake-target", "set"],
            vec![
                "operator",
                "wake-target",
                "set",
                "--conversation-url",
                "x",
                "--conversation-url",
                "y",
            ],
            vec!["operator", "wake-target", "set", "--workspace", "x"],
            vec![
                "operator",
                "project",
                "registration",
                "preflight",
                "--workspace",
                "x",
            ],
            vec!["operator", "project", "shell", "run", "--command", "whoami"],
            vec!["operator", "core-acceptance"],
            vec![
                "operator",
                "core-acceptance",
                "preflight",
                "--workspace",
                "x",
            ],
            vec!["operator", "core-acceptance", "activate"],
            vec!["operator", "reviewed-build", "prepare"],
            vec![
                "operator",
                "reviewed-build",
                "prepare",
                "--build-path",
                "target/release/catdesk.exe",
            ],
            vec![
                "operator",
                "reviewed-build",
                "prepare",
                "--review-record-id",
                "record;whoami",
            ],
            vec![
                "operator",
                "reviewed-build",
                "prepare",
                "--review-record-id",
                "..",
            ],
            vec![
                "operator",
                "reviewed-build",
                "prepare",
                "--review-record-id",
                "review-record",
                "--environment",
                "X=1",
            ],
            vec![
                "operator",
                "reviewed-build",
                "confirm",
                "--confirmation-token",
                "token",
                "--expected-sha256",
                "0",
            ],
            vec![
                "operator",
                "reviewed-build",
                "result",
                "--project-id",
                "catdesk",
            ],
        ] {
            assert!(parse_operator_action(invalid.into_iter().map(str::to_string)).is_err());
        }
        assert_eq!(
            parse_operator_action(["--native-daemon"].map(str::to_string)),
            Ok(None)
        );
    }

    #[test]
    fn routine_promote_operator_only_accepts_an_exact_artifact_hash() {
        let digest = "Ab".repeat(32);
        assert_eq!(
            parse_operator_action(["operator", "promote", &digest].map(str::to_string)),
            Ok(Some(OperatorAction::PromoteReviewedBackend {
                candidate_sha256: digest.to_ascii_lowercase(),
            }))
        );
        assert_eq!(
            parse_operator_action(["operator", "promote-resolve", &digest].map(str::to_string)),
            Ok(Some(OperatorAction::ResolveReviewedBackendPromotion {
                candidate_sha256: digest.to_ascii_lowercase(),
            }))
        );
        for args in [
            vec!["operator", "promote"],
            vec![
                "operator",
                "promote",
                "56aa9912fe790bc50084329aa4932b02c0bbfc4e",
            ],
            vec!["operator", "promote", "./target/release/catdesk.exe"],
            vec!["operator", "promote", &digest, "--force"],
            vec!["operator", "promote-resolve", &digest, "--workspace"],
            vec!["operator", "promote-result"],
            vec!["operator", "promote-result", "./target/release/catdesk.exe"],
            vec!["operator", "promote-result", &digest, "--workspace"],
        ] {
            assert!(parse_operator_action(args.into_iter().map(str::to_string)).is_err());
        }
    }

    #[test]
    fn reviewed_build_bridge_constructs_only_fixed_supervisor_requests() {
        let prepare = reviewed_build_request(&ReviewedBuildOperatorAction::Prepare {
            review_record_id: "review-record-0123456789abcdef".into(),
        });
        assert_eq!(
            prepare,
            serde_json::json!({"action":"PREFLIGHT","recordId":"review-record-0123456789abcdef"})
        );
        let confirm = reviewed_build_request(&ReviewedBuildOperatorAction::Confirm {
            confirmation_token: "0123456789abcdef0123456789abcdef".into(),
        });
        assert_eq!(
            confirm,
            serde_json::json!({"action":"CONFIRM","confirmationToken":"0123456789abcdef0123456789abcdef"})
        );
        assert_eq!(
            reviewed_build_request(&ReviewedBuildOperatorAction::Result),
            serde_json::json!({"action":"RESULT"})
        );
        for request in [
            prepare,
            confirm,
            reviewed_build_request(&ReviewedBuildOperatorAction::Result),
        ] {
            let object = request.as_object().expect("fixed request object");
            assert!(object.len() <= 2);
            assert!(!object.keys().any(|key| matches!(
                key.as_str(),
                "buildPath"
                    | "workspace"
                    | "sourcePath"
                    | "toolPath"
                    | "expectedSha256"
                    | "environment"
                    | "command"
                    | "projectId"
            )));
        }
    }

    #[test]
    fn repair_invocation_is_fixed_noninteractive_and_rejects_unsafe_path_shapes() {
        let root = repair_fixture("invocation");
        let invocation = repair_wake_bridge_invocation(&root).expect("fixed invocation");
        assert!(invocation.program.is_absolute());
        assert_eq!(
            invocation.args[..6],
            [
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File"
            ]
        );
        assert_eq!(invocation.args.len(), 7);
        assert!(
            !invocation
                .args
                .iter()
                .any(|value| value.contains("-PythonExecutable"))
        );
        fs::remove_file(
            root.join("scripts")
                .join("repair_wake_bridge_environment.ps1"),
        )
        .expect("remove fixture script");
        assert!(repair_wake_bridge_invocation(&root).is_err());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn trusted_powershell_resolution_is_absolute_and_never_uses_workspace_or_path() {
        let (system_root, workspace, expected) = trusted_powershell_fixture("trusted");
        fs::write(workspace.join("powershell.exe"), b"workspace hijack").expect("hijack fixture");
        let resolved = resolve_trusted_windows_powershell(&system_root, &workspace)
            .expect("trusted system PowerShell");
        assert_eq!(
            resolved,
            command::normalize_windows_verbatim_path(
                expected.canonicalize().expect("canonical expected")
            )
        );
        assert_ne!(resolved, workspace.join("powershell.exe"));
        assert!(resolve_trusted_windows_powershell(&workspace, &workspace).is_err());
        fs::remove_file(&expected).expect("remove trusted fixture");
        assert!(resolve_trusted_windows_powershell(&system_root, &workspace).is_err());
        let _ = fs::remove_dir_all(system_root.parent().expect("fixture base"));
    }

    #[test]
    fn repair_result_requires_clean_exit_and_exact_terminal_marker() {
        let result = |stdout: &str, stderr: &str, success: bool| CommandResult {
            stdout: stdout.into(),
            stderr: stderr.into(),
            success,
            exit_code: success.then_some(0),
            elapsed_ms: 1,
        };
        let success = result("PYTHON3_READY\nWAKE_BRIDGE_ENV_REPAIRED\n", "", true);
        assert!(valid_repair_result(&success));
        for invalid in [
            result("WAKE_BRIDGE_ENV_REPAIRED\n", "", false),
            result("WAKE_BRIDGE_ENV_REPAIRED\n", "error", true),
            result("PYTHON3_READY\n", "", true),
            result(&"x".repeat(64 * 1024 + 1), "", true),
        ] {
            assert!(!valid_repair_result(&invalid));
        }
    }

    #[test]
    fn timeout_tree_termination_always_waits_after_kill() {
        let events = std::cell::RefCell::new(Vec::new());
        terminate_and_wait_tree(
            || {
                events.borrow_mut().push("kill");
                Ok(())
            },
            || {
                events.borrow_mut().push("wait");
                Ok(())
            },
        )
        .expect("tree cleanup");
        assert_eq!(*events.borrow(), ["kill", "wait"]);

        let events = std::cell::RefCell::new(Vec::new());
        assert!(
            terminate_and_wait_tree(
                || {
                    events.borrow_mut().push("kill");
                    Ok(())
                },
                || {
                    events.borrow_mut().push("wait");
                    Err("wait failed".into())
                },
            )
            .is_err()
        );
        assert_eq!(*events.borrow(), ["kill", "wait"]);

        let events = std::cell::RefCell::new(Vec::new());
        assert!(
            terminate_and_wait_tree(
                || {
                    events.borrow_mut().push("kill");
                    Err("kill failed".into())
                },
                || {
                    events.borrow_mut().push("wait");
                    Ok(())
                },
            )
            .is_err()
        );
        assert_eq!(*events.borrow(), ["kill", "wait"]);
    }

    #[test]
    fn bounded_reader_marks_output_overflow_for_attention() {
        let captured = bounded_reader(std::io::Cursor::new(vec![
            b'x';
            MAX_REPAIR_OUTPUT_BYTES + 1
        ]));
        assert!(captured.overflow);
        assert_eq!(captured.text.len(), MAX_REPAIR_OUTPUT_BYTES);
    }

    #[test]
    fn bounded_reader_marks_io_failure_for_attention() {
        struct FailingReader;
        impl Read for FailingReader {
            fn read(&mut self, _buffer: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("fixture read failure"))
            }
        }
        assert!(bounded_reader(FailingReader).read_failed);
    }

    #[tokio::test]
    async fn target_action_delegates_to_w4_without_normal_runtime_setup() {
        let root = std::env::temp_dir().join(format!("catdesk-operator-target-{}", Uuid::new_v4()));
        let wake_root = root.join(".catdesk").join("wake-bridge");
        fs::create_dir_all(&wake_root).expect("wake root");
        fs::write(
            wake_root.join("config.json"),
            serde_json::to_vec(&serde_json::json!({
                "conversation_url": "https://chatgpt.com/c/previous-thread",
                "profile_dir": ".catdesk/wake-bridge/browser-profile"
            }))
            .expect("config"),
        )
        .expect("config write");
        let previous_hash = format!(
            "{:x}",
            sha2::Sha256::digest(b"https://chatgpt.com/c/previous-thread")
        );
        let action = OperatorAction::SetWakeTarget {
            conversation_url: "https://chatgpt.com/c/current-thread".into(),
            expected_current_target_sha256: Some(previous_hash),
        };
        let result = execute_operator_action(action, &root)
            .await
            .expect("delegated target update");
        assert_eq!(result["action"], Value::String("wake_target_set".into()));
        assert!(
            !root
                .join(".catdesk")
                .join("wake-bridge")
                .join("state.json")
                .exists()
        );
        let _ = fs::remove_dir_all(root);
    }
}
