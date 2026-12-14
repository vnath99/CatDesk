//! Local operator controls for independently bound ChatGPT Web projects.
//! A paired target is routing authority, not a browser delivery receipt.

use std::{
    collections::BTreeMap,
    io::Read,
    path::{Path, PathBuf},
};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::delegated::autonomy_projects::AutonomousProjectRegistryStoreV1;
use crate::mcp::{self, DesignatedChatTargetErrorV1};
use crate::web_conversation_context::{
    ContextPressurePolicy, ConversationKey, Observation, VisibleSourceKind, WebContextStore,
};

#[path = "operator_web_auto.rs"]
mod auto;
#[path = "operator_web_observe.rs"]
mod observe;
#[path = "operator_web_receipts.rs"]
mod receipts;
#[path = "operator_web_retirement.rs"]
mod retirement;
#[path = "operator_web_review.rs"]
mod review;
#[path = "operator_web_rollover.rs"]
mod rollover;

pub(crate) fn start_auto_scheduler(state: crate::state::SharedState) {
    auto::start_scheduler(state);
}

pub(crate) fn start_scoped_auto_scheduler(
    state: crate::state::SharedState,
    projects: std::collections::BTreeSet<String>,
) {
    auto::start_scheduler_scoped(state, Some(projects));
}

pub(crate) async fn stop_auto_scheduler(state: crate::state::SharedState) {
    let tasks = {
        let mut app = state.lock().await;
        app.server_running = false;
        app.cancel_web_auto_scheduler()
    };
    join_auto_schedulers(tasks).await;
}

pub(crate) async fn join_auto_schedulers(tasks: Vec<tokio::task::JoinHandle<()>>) {
    for task in tasks {
        let _ = task.await;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WebAction {
    Status,
    BrowserInspect {
        project_id: String,
    },
    BrowserLogin {
        project_id: String,
        preflight_only: bool,
    },
    InitializePrepare {
        project_id: String,
        intent_id: String,
        input_file: PathBuf,
    },
    InitializeExecute {
        project_id: String,
    },
    InitializeStatus {
        project_id: String,
    },
    InitializeRecover {
        project_id: String,
        input_file: PathBuf,
        execute: bool,
    },
    RegisterProject {
        project_id: String,
        workspace: PathBuf,
        git_identity: String,
    },
    RetireProject {
        project_id: String,
        retirement_id: String,
        expected_generation: u64,
        expected_digest: Option<String>,
    },
    ReadTarget {
        project_id: String,
    },
    BindTarget {
        project_id: String,
        conversation_url: String,
        expected_sha256: Option<String>,
        expected_generation: u64,
    },
    ContextStatus {
        project_id: String,
    },
    ContextReceipts {
        project_id: String,
    },
    ContextCapture {
        project_id: String,
    },
    ReviewRead {
        project_id: String,
        event_id: String,
    },
    ReviewInspectResponse {
        project_id: String,
        event_id: String,
    },
    ReviewInspectHistoryResponse {
        project_id: String,
        event_id: String,
    },
    ReviewInspectHistoryTrace {
        project_id: String,
        event_id: String,
    },
    ReviewInspectAppMenu {
        project_id: String,
        event_id: String,
    },
    ReviewInspectTrace {
        project_id: String,
        event_id: String,
    },
    ReviewInspectSubmission {
        project_id: String,
        event_id: String,
    },
    ReviewReconcileSubmission {
        project_id: String,
        event_id: String,
    },
    ReviewReobserve {
        project_id: String,
        event_id: String,
    },
    ReviewReconcile {
        project_id: String,
        event_id: String,
    },
    ReviewDiagnose {
        project_id: String,
        event_id: String,
    },
    ReviewAuthorization {
        project_id: String,
        operation: String,
        input_file: PathBuf,
    },
    ReviewRoutePreflight {
        project_id: String,
        request_id: String,
    },
    WorkRequest {
        project_id: String,
        input_file: PathBuf,
    },
    WorkDeliver {
        project_id: String,
        request_id: String,
    },
    WorkManualWakeDeliverNext {
        project_id: String,
    },
    WorkManualWakeDeliver {
        project_id: String,
        request_id: String,
        call_id: String,
        event_id: String,
        retire_expired: bool,
        expiry_refusal_sha256: Option<String>,
        recovery: Option<(catdesk_wake::store::ManualWakeRecovery, String)>,
    },
    WorkInspect {
        project_id: String,
        request_id: String,
    },
    WorkRetryPreSubmit {
        project_id: String,
        request_id: String,
        expected_delivery_sha256: String,
        timeout_evidence: Option<(PathBuf, String)>,
    },
    WorkResponse {
        project_id: String,
        request_id: String,
    },
    WorkReconcile {
        project_id: String,
        request_id: String,
    },
    WorkResolve {
        project_id: String,
        input_file: PathBuf,
    },
    WorkLane {
        project_id: String,
        request_id: String,
        action: crate::web_work_state::execution_lane::Transition,
    },
    WorkAssociate {
        project_id: String,
        input_file: PathBuf,
        assignment_file: PathBuf,
    },
    WorkAssignmentPreflight {
        project_id: String,
        assignment_file: PathBuf,
    },
    WorkResumePrepare {
        project_id: String,
        input_file: PathBuf,
    },
    WorkContext {
        project_id: String,
        operation: String,
        input_file: PathBuf,
    },
    WorkExecutionPermission {
        project_id: String,
        input_file: PathBuf,
        revoke: bool,
        allow_manual_wake: bool,
        allow_git_checkpoint: bool,
        allow_git_sync: bool,
        native_queue_task_id: Option<String>,
    },
    ContextConfigure {
        project_id: String,
        input_file: PathBuf,
    },
    ContextObserve {
        project_id: String,
        input_file: PathBuf,
    },
    RolloverStatus {
        project_id: String,
    },
    RolloverPrepare {
        project_id: String,
        handoff_file: PathBuf,
    },
    RolloverHandoffRequest {
        project_id: String,
        source_task_id: String,
    },
    RolloverHandoffCollect {
        project_id: String,
    },
    RolloverDeliverHandoff {
        project_id: String,
    },
    RolloverReobserveHandoff {
        project_id: String,
    },
    RolloverExecute {
        project_id: String,
    },
    RolloverDeliverContinuation {
        project_id: String,
    },
    RolloverReobserveContinuation {
        project_id: String,
    },
    RolloverAcceptInitialization {
        project_id: String,
        expected_intent_id: String,
        expected_target_generation: u64,
        expected_target_sha256: String,
        acknowledgement: String,
    },
    RolloverInspectDraft {
        project_id: String,
        expected_intent_id: String,
    },
    RolloverInspectQuarantine {
        project_id: String,
        expected_intent_id: String,
    },
    RolloverArchiveDraft {
        project_id: String,
        expected_intent_id: String,
    },
    RolloverRepairDraft {
        project_id: String,
        expected_intent_id: String,
        expected_raw_digest: String,
    },
    RolloverQuarantine {
        project_id: String,
        expected_intent_id: String,
        observed_conversation_url: String,
    },
    RolloverDispositionPrepare {
        project_id: String,
        expected_intent_id: String,
        resolution_id: String,
        acknowledgement: String,
    },
    RolloverDispositionConfirm {
        project_id: String,
        expected_intent_id: String,
        resolution_id: String,
        acknowledgement: String,
        confirmation_token: String,
    },
    AutoTick {
        project_id: String,
    },
}

pub(crate) fn parse(args: &[String]) -> Result<WebAction, String> {
    if args.get(0).map(String::as_str) != Some("operator")
        || args.get(1).map(String::as_str) != Some("web")
    {
        return Err("WEB_USAGE: expected operator web".into());
    }
    if args.get(2).map(String::as_str) == Some("status") && args.len() == 3 {
        return Ok(WebAction::Status);
    }
    let group = args
        .get(2)
        .map(String::as_str)
        .ok_or("WEB_USAGE: missing action group")?;
    let verb = args
        .get(3)
        .map(String::as_str)
        .ok_or("WEB_USAGE: missing target action")?;
    let mut options = BTreeMap::new();
    let tail = &args[4..];
    let execute_flags = tail.iter().filter(|v| v.as_str() == "--execute").count();
    if execute_flags > 1 || (execute_flags == 1 && (group != "initialize" || verb != "recover")) {
        return Err("WEB_USAGE: --execute is initialization recovery only".into());
    }
    let manual_flags = tail
        .iter()
        .filter(|value| value.as_str() == "--allow-manual-wake")
        .count();
    if manual_flags > 1 || (manual_flags == 1 && (group != "work" || verb != "execution-grant")) {
        return Err("WEB_USAGE: manual wake permission is execution-grant only".into());
    }
    let allow_manual_wake = manual_flags == 1;
    let mut git_flags = [false; 2];
    for (index, flag) in ["--allow-git-checkpoint", "--allow-git-sync"]
        .into_iter()
        .enumerate()
    {
        let count = tail.iter().filter(|value| value.as_str() == flag).count();
        if count > 1 || (count == 1 && (group != "work" || verb != "execution-grant")) {
            return Err("WEB_USAGE: Git permissions are execution-grant only".into());
        }
        git_flags[index] = count == 1;
    }
    let [allow_git_checkpoint, allow_git_sync] = git_flags;
    if allow_git_sync && !allow_git_checkpoint {
        return Err("WEB_USAGE: Git sync requires checkpoint permission".into());
    }
    let tail: Vec<_> = tail
        .iter()
        .filter(|value| {
            ![
                "--allow-manual-wake",
                "--allow-git-checkpoint",
                "--allow-git-sync",
                "--execute",
            ]
            .contains(&value.as_str())
        })
        .collect();
    if !tail.len().is_multiple_of(2) {
        return Err("WEB_USAGE: each option requires one value".into());
    }
    for pair in tail.chunks_exact(2) {
        if options.insert(pair[0].as_str(), pair[1].as_str()).is_some() {
            return Err("WEB_USAGE: duplicate option".into());
        }
    }
    let project_id = options
        .remove("--project-id")
        .ok_or("WEB_USAGE: --project-id is required")?;
    if project_id.is_empty()
        || project_id.len() > 128
        || !project_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err("WEB_USAGE: invalid project ID".into());
    }
    match (group, verb) {
        ("work", "lane-select" | "lane-yield" | "lane-pause" | "lane-resume") => {
            use crate::web_work_state::execution_lane::Transition;
            let action = match verb {
                "lane-select" => Transition::Select,
                "lane-yield" => Transition::Yield,
                "lane-pause" => Transition::Pause,
                _ => Transition::Resume,
            };
            let request_id = options
                .remove("--request-id")
                .filter(|id| id.len() <= 128 && catdesk_wake::protocol::valid_id(id))
                .ok_or("WEB_USAGE: --request-id is required")?;
            if !options.is_empty() {
                return Err("WEB_USAGE: unexpected execution lane option".into());
            }
            Ok(WebAction::WorkLane {
                project_id: project_id.into(),
                request_id: request_id.into(),
                action,
            })
        }
        ("work", "manual-wake-deliver-next") if options.is_empty() => {
            Ok(WebAction::WorkManualWakeDeliverNext {
                project_id: project_id.into(),
            })
        }
        (
            "work",
            "manual-wake-deliver"
            | "manual-wake-retire-expired"
            | "manual-wake-retry-startup"
            | "manual-wake-recover-pairing",
        ) => {
            let mut id = |option| {
                options
                    .remove(option)
                    .filter(|id| id.len() <= 200 && catdesk_wake::protocol::valid_id(id))
                    .ok_or_else(|| format!("WEB_USAGE: {option} is required"))
            };
            let request_id = id("--request-id")?;
            let call_id = id("--call-id")?;
            let event_id = id("--event-id")?;
            use catdesk_wake::store::ManualWakeRecovery;
            let kind = match verb {
                "manual-wake-retry-startup" => Some(ManualWakeRecovery::Startup),
                "manual-wake-recover-pairing" => Some(ManualWakeRecovery::Pairing),
                _ => None,
            };
            let expiry = verb == "manual-wake-retire-expired"
                && options.contains_key("--expected-delivery-sha256");
            let hash = if kind.is_some() || expiry {
                let hash = options
                    .remove("--expected-delivery-sha256")
                    .filter(|hash| {
                        hash.len() == 64
                            && hash
                                .bytes()
                                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                    })
                    .ok_or("WEB_USAGE: --expected-delivery-sha256 is required")?
                    .to_owned();
                Some(hash)
            } else {
                None
            };
            if !options.is_empty() {
                return Err("WEB_USAGE: unexpected manual Wake delivery option".into());
            }
            Ok(WebAction::WorkManualWakeDeliver {
                project_id: project_id.into(),
                request_id: request_id.into(),
                call_id: call_id.into(),
                event_id: event_id.into(),
                retire_expired: verb == "manual-wake-retire-expired",
                expiry_refusal_sha256: if expiry { hash.clone() } else { None },
                recovery: kind.zip(hash),
            })
        }
        ("browser", "inspect") if options.is_empty() => Ok(WebAction::BrowserInspect {
            project_id: project_id.into(),
        }),
        ("browser", "login" | "login-preflight") if options.is_empty() => {
            Ok(WebAction::BrowserLogin {
                project_id: project_id.into(),
                preflight_only: verb == "login-preflight",
            })
        }
        ("work", "deliver" | "inspect" | "retry-pre-submit" | "reconcile" | "response") => {
            let request_id = options
                .remove("--request-id")
                .filter(|id| id.len() <= 128 && catdesk_wake::protocol::valid_id(id))
                .ok_or("WEB_USAGE: --request-id is required")?;
            if verb == "retry-pre-submit" {
                let hash = options
                    .remove("--expected-delivery-sha256")
                    .filter(|h| {
                        h.len() == 64
                            && h.bytes()
                                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                    })
                    .ok_or("WEB_USAGE: --expected-delivery-sha256 is required")?;
                let proof_file = options.remove("--timeout-evidence-file");
                let proof_hash = options.remove("--expected-timeout-evidence-sha256");
                let timeout_evidence = match (proof_file, proof_hash) {
                    (None, None) => None,
                    (Some(file), Some(hash))
                        if !file.is_empty()
                            && file.len() <= 4096
                            && !file.chars().any(char::is_control)
                            && hash.len() == 64
                            && hash
                                .bytes()
                                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) =>
                    {
                        Some((PathBuf::from(file), hash.into()))
                    }
                    _ => {
                        return Err(
                            "WEB_USAGE: timeout evidence requires one file and exact SHA-256"
                                .into(),
                        );
                    }
                };
                if !options.is_empty() {
                    return Err("WEB_USAGE: unexpected recovery option".into());
                }
                return Ok(WebAction::WorkRetryPreSubmit {
                    project_id: project_id.into(),
                    request_id: request_id.into(),
                    expected_delivery_sha256: hash.into(),
                    timeout_evidence,
                });
            }
            if !options.is_empty() {
                return Err("WEB_USAGE: unexpected delivery option".into());
            }
            if verb == "inspect" {
                return Ok(WebAction::WorkInspect {
                    project_id: project_id.into(),
                    request_id: request_id.into(),
                });
            }
            if verb == "response" {
                return Ok(WebAction::WorkResponse {
                    project_id: project_id.into(),
                    request_id: request_id.into(),
                });
            }
            if verb == "reconcile" {
                return Ok(WebAction::WorkReconcile {
                    project_id: project_id.into(),
                    request_id: request_id.into(),
                });
            }
            Ok(WebAction::WorkDeliver {
                project_id: project_id.into(),
                request_id: request_id.into(),
            })
        }
        ("project", "retire") => {
            let retirement_id = options
                .remove("--retirement-id")
                .filter(|id| catdesk_wake::protocol::valid_id(id))
                .ok_or("WEB_USAGE: --retirement-id is required")?;
            let generation = options
                .remove("--expected-wake-generation")
                .ok_or("WEB_USAGE: --expected-wake-generation is required")?;
            let expected_generation = generation
                .parse::<u64>()
                .map_err(|_| "WEB_USAGE: invalid generation")?;
            let digest = options
                .remove("--expected-target-sha256")
                .ok_or("WEB_USAGE: --expected-target-sha256 is required")?;
            let expected_digest = if digest == "none" && expected_generation == 0 {
                None
            } else if expected_generation > 0
                && digest.len() == 64
                && digest
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                Some(digest.to_owned())
            } else {
                return Err("WEB_USAGE: invalid retirement target witness".into());
            };
            if generation != expected_generation.to_string() || !options.is_empty() {
                return Err("WEB_USAGE: invalid retirement option".into());
            }
            Ok(WebAction::RetireProject {
                project_id: project_id.into(),
                retirement_id: retirement_id.into(),
                expected_generation,
                expected_digest,
            })
        }
        ("work", "assignment-preflight") => {
            let path = options
                .remove("--assignment-file")
                .filter(|path| {
                    path.len() <= 4096
                        && !path.chars().any(char::is_control)
                        && Path::new(path).is_absolute()
                })
                .ok_or("WEB_USAGE: --assignment-file requires an absolute path")?;
            if !options.is_empty() {
                return Err("WEB_USAGE: unexpected assignment preflight option".into());
            }
            Ok(WebAction::WorkAssignmentPreflight {
                project_id: project_id.into(),
                assignment_file: path.into(),
            })
        }
        (
            "work",
            "request"
            | "resolve"
            | "associate"
            | "resume-prepare"
            | "execution-grant"
            | "context-prepare"
            | "context-send"
            | "context-reconcile"
            | "context-continue"
            | "context-deliver-continuation"
            | "context-clarify-identity"
            | "context-deliver-clarification"
            | "context-clarify-transport"
            | "context-deliver-transport-clarification"
            | "context-resume-serving"
            | "context-deliver-serving-recovery"
            | "context-prepare-route-probe"
            | "context-deliver-route-probe"
            | "context-retry-prepare"
            | "execution-revoke",
        ) => {
            let input_file = options
                .remove("--input-file")
                .filter(|path| !path.is_empty())
                .ok_or("WEB_USAGE: --input-file is required")?;
            let assignment_file = if verb == "associate" {
                Some(
                    options
                        .remove("--assignment-file")
                        .filter(|path| !path.is_empty())
                        .ok_or("WEB_USAGE: --assignment-file is required")?,
                )
            } else {
                None
            };
            let native_queue_task_id = if verb == "execution-grant" {
                options
                    .remove("--native-queue-task-id")
                    .map(|id| {
                        if catdesk_wake::protocol::valid_id(id) && id.len() <= 128 {
                            Ok(id.to_owned())
                        } else {
                            Err("WEB_USAGE: native queue task ID is invalid")
                        }
                    })
                    .transpose()?
            } else {
                None
            };
            if !options.is_empty() {
                return Err("WEB_USAGE: unexpected work option".into());
            }
            if matches!(
                verb,
                "context-prepare"
                    | "context-send"
                    | "context-reconcile"
                    | "context-continue"
                    | "context-deliver-continuation"
                    | "context-clarify-identity"
                    | "context-deliver-clarification"
                    | "context-clarify-transport"
                    | "context-deliver-transport-clarification"
                    | "context-resume-serving"
                    | "context-deliver-serving-recovery"
                    | "context-prepare-route-probe"
                    | "context-deliver-route-probe"
                    | "context-retry-prepare"
            ) {
                Ok(WebAction::WorkContext {
                    project_id: project_id.into(),
                    operation: verb.into(),
                    input_file: input_file.into(),
                })
            } else if verb == "request" {
                Ok(WebAction::WorkRequest {
                    project_id: project_id.into(),
                    input_file: input_file.into(),
                })
            } else if verb == "resolve" {
                Ok(WebAction::WorkResolve {
                    project_id: project_id.into(),
                    input_file: input_file.into(),
                })
            } else if matches!(verb, "execution-grant" | "execution-revoke") {
                Ok(WebAction::WorkExecutionPermission {
                    project_id: project_id.into(),
                    input_file: input_file.into(),
                    revoke: verb == "execution-revoke",
                    allow_manual_wake,
                    allow_git_checkpoint,
                    allow_git_sync,
                    native_queue_task_id,
                })
            } else if let Some(assignment_file) = assignment_file {
                Ok(WebAction::WorkAssociate {
                    project_id: project_id.into(),
                    input_file: input_file.into(),
                    assignment_file: assignment_file.into(),
                })
            } else {
                Ok(WebAction::WorkResumePrepare {
                    project_id: project_id.into(),
                    input_file: input_file.into(),
                })
            }
        }
        ("review", "route-preflight") => {
            let request_id = options
                .remove("--request-id")
                .filter(|id| id.len() <= 128 && catdesk_wake::protocol::valid_id(id))
                .ok_or("WEB_USAGE: --request-id is required")?;
            if !options.is_empty() {
                return Err("WEB_USAGE: unexpected review route option".into());
            }
            Ok(WebAction::ReviewRoutePreflight {
                project_id: project_id.into(),
                request_id: request_id.into(),
            })
        }
        (
            "review",
            "authorize" | "revoke" | "preflight" | "run" | "resume" | "retry-pre-submit",
        ) => {
            let input_file = options
                .remove("--input-file")
                .ok_or("WEB_USAGE: --input-file is required")?;
            if input_file.is_empty() || !options.is_empty() {
                return Err("WEB_USAGE: unexpected review authorization option".into());
            }
            Ok(WebAction::ReviewAuthorization {
                project_id: project_id.into(),
                operation: verb.into(),
                input_file: input_file.into(),
            })
        }
        ("project", "register") => {
            let candidate = options
                .remove("--workspace")
                .ok_or("WEB_USAGE: --workspace is required")?;
            let git_identity = options
                .remove("--git-identity")
                .ok_or("WEB_USAGE: --git-identity is required")?;
            if candidate.is_empty()
                || candidate.len() > 4096
                || candidate.chars().any(char::is_control)
                || git_identity.is_empty()
                || git_identity.len() > 1024
                || git_identity.chars().any(char::is_control)
                || !options.is_empty()
            {
                return Err("WEB_USAGE: invalid project registration option".into());
            }
            Ok(WebAction::RegisterProject {
                project_id: project_id.into(),
                workspace: PathBuf::from(candidate),
                git_identity: git_identity.into(),
            })
        }
        ("target", "read") if options.is_empty() => Ok(WebAction::ReadTarget {
            project_id: project_id.into(),
        }),
        ("target", "bind") => {
            let conversation_url = options
                .remove("--conversation-url")
                .ok_or("WEB_USAGE: --conversation-url is required")?;
            let expected = options
                .remove("--expected-current-target-sha256")
                .ok_or("WEB_USAGE: explicit current digest or none is required")?;
            let expected_sha256 = if expected == "none" {
                None
            } else if expected.len() == 64
                && expected
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            {
                Some(expected.to_owned())
            } else {
                return Err("WEB_USAGE: expected digest must be lowercase SHA-256 or none".into());
            };
            let generation = options
                .remove("--expected-wake-generation")
                .ok_or("WEB_USAGE: --expected-wake-generation is required")?;
            let expected_generation = generation
                .parse::<u64>()
                .map_err(|_| "WEB_USAGE: invalid generation")?;
            if expected_generation.to_string() != generation || !options.is_empty() {
                return Err("WEB_USAGE: invalid generation or unexpected option".into());
            }
            Ok(WebAction::BindTarget {
                project_id: project_id.into(),
                conversation_url: conversation_url.into(),
                expected_sha256,
                expected_generation,
            })
        }
        ("context", "status") if options.is_empty() => Ok(WebAction::ContextStatus {
            project_id: project_id.into(),
        }),
        ("context", "reconcile-receipts") if options.is_empty() => Ok(WebAction::ContextReceipts {
            project_id: project_id.into(),
        }),
        ("context", "capture") if options.is_empty() => Ok(WebAction::ContextCapture {
            project_id: project_id.into(),
        }),
        (
            "review",
            "read"
            | "inspect-response"
            | "inspect-history-response"
            | "inspect-history-trace"
            | "inspect-app-menu"
            | "inspect-trace"
            | "inspect-submission"
            | "reconcile-submission"
            | "reobserve"
            | "reconcile"
            | "diagnose",
        ) => {
            let event_id = options
                .remove("--event-id")
                .ok_or("WEB_USAGE: --event-id is required")?;
            if !catdesk_wake::protocol::valid_id(event_id) || !options.is_empty() {
                return Err("WEB_USAGE: invalid review event or unexpected option".into());
            }
            if verb == "inspect-response" {
                Ok(WebAction::ReviewInspectResponse {
                    project_id: project_id.into(),
                    event_id: event_id.into(),
                })
            } else if verb == "inspect-history-response" {
                Ok(WebAction::ReviewInspectHistoryResponse {
                    project_id: project_id.into(),
                    event_id: event_id.into(),
                })
            } else if verb == "inspect-history-trace" {
                Ok(WebAction::ReviewInspectHistoryTrace {
                    project_id: project_id.into(),
                    event_id: event_id.into(),
                })
            } else if verb == "inspect-app-menu" {
                Ok(WebAction::ReviewInspectAppMenu {
                    project_id: project_id.into(),
                    event_id: event_id.into(),
                })
            } else if verb == "inspect-trace" {
                Ok(WebAction::ReviewInspectTrace {
                    project_id: project_id.into(),
                    event_id: event_id.into(),
                })
            } else if verb == "inspect-submission" {
                Ok(WebAction::ReviewInspectSubmission {
                    project_id: project_id.into(),
                    event_id: event_id.into(),
                })
            } else if verb == "reconcile-submission" {
                Ok(WebAction::ReviewReconcileSubmission {
                    project_id: project_id.into(),
                    event_id: event_id.into(),
                })
            } else if verb == "diagnose" {
                Ok(WebAction::ReviewDiagnose {
                    project_id: project_id.into(),
                    event_id: event_id.into(),
                })
            } else if verb == "reconcile" {
                Ok(WebAction::ReviewReconcile {
                    project_id: project_id.into(),
                    event_id: event_id.into(),
                })
            } else if verb == "reobserve" {
                Ok(WebAction::ReviewReobserve {
                    project_id: project_id.into(),
                    event_id: event_id.into(),
                })
            } else {
                Ok(WebAction::ReviewRead {
                    project_id: project_id.into(),
                    event_id: event_id.into(),
                })
            }
        }
        ("context", "configure" | "observe") => {
            let input_file = PathBuf::from(
                options
                    .remove("--input-file")
                    .ok_or("WEB_USAGE: --input-file is required")?,
            );
            if !options.is_empty() {
                return Err("WEB_USAGE: unexpected option".into());
            }
            if verb == "configure" {
                Ok(WebAction::ContextConfigure {
                    project_id: project_id.into(),
                    input_file,
                })
            } else {
                Ok(WebAction::ContextObserve {
                    project_id: project_id.into(),
                    input_file,
                })
            }
        }
        ("initialize", "prepare") => {
            let intent_id = options
                .remove("--intent-id")
                .ok_or("WEB_USAGE: --intent-id is required")?;
            let input_file = PathBuf::from(
                options
                    .remove("--input-file")
                    .ok_or("WEB_USAGE: --input-file is required")?,
            );
            if !catdesk_wake::protocol::valid_id(intent_id) || !options.is_empty() {
                return Err(
                    "WEB_USAGE: invalid initialization identity or unexpected option".into(),
                );
            }
            Ok(WebAction::InitializePrepare {
                project_id: project_id.into(),
                intent_id: intent_id.into(),
                input_file,
            })
        }
        ("initialize", "execute") if options.is_empty() => Ok(WebAction::InitializeExecute {
            project_id: project_id.into(),
        }),
        ("initialize", "status") if options.is_empty() => Ok(WebAction::InitializeStatus {
            project_id: project_id.into(),
        }),
        ("initialize", "recover") => {
            let input_file = PathBuf::from(
                options
                    .remove("--input-file")
                    .ok_or("WEB_USAGE: --input-file is required")?,
            );
            if !options.is_empty() {
                return Err("WEB_USAGE: unexpected recovery option".into());
            }
            Ok(WebAction::InitializeRecover {
                project_id: project_id.into(),
                input_file,
                execute: execute_flags == 1,
            })
        }
        ("rollover", "status") if options.is_empty() => Ok(WebAction::RolloverStatus {
            project_id: project_id.into(),
        }),
        ("rollover", "handoff-collect") if options.is_empty() => {
            Ok(WebAction::RolloverHandoffCollect {
                project_id: project_id.into(),
            })
        }
        ("rollover", "deliver-handoff") if options.is_empty() => {
            Ok(WebAction::RolloverDeliverHandoff {
                project_id: project_id.into(),
            })
        }
        ("rollover", "reobserve-handoff") if options.is_empty() => {
            Ok(WebAction::RolloverReobserveHandoff {
                project_id: project_id.into(),
            })
        }
        ("rollover", "handoff-request") => {
            let source_task_id = options
                .remove("--source-task-id")
                .ok_or("WEB_USAGE: --source-task-id is required")?;
            if !catdesk_wake::protocol::valid_id(source_task_id) || !options.is_empty() {
                return Err("WEB_USAGE: invalid source task or unexpected option".into());
            }
            Ok(WebAction::RolloverHandoffRequest {
                project_id: project_id.into(),
                source_task_id: source_task_id.into(),
            })
        }
        ("rollover", "execute") if options.is_empty() => Ok(WebAction::RolloverExecute {
            project_id: project_id.into(),
        }),
        ("rollover", "deliver-continuation") if options.is_empty() => {
            Ok(WebAction::RolloverDeliverContinuation {
                project_id: project_id.into(),
            })
        }
        ("rollover", "reobserve-continuation") if options.is_empty() => {
            Ok(WebAction::RolloverReobserveContinuation {
                project_id: project_id.into(),
            })
        }
        ("rollover", "accept-initialization") => {
            let expected_intent_id = options
                .remove("--expected-intent-id")
                .ok_or("WEB_USAGE: --expected-intent-id is required")?;
            let expected_target_generation = options
                .remove("--expected-target-generation")
                .ok_or("WEB_USAGE: --expected-target-generation is required")?
                .parse::<u64>()
                .map_err(|_| "WEB_USAGE: invalid target generation")?;
            let expected_target_sha256 = options
                .remove("--expected-target-sha256")
                .ok_or("WEB_USAGE: --expected-target-sha256 is required")?;
            let acknowledgement = options
                .remove("--acknowledgement")
                .ok_or("WEB_USAGE: --acknowledgement is required")?;
            if !catdesk_wake::protocol::valid_id(expected_intent_id)
                || expected_target_generation == 0
                || expected_target_sha256.len() != 64
                || !expected_target_sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                || !options.is_empty()
            {
                return Err(
                    "WEB_USAGE: invalid initialization identity or unexpected option".into(),
                );
            }
            Ok(WebAction::RolloverAcceptInitialization {
                project_id: project_id.into(),
                expected_intent_id: expected_intent_id.into(),
                expected_target_generation,
                expected_target_sha256: expected_target_sha256.into(),
                acknowledgement: acknowledgement.into(),
            })
        }
        ("rollover", "repair-draft") => {
            let expected_intent_id = options
                .remove("--expected-intent-id")
                .ok_or("WEB_USAGE: --expected-intent-id is required")?;
            let expected_raw_digest = options
                .remove("--expected-raw-digest")
                .ok_or("WEB_USAGE: --expected-raw-digest is required")?;
            if !catdesk_wake::protocol::valid_id(expected_intent_id)
                || expected_raw_digest.len() != 64
                || !expected_raw_digest
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                || !options.is_empty()
            {
                return Err("WEB_USAGE: invalid draft repair witness or unexpected option".into());
            }
            Ok(WebAction::RolloverRepairDraft {
                project_id: project_id.into(),
                expected_intent_id: expected_intent_id.into(),
                expected_raw_digest: expected_raw_digest.into(),
            })
        }
        ("rollover", "inspect-draft" | "archive-draft" | "inspect-quarantine") => {
            let expected_intent_id = options
                .remove("--expected-intent-id")
                .ok_or("WEB_USAGE: --expected-intent-id is required")?;
            if !catdesk_wake::protocol::valid_id(expected_intent_id) || !options.is_empty() {
                return Err("WEB_USAGE: invalid draft intent or unexpected option".into());
            }
            if verb == "inspect-quarantine" {
                Ok(WebAction::RolloverInspectQuarantine {
                    project_id: project_id.into(),
                    expected_intent_id: expected_intent_id.into(),
                })
            } else if verb == "inspect-draft" {
                Ok(WebAction::RolloverInspectDraft {
                    project_id: project_id.into(),
                    expected_intent_id: expected_intent_id.into(),
                })
            } else {
                Ok(WebAction::RolloverArchiveDraft {
                    project_id: project_id.into(),
                    expected_intent_id: expected_intent_id.into(),
                })
            }
        }
        ("rollover", "disposition-prepare" | "disposition-confirm") => {
            let intent = options
                .remove("--expected-intent-id")
                .ok_or("WEB_USAGE: --expected-intent-id is required")?;
            let resolution = options
                .remove("--resolution-id")
                .ok_or("WEB_USAGE: --resolution-id is required")?;
            let acknowledgement = options
                .remove("--acknowledge-unknown")
                .ok_or("WEB_USAGE: --acknowledge-unknown is required")?;
            let token = if verb == "disposition-confirm" {
                Some(
                    options
                        .remove("--confirmation-token")
                        .ok_or("WEB_USAGE: --confirmation-token is required")?,
                )
            } else {
                None
            };
            if !catdesk_wake::protocol::valid_id(intent)
                || !catdesk_wake::protocol::valid_id(resolution)
                || acknowledgement != "ABANDONED_UNKNOWN_NO_REPLAY"
                || token.is_some_and(|value| !catdesk_wake::protocol::valid_id(value))
                || !options.is_empty()
            {
                return Err(
                    "WEB_USAGE: exact quarantine disposition acknowledgement and identity required"
                        .into(),
                );
            }
            if let Some(token) = token {
                Ok(WebAction::RolloverDispositionConfirm {
                    project_id: project_id.into(),
                    expected_intent_id: intent.into(),
                    resolution_id: resolution.into(),
                    acknowledgement: acknowledgement.into(),
                    confirmation_token: token.into(),
                })
            } else {
                Ok(WebAction::RolloverDispositionPrepare {
                    project_id: project_id.into(),
                    expected_intent_id: intent.into(),
                    resolution_id: resolution.into(),
                    acknowledgement: acknowledgement.into(),
                })
            }
        }
        ("rollover", "quarantine") => {
            let expected_intent_id = options
                .remove("--expected-intent-id")
                .ok_or("WEB_USAGE: --expected-intent-id is required")?;
            let observed_conversation_url = options
                .remove("--observed-conversation-url")
                .ok_or("WEB_USAGE: --observed-conversation-url is required")?;
            if !catdesk_wake::protocol::valid_id(expected_intent_id)
                || catdesk_wake::protocol::Target::new(1, observed_conversation_url.into()).is_err()
                || !options.is_empty()
            {
                return Err("WEB_USAGE: invalid quarantine witness or unexpected option".into());
            }
            Ok(WebAction::RolloverQuarantine {
                project_id: project_id.into(),
                expected_intent_id: expected_intent_id.into(),
                observed_conversation_url: observed_conversation_url.into(),
            })
        }
        ("auto", "tick") if options.is_empty() => Ok(WebAction::AutoTick {
            project_id: project_id.into(),
        }),
        ("rollover", "prepare") => {
            let handoff_file = PathBuf::from(
                options
                    .remove("--handoff-file")
                    .ok_or("WEB_USAGE: --handoff-file is required")?,
            );
            if !options.is_empty() {
                return Err("WEB_USAGE: unexpected option".into());
            }
            Ok(WebAction::RolloverPrepare {
                project_id: project_id.into(),
                handoff_file,
            })
        }
        _ => Err("WEB_USAGE: invalid target action or options".into()),
    }
}

fn reason(error: DesignatedChatTargetErrorV1) -> &'static str {
    match error {
        DesignatedChatTargetErrorV1::InvalidUrl => "INVALID_CONVERSATION_URL",
        DesignatedChatTargetErrorV1::Stale => "STALE_TARGET_WITNESS",
        DesignatedChatTargetErrorV1::SourceProgress => "SOURCE_PROGRESS_AFTER_HANDOFF",
        DesignatedChatTargetErrorV1::ProtectedStateMismatch => "REGISTRY_WAKE_MISMATCH",
        DesignatedChatTargetErrorV1::SynchronizationFailure => "TARGET_SYNCHRONIZATION_REQUIRED",
        DesignatedChatTargetErrorV1::Unavailable => "TARGET_AUTHORITY_UNAVAILABLE",
    }
}

fn read_input<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    serde_json::from_slice(&read_input_bytes(path)?).map_err(|_| "WEB_INPUT_INVALID".into())
}

fn read_input_bytes(path: &Path) -> Result<Vec<u8>, String> {
    let metadata = std::fs::symlink_metadata(path).map_err(|_| "WEB_INPUT_UNAVAILABLE")?;
    if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > 512 * 1024 {
        return Err("WEB_INPUT_INVALID".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err("WEB_INPUT_INVALID".into());
        }
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(|_| "WEB_INPUT_UNAVAILABLE")?
        .take(512 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "WEB_INPUT_UNAVAILABLE")?;
    if bytes.len() > 512 * 1024 {
        return Err("WEB_INPUT_TOO_LARGE".into());
    }
    Ok(bytes)
}

fn read_work_input(path: &Path, project_id: &str) -> Result<Value, String> {
    let input: Value = read_input(path)?;
    if input.get("projectId").and_then(Value::as_str) != Some(project_id) {
        return Err("WEB_WORK_PROJECT_SCOPE_MISMATCH".into());
    }
    Ok(input)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ContextInput {
    schema_version: u32,
    key: ConversationKey,
    events: Vec<ContextEvent>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ContextEvent {
    event_id: String,
    revision: u64,
    dedup_key: String,
    source_kind: VisibleSourceKind,
    visible_text: Option<String>,
    observed_at_unix: u64,
}

impl ContextEvent {
    fn observation(&self) -> Observation<'_> {
        Observation {
            event_id: &self.event_id,
            revision: self.revision,
            dedup_key: &self.dedup_key,
            source_kind: self.source_kind,
            visible_text: self.visible_text.as_deref(),
            observed_at_unix: self.observed_at_unix,
        }
    }
}

fn paired_key(workspace: &Path, project: &str) -> Result<ConversationKey, String> {
    let target = mcp::operator_read_project_web_target_diagnosed(workspace, project)
        .map_err(|failure| failure.code.to_string())?
        .ok_or("WEB_TARGET_UNBOUND")?;
    Ok(ConversationKey {
        project_id: project.into(),
        conversation_url: target.url,
        target_generation: target.generation,
    })
}

fn context_status(workspace: &Path, project: &str) -> Value {
    let root = workspace.join(".catdesk/web-context");
    if !root.exists() {
        return json!({"status":"UNOBSERVED","advisory":true});
    }
    match WebContextStore::open_read_only(root).and_then(|store| store.project_history(project)) {
        Ok(history) => json!({"status":"OBSERVED","conversations":history,"advisory":true}),
        Err(_) => json!({"status":"UNOBSERVED_OR_UNAVAILABLE","advisory":true}),
    }
}

fn capture_context_guarded(
    workspace: &Path,
    project: &str,
    keep_running: &dyn Fn() -> Result<(), String>,
) -> Result<Value, String> {
    capture_context_with_snapshot(
        workspace,
        project,
        None,
        keep_running,
        catdesk_wake::runtime::snapshot_conversation_guarded,
    )
}

pub(super) fn capture_context_expected_guarded(
    workspace: &Path,
    project: &str,
    expected: (u64, &str),
    keep_running: &dyn Fn() -> Result<(), String>,
) -> Result<Value, String> {
    capture_context_with_snapshot(
        workspace,
        project,
        Some(expected),
        keep_running,
        catdesk_wake::runtime::snapshot_conversation_guarded,
    )
}

pub(super) fn capture_context_with_snapshot<F>(
    workspace: &Path,
    project: &str,
    expected: Option<(u64, &str)>,
    keep_running: &dyn Fn() -> Result<(), String>,
    snapshot: F,
) -> Result<Value, String>
where
    F: FnOnce(
        &catdesk_wake::store::Store,
        &str,
        &catdesk_wake::protocol::Target,
        &dyn Fn() -> Result<(), String>,
    ) -> Result<Value, String>,
{
    keep_running()?;
    let key = paired_key(workspace, project)?;
    if expected.is_some_and(|(generation, digest)| {
        key.target_generation != generation || key.target_sha256() != digest
    }) {
        return Err("WEB_CONTEXT_TARGET_CHANGED".into());
    }
    let root = crate::wake_protocol_client::wake_root_for_workspace(workspace)?;
    let wake = catdesk_wake::store::Store::open(&root)?;
    catdesk_wake::development_runtime::validate_selected_target_isolation(
        workspace,
        wake.root(),
        &key.conversation_url,
    )?;
    let source =
        catdesk_wake::protocol::Target::new(key.target_generation, key.conversation_url.clone())?;
    keep_running()?;
    let snapshot = snapshot(&wake, project, &source, keep_running)?;
    keep_running()?;
    if paired_key(workspace, project)? != key {
        return Err("WEB_CONTEXT_TARGET_CHANGED".into());
    }
    let store = WebContextStore::open_nonblocking(workspace.join(".catdesk/web-context"))?;
    let previous = store.active_key(project)?;
    store.bind_observed_target(key.clone(), previous.as_ref())?;
    observe::ingest(&store, &key, snapshot, catdesk_wake::store::now(), || {
        keep_running()?;
        if paired_key(workspace, project)? == key {
            Ok(())
        } else {
            Err("WEB_CONTEXT_TARGET_CHANGED".into())
        }
    })
}

fn review_text(snapshot: &Value, expected_message_digest: &str) -> Result<String, String> {
    let messages = snapshot["messages"]
        .as_array()
        .ok_or("WEB_REVIEW_SNAPSHOT_INVALID")?;
    let user_index = messages
        .iter()
        .rposition(|message| message["role"] == "USER")
        .ok_or("WEB_REVIEW_USER_WITNESS_REQUIRED")?;
    let user = &messages[user_index];
    let user_text = user["text"]
        .as_str()
        .ok_or("WEB_REVIEW_USER_WITNESS_REQUIRED")?;
    let normalized = user_text.split_whitespace().collect::<Vec<_>>().join(" ");
    if user["textComplete"] != true
        || catdesk_wake::protocol::digest(&normalized) != expected_message_digest
    {
        return Err("WEB_REVIEW_EVENT_NOT_LATEST_OR_INCOMPLETE".into());
    }
    if user_index + 2 != messages.len() {
        return Err("WEB_REVIEW_RESPONSE_NOT_COMPLETE".into());
    }
    let assistant = &messages[user_index + 1];
    let text = assistant["text"]
        .as_str()
        .ok_or("WEB_REVIEW_RESPONSE_NOT_COMPLETE")?;
    if assistant["role"] != "ASSISTANT"
        || assistant["textComplete"] != true
        || text.trim().is_empty()
        || text.len() > 96 * 1024
    {
        return Err("WEB_REVIEW_RESPONSE_NOT_COMPLETE".into());
    }
    // A rendered load-error card is neither a review nor an unfinished answer.
    // Match its observable whitespace/quote variants without changing the
    // returned response bytes or permitting any retry/submission action.
    let normalized = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace(['’', '‘'], "'")
        .to_ascii_lowercase();
    if normalized.trim_end_matches('.') == "this response couldn't load" {
        return Err("WEB_REVIEW_RESPONSE_LOAD_ERROR".into());
    }
    Ok(text.to_owned())
}

/// Closed optional UI metadata, never task execution authority.
fn review_tool_diagnostics(snapshot: &Value) -> Result<Option<Value>, String> {
    let Some(value) = snapshot.get("toolDiagnostics") else {
        return Ok(None);
    };
    if value
        == &json!({"status":"UNAVAILABLE","reason":"UI_MARKERS_UNPROVEN",
        "basis":"VISIBLE_UI_MARKERS_ONLY_NOT_EXECUTION_RECEIPT"})
    {
        return Ok(Some(value.clone()));
    }
    let counts = [
        "callMarkers",
        "resultMarkers",
        "errorMarkers",
        "busyMarkers",
    ];
    if !value.as_object().is_some_and(|map| map.len() == 9)
        || value["schemaVersion"].as_u64() != Some(1)
        || value["basis"] != "VISIBLE_UI_MARKERS_ONLY_NOT_EXECUTION_RECEIPT"
        || value["scope"] != "EXACT_USER_EXCHANGE"
        || value["selectorCoverage"] != "KNOWN_MARKERS_ONLY"
        || value["countOverflow"].as_bool().is_none()
        || !counts
            .iter()
            .all(|field| value[*field].as_u64().is_some_and(|count| count <= 64))
    {
        return Err("WEB_REVIEW_TOOL_DIAGNOSTICS_INVALID".into());
    }
    Ok(Some(value.clone()))
}

/// Explicit local read only; private response text is never a status field.
fn read_review(workspace: &Path, project: &str, event_id: &str) -> Result<Value, String> {
    read_review_guarded(workspace, project, event_id, None, &|| Ok(()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TaskObservation {
    SentResponse,
    HistoricalResponse,
    HistoricalTrace,
    AppMenu,
    Trace,
    PendingSubmission,
    ReconcileSubmission,
}

fn inspect_review_response(
    workspace: &Path,
    project: &str,
    event_id: &str,
    mode: TaskObservation,
) -> Result<Value, String> {
    inspect_review_response_with(
        workspace,
        project,
        event_id,
        mode,
        |_, _, _| Ok(()),
        &catdesk_wake::runtime::read_registered_delivery_receipt,
    )
    .map(|(value, _)| value)
}

type ReceiptReader<'a> = dyn Fn(
        &catdesk_wake::store::Store,
        &str,
        &catdesk_wake::protocol::Target,
        &catdesk_wake::store::Delivery,
        &dyn Fn() -> Result<(), String>,
    ) -> Result<Value, String>
    + 'a;

fn inspect_review_response_with(
    workspace: &Path,
    project: &str,
    event_id: &str,
    mode: TaskObservation,
    authorize: impl Fn(
        &catdesk_wake::store::Store,
        &catdesk_wake::store::Delivery,
        Option<&crate::web_work_state::WorkRecord>,
    ) -> Result<(), String>,
    read_receipt: &ReceiptReader<'_>,
) -> Result<
    (
        Value,
        crate::delegated::autonomy_projects::PreparedProjectScopeV1,
    ),
    String,
> {
    let pending = matches!(
        mode,
        TaskObservation::PendingSubmission | TaskObservation::ReconcileSubmission
    );
    let key = paired_key(workspace, project)?;
    let lease = crate::operator_facade::acquire_web_work_lease(workspace, project)?;
    let prepared =
        crate::delegated::autonomy_projects::PreparedProjectScopeV1::resolve(workspace, project)
            .map_err(|_| "WEB_REVIEW_PROJECT_CHANGED")?;
    let wake = catdesk_wake::store::Store::open(
        &crate::wake_protocol_client::wake_root_for_workspace(workspace)?,
    )?;
    let target =
        catdesk_wake::protocol::Target::new(key.target_generation, key.conversation_url.clone())?;
    let delivery = wake.delivery(event_id)?.ok_or("WEB_REVIEW_EVENT_MISSING")?;
    let metadata = delivery.event.wake_metadata()?;
    let manual_receipt = mode == TaskObservation::ReconcileSubmission
        && metadata.as_ref().is_some_and(|metadata| {
            metadata.purpose == catdesk_wake::protocol::WakePurpose::ManualEndTurn
        });
    let source_event = metadata
        .map(|metadata| metadata.source_event_id)
        .unwrap_or_else(|| delivery.event.event_id.clone());
    let task_record =
        crate::web_work_state::WorkLedger::record_for_event(workspace, project, &source_event)?;
    if matches!(
        mode,
        TaskObservation::AppMenu
            | TaskObservation::Trace
            | TaskObservation::HistoricalResponse
            | TaskObservation::HistoricalTrace
    ) && task_record
        .as_ref()
        .is_none_or(|record| record.task_assignment.is_none())
    {
        return Err("WEB_REVIEW_TASK_BINDING_REQUIRED".into());
    }
    if pending
        && (delivery.receipt.is_some()
            || task_record
                .as_ref()
                .is_none_or(|record| record.task_assignment.is_none()))
    {
        return Err("WEB_REVIEW_TASK_BINDING_REQUIRED".into());
    }
    if !manual_receipt
        && task_record
            .as_ref()
            .is_some_and(|record| record.target != target)
    {
        return Err("WEB_REVIEW_TASK_BINDING_CHANGED".into());
    }
    let verify_manual_receipt = || {
        if manual_receipt {
            let record = task_record
                .as_ref()
                .ok_or("WEB_REVIEW_TASK_BINDING_REQUIRED")?;
            lease.check_source_task(&record.target, &target, &source_event)?;
            crate::project_mcp_task::require_journaled_manual_wake(
                prepared.scope(),
                record,
                &delivery,
            )?;
        }
        Ok::<(), String>(())
    };
    verify_manual_receipt()?;
    let guard = || {
        authorize(&wake, &delivery, task_record.as_ref())?;
        if mode == TaskObservation::ReconcileSubmission {
            // A new browser owner must recheck isolation even when the URL
            // still matches the original send and both local target records.
            catdesk_wake::development_runtime::validate_selected_target_isolation(
                workspace,
                wake.root(),
                &target.url,
            )?;
        }
        prepared
            .revalidate_registration()
            .map_err(|_| "WEB_REVIEW_PROJECT_CHANGED")?;
        if paired_key(workspace, project)? != key {
            return Err("WEB_REVIEW_TARGET_CHANGED".into());
        }
        if crate::web_work_state::WorkLedger::record_for_event(workspace, project, &source_event)?
            != task_record
        {
            return Err("WEB_REVIEW_TASK_BINDING_CHANGED".into());
        }
        lease.check_target(&target)
    };
    guard()?;
    let mut value = if mode == TaskObservation::HistoricalTrace {
        catdesk_wake::runtime::inspect_historical_task_trace(
            &wake, project, &target, event_id, &guard,
        )?
    } else if mode == TaskObservation::HistoricalResponse {
        catdesk_wake::runtime::inspect_historical_task_response(
            &wake, project, &target, event_id, &guard,
        )?
    } else if mode == TaskObservation::Trace {
        catdesk_wake::runtime::inspect_sent_task_trace(&wake, project, &target, event_id, &guard)?
    } else if mode == TaskObservation::AppMenu {
        catdesk_wake::runtime::inspect_sent_task_app_menu(
            &wake, project, &target, event_id, &guard,
        )?
    } else if mode == TaskObservation::ReconcileSubmission {
        read_receipt(&wake, project, &target, &delivery, &guard)?
    } else if pending {
        catdesk_wake::runtime::inspect_registered_delivery_readiness(
            &wake, project, &target, &delivery, &guard,
        )?
    } else {
        catdesk_wake::runtime::inspect_sent_task_response_diagnostics(
            &wake, project, &target, event_id, &guard,
        )?
    };
    guard()?;
    if mode == TaskObservation::ReconcileSubmission {
        let receipt = value.get("persistedReceipt").filter(|r| !r.is_null());
        if let Some(receipt) = receipt {
            let receipt: catdesk_wake::store::Receipt =
                serde_json::from_value(receipt.clone()).map_err(|_| "WEB_WORK_RECEIPT_UNPROVEN")?;
            // The project lease excludes task calls while this journal is read.
            // Keep it outside the shared browser and registration commit locks.
            verify_manual_receipt()?;
            // Browser ownership has fully exited. Reuse the existing short registry
            // lock and exact-delivery CAS; no shared lock spans browser observation.
            let _host = wake.host_lock()?;
            let _browser = catdesk_wake::runtime::acquire_browser_quiescence(&wake)?;
            guard()?;
            let registry = AutonomousProjectRegistryStoreV1::open_read_only(
                workspace.join(".catdesk/projects"),
            )
            .map_err(|_| "WEB_REVIEW_PROJECT_CHANGED")?;
            registry.with_registration_lock(|| {
                // Never reacquire the global paired-target mutex under the
                // registration lock. The prepared registry snapshot and the
                // Store's target CAS fence the same binding without inversion.
                prepared
                    .revalidate_registration()
                    .map_err(|_| "WEB_REVIEW_PROJECT_CHANGED")?;
                if prepared.scope().project.chatgpt_target_url.as_deref()
                    != Some(target.url.as_str())
                    || prepared.scope().project.chatgpt_target_sha256.as_deref()
                        != Some(target.digest.as_str())
                    || crate::web_work_state::WorkLedger::record_for_event(
                        workspace,
                        project,
                        &source_event,
                    )? != task_record
                {
                    return Err("WEB_REVIEW_TASK_BINDING_CHANGED".into());
                }
                lease.check_target(&target)?;
                authorize(&wake, &delivery, task_record.as_ref())?;
                let sent = wake.reconcile_task_continuation_sent_expected(
                    event_id,
                    receipt.clone(),
                    &delivery,
                )?;
                value["deliveryPhase"] = json!(sent.phase);
                value["receipt"] = json!(receipt);
                value["receiptCreated"] = json!(true);
                value["stateChanged"] = json!(true);
                value["receiptCommitState"] = json!("COMMITTED");
                Ok(())
            })?;
        } else {
            // Retain only the already-sanitized observation and cleanup proof.
            // A no-proof result must not be flattened into an opaque error or
            // treated as a failed send, receipt, native effect or replay grant.
            value["status"] = json!("TASK_RECEIPT_UNPROVEN");
            value["reason"] = json!("WEB_WORK_RECEIPT_UNPROVEN");
            value["receiptCommitState"] = json!("UNPROVEN");
        }
    }
    value["action"] = json!(if mode == TaskObservation::HistoricalTrace {
        "web_task_historical_trace_inspect"
    } else if mode == TaskObservation::HistoricalResponse {
        "web_task_historical_response_inspect"
    } else if mode == TaskObservation::Trace {
        "web_task_trace_inspect"
    } else if mode == TaskObservation::AppMenu {
        "web_task_app_menu_inspect"
    } else if mode == TaskObservation::ReconcileSubmission {
        "web_task_submission_reconcile"
    } else if pending {
        "web_review_submission_inspect"
    } else {
        "web_review_response_inspect"
    });
    if crate::web_work_state::WorkLedger::record_for_event(workspace, project, &source_event)?
        != task_record
    {
        return Err("WEB_REVIEW_TASK_BINDING_CHANGED".into());
    }
    value["taskAttribution"] = json!(task_record.and_then(|record| {
        record.task_assignment.map(|assignment|
        json!({"projectId":project,"requestId":record.request_id,"sourceEventId":record.event_id,
            "taskId":assignment.task_id,"assignmentSha256":assignment.assignment_sha256,
            "scopeSha256":assignment.scope_sha256,"executionVerified":false}))
    }));
    value["eventVerified"] = json!(false);
    value["reviewAuthorityGranted"] = json!(false);
    Ok((value, prepared))
}

pub(super) fn read_review_guarded(
    workspace: &Path,
    project: &str,
    event_id: &str,
    expected: Option<(u64, &str)>,
    keep_running: &dyn Fn() -> Result<(), String>,
) -> Result<Value, String> {
    read_review_using(
        workspace,
        project,
        event_id,
        expected,
        keep_running,
        catdesk_wake::runtime::diagnosed_sent_snapshot,
    )
}

fn manual_wake_response_attribution(
    workspace: &Path,
    delivery: &catdesk_wake::store::Delivery,
) -> Result<Option<Value>, String> {
    let event = &delivery.event;
    let Some(metadata) = event
        .wake_metadata()?
        .filter(|metadata| metadata.purpose == catdesk_wake::protocol::WakePurpose::ManualEndTurn)
    else {
        return Ok(None);
    };
    let project = &event.project_id;
    let record = crate::web_work_state::WorkLedger::record_for_event(
        workspace,
        project,
        &metadata.source_event_id,
    )?
    .ok_or("WEB_REVIEW_TASK_BINDING_REQUIRED")?;
    let assignment = record
        .task_assignment
        .as_ref()
        .ok_or("WEB_REVIEW_TASK_BINDING_REQUIRED")?;
    let expected = crate::wake_protocol_client::registered_manual_wake_message(
        project,
        &record.request_id,
        &assignment.task_id,
        &record.event_id,
        &metadata.source_turn_id,
    );
    if event.message != expected {
        return Err("WEB_REVIEW_TASK_BINDING_CHANGED".into());
    }
    Ok(Some(json!({
        "basis":"WORK_ASSIGNMENT_AND_EXACT_MANUAL_WAKE_MESSAGE",
        "projectId":project,"requestId":record.request_id,"sourceEventId":record.event_id,
        "sourceTurnId":metadata.source_turn_id,"taskId":assignment.task_id,
        "assignmentSha256":assignment.assignment_sha256,"scopeSha256":assignment.scope_sha256,
        "executionVerified":false
    })))
}

fn read_review_using<F>(
    workspace: &Path,
    project: &str,
    event_id: &str,
    expected: Option<(u64, &str)>,
    keep_running: &dyn Fn() -> Result<(), String>,
    snapshotter: F,
) -> Result<Value, String>
where
    F: FnOnce(
        &catdesk_wake::store::Store,
        &str,
        &catdesk_wake::protocol::Target,
        &str,
        &dyn Fn() -> Result<(), String>,
    ) -> catdesk_wake::runtime::SnapshotReadReport,
{
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
    let keep_running = || {
        keep_running()?;
        if std::time::Instant::now() >= deadline {
            return Err("WEB_REVIEW_READ_TIMEOUT".into());
        }
        Ok(())
    };
    let read_key = || {
        let target = mcp::read_web_target_guarded(workspace, project, keep_running)?;
        Ok::<_, String>(ConversationKey {
            project_id: project.into(),
            conversation_url: target.url,
            target_generation: target.generation,
        })
    };
    let key = read_key()?;
    if expected.is_some_and(|(generation, digest)| {
        key.target_generation != generation || key.target_sha256() != digest
    }) {
        return Err("WEB_REVIEW_TARGET_CHANGED".into());
    }
    let root = crate::wake_protocol_client::wake_root_for_workspace(workspace)?;
    let wake = catdesk_wake::store::Store::open(&root)?;
    let target =
        catdesk_wake::protocol::Target::new(key.target_generation, key.conversation_url.clone())?;
    let delivery = wake
        .delivery(event_id)?
        .ok_or("WEB_REVIEW_DELIVERY_REQUIRED")?;
    let receipt = delivery
        .receipt
        .as_ref()
        .ok_or("WEB_REVIEW_DELIVERY_REQUIRED")?;
    if delivery.phase != catdesk_wake::store::Phase::Sent
        || delivery.event.event_id != event_id
        || delivery.event.project_id != project
        || delivery.event.target_generation != target.generation
        || delivery.target != target
        || receipt.event_id != event_id
        || receipt.target_digest != target.digest
        || receipt.target_generation != target.generation
        || receipt.evidence != "EXACT_USER_MESSAGE_APPENDED"
        || receipt.message_digest != delivery.message_digest
        || receipt.message_digest != catdesk_wake::protocol::digest(&delivery.event.message)
    {
        return Err("WEB_REVIEW_DELIVERY_SCOPE_CHANGED".into());
    }
    catdesk_wake::development_runtime::validate_selected_target_isolation(
        workspace,
        wake.root(),
        &target.url,
    )?;
    let task_attribution = manual_wake_response_attribution(workspace, &delivery)?;
    keep_running()?;
    let report = snapshotter(&wake, project, &target, event_id, &keep_running);
    if read_key()? != key {
        return Err("WEB_REVIEW_TARGET_CHANGED".into());
    }
    if wake.delivery(event_id)?.as_ref() != Some(&delivery) {
        return Err("WEB_REVIEW_DELIVERY_SCOPE_CHANGED".into());
    }
    if manual_wake_response_attribution(workspace, &delivery)? != task_attribution {
        return Err("WEB_REVIEW_TASK_BINDING_CHANGED".into());
    }
    if let Some(reason) = report.failure {
        return Ok(json!({"action":"web_review_read", "projectId":project,
            "eventId":event_id,"target":target,"readOnly":true,"eventVerified":false,
            "status":"UNVERIFIED_EVENT_SNAPSHOT","reason":reason,
            "diagnostic":report.diagnostic,"sendAttempted":false}));
    }
    keep_running()?;
    let snapshot = report.snapshot.ok_or("WEB_REVIEW_SNAPSHOT_INVALID")?;
    // Validate the optional closed telemetry before any private snapshot may
    // leave this reader. UI markers cannot establish execution or retry rights.
    let tool_diagnostics = review_tool_diagnostics(&snapshot)?;
    match review_text(&snapshot, &receipt.message_digest) {
        Ok(text) => {
            let mut result = json!({"action":"web_review_read", "projectId":project,"eventId":event_id,
            "target":target,"readOnly":true,"response":text,"eventVerified":true,
            "diagnostic":report.diagnostic,"sendAttempted":false});
            if let Some(diagnostic) = tool_diagnostics {
                result["toolDiagnostics"] = diagnostic;
            }
            if let Some(attribution) = task_attribution {
                result["taskAttribution"] = attribution;
            }
            Ok(result)
        }
        // Explicit local reads may expose this bounded private excerpt for
        // diagnosis. It is never a status endpoint or verified event response.
        Err(reason) => Ok(json!({"action":"web_review_read", "projectId":project,
            "eventId":event_id,"target":target,"readOnly":true,"eventVerified":false,
            "status":"UNVERIFIED_EVENT_SNAPSHOT","reason":reason,
            "snapshot":snapshot,"diagnostic":report.diagnostic,"sendAttempted":false})),
    }
}

fn target_status(workspace: &Path, project_id: &str, runtime_mode: &str) -> Value {
    match mcp::operator_read_project_web_target_status(workspace, project_id) {
        Ok(Some(target)) => json!({"status":"PAIRED", "target":target, "deliveryProved":false,
            "runtimeMode":runtime_mode}),
        Ok(None) => json!({"status":"UNBOUND", "deliveryProved":false,
            "runtimeMode":runtime_mode}),
        Err(error) => json!({"status":"ATTENTION", "reason":reason(error), "deliveryProved":false,
            "runtimeMode":runtime_mode}),
    }
}

fn target_status_diagnosed(workspace: &Path, project_id: &str, runtime_mode: &str) -> Value {
    match mcp::operator_read_project_web_target_diagnosed(workspace, project_id) {
        Ok(Some(target)) => json!({"status":"PAIRED", "target":target, "deliveryProved":false,
            "runtimeMode":runtime_mode}),
        Ok(None) => json!({"status":"UNBOUND", "deliveryProved":false, "runtimeMode":runtime_mode}),
        Err(failure) => json!({"status":"ATTENTION", "reason":reason(failure.error),
            "diagnosticCode":failure.code, "deliveryProved":false, "runtimeMode":runtime_mode}),
    }
}

/// The central registry read uses the operator's validated rollover reader,
/// then projects only durable progress codes. A missing project state must not
/// create directories or a lock file merely because the registry was read.
pub(crate) fn registry_rollover_status(workspace: &Path, project: &str) -> Value {
    match rollover_status_read_only(workspace, project) {
        Ok(Some(raw)) => registry_rollover_projection(&raw),
        Ok(None) => json!({"status":"UNOBSERVED","phase":"NONE",
            "automation":{"status":"UNOBSERVED"}}),
        Err(_) => json!({"status":"UNAVAILABLE_OR_BUSY","reason":"STATE_UNAVAILABLE"}),
    }
}

pub(crate) use rollover::WorkLease as WebWorkLease;
#[cfg(all(test, windows))]
pub(crate) use rollover::native_continuation_fixture;
#[cfg(windows)]
pub(super) use rollover::onboarding::prepared_login;

pub(crate) fn acquire_web_work_lease(
    workspace: &Path,
    project: &str,
) -> Result<WebWorkLease, String> {
    rollover::acquire_web_work_lease(workspace, project)
}

fn rollover_status_read_only(workspace: &Path, project: &str) -> Result<Option<Value>, String> {
    if !catdesk_wake::protocol::valid_id(project) {
        return Err("WEB_PROJECT_INVALID".into());
    }
    let root = workspace.join(".catdesk/web-rollovers").join(project);
    match std::fs::symlink_metadata(&root) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("WEB_ROLLOVER_STATE_UNAVAILABLE".into()),
        Ok(_) => {}
    }
    rollover::status_read_only(workspace, project).map(Some)
}

fn operator_rollover_status(workspace: &Path, project: &str) -> Result<Value, String> {
    Ok(rollover_status_read_only(workspace, project)?
        .unwrap_or_else(|| json!({"projectId":project,"phase":"NONE","automation":null})))
}

fn registry_rollover_projection(raw: &Value) -> Value {
    let Some(phase) = raw.get("phase").and_then(Value::as_str) else {
        return json!({"status":"UNAVAILABLE_OR_BUSY","reason":"STATE_INVALID"});
    };
    if !matches!(
        phase,
        "NONE"
            | "PREPARED"
            | "SUBMITTING"
            | "RESPONSE_PENDING"
            | "CREATED"
            | "BOUND"
            | "CONTINUATION_QUEUED"
            | "QUARANTINED"
    ) {
        return json!({"status":"UNAVAILABLE_OR_BUSY","reason":"STATE_INVALID"});
    }
    let automation = match raw.get("automation") {
        Some(Value::Object(status)) => {
            let stage = status.get("stage").and_then(Value::as_str).unwrap_or("");
            let stage = if matches!(
                stage,
                "OBSERVATION_DISABLED"
                    | "IN_PROGRESS"
                    | "OBSERVED"
                    | "WAKE_STOPPED"
                    | "WAKE_PAUSED"
                    | "WAKE_HOST_NOT_RUNNING"
                    | "WAKE_TARGET_CHANGED"
                    | "AWAITING_BROWSER"
                    | "AWAITING_CONTEXT"
                    | "AWAITING_TARGET"
                    | "AWAITING_QUIESCENCE"
                    | "AWAITING_RESPONSE"
                    | "AWAITING_HANDOFF"
                    | "TASK_ANCHOR_REQUIRED"
                    | "HANDOFF_REQUESTED"
                    | "SOURCE_WITNESS_REQUIRED"
                    | "SUBMISSION_UNKNOWN"
                    | "QUARANTINED"
                    | "ROLLOVER_ADVANCED"
                    | "ATTENTION"
            ) {
                stage
            } else {
                "UNKNOWN_STAGE"
            };
            let reason = status
                .get("reason")
                .and_then(Value::as_str)
                .filter(|reason| {
                    !reason.is_empty()
                        && reason.len() <= 128
                        && reason
                            .bytes()
                            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
                });
            let last_failure = status
                .get("lastFailure")
                .and_then(Value::as_object)
                .and_then(|failure| {
                    let reason = failure.get("reason")?.as_str()?;
                    let tick_utc = failure.get("tickUtc")?.as_u64().filter(|tick| *tick > 0)?;
                    if reason.is_empty()
                        || reason.len() > 128
                        || !reason
                            .bytes()
                            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
                    {
                        return None;
                    }
                    Some(json!({"reason":reason,"tickUtc":tick_utc,
                        "targetGeneration":failure.get("targetGeneration").and_then(Value::as_u64),
                        "requiredAction":null}))
                });
            json!({"status":"RECORDED","stage":stage,"reason":reason,
                "tickUtc":status.get("tickUtc").and_then(Value::as_u64),
                "targetGeneration":status.get("targetGeneration").and_then(Value::as_u64),
                "lastFailure":last_failure})
        }
        Some(Value::Null) | None => json!({"status":"UNOBSERVED"}),
        _ => json!({"status":"UNAVAILABLE"}),
    };
    let meter = raw
        .get("contextMeterStatus")
        .and_then(Value::as_str)
        .filter(|value| matches!(*value, "PENDING" | "RECORDED" | "RETRY_REQUIRED"));
    let bootstrap_progress = raw
        .get("bootstrapProgress")
        .and_then(Value::as_str)
        .filter(|value| {
            matches!(
                *value,
                "TEXT_ENTRY_AUTHORIZED" | "DRAFT_READY" | "SEND_ATTEMPTED"
            )
        });
    let source_target = raw.get("source");
    let bound_target = raw.get("boundTarget").filter(|target| target.is_object());
    let request_target = raw
        .get("handoffRequest")
        .and_then(|request| request.get("source"));
    let observed_target = if matches!(phase, "BOUND" | "CONTINUATION_QUEUED") {
        bound_target.or(source_target)
    } else {
        source_target.or(request_target)
    };
    let target_generation = observed_target
        .and_then(|target| target.get("generation"))
        .and_then(Value::as_u64);
    let target_digest = observed_target
        .and_then(|target| target.get("digest"))
        .and_then(Value::as_str)
        .filter(|digest| {
            digest.len() == 64
                && digest
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        });
    let continuation_proof = raw
        .get("continuationProofStatus")
        .and_then(Value::as_str)
        .filter(|status| {
            matches!(
                *status,
                "NOT_CHECKED" | "VERIFIED" | "PENDING_OR_UNVERIFIED" | "UNAVAILABLE_OR_CHANGED"
            )
        })
        .unwrap_or("NOT_CHECKED");
    let creation_admission = raw.get("creationAdmission").map(|admission| {
        let phase = admission
            .get("phase")
            .and_then(Value::as_str)
            .filter(|phase| {
                matches!(
                    *phase,
                    "WAITING" | "ACTIVE" | "CREATION_RECORDED" | "QUARANTINED"
                )
            });
        match (admission.get("status").and_then(Value::as_str), phase) {
            (Some("DURABLE_SNAPSHOT"), Some(phase)) => json!({"status":"DURABLE_SNAPSHOT",
                "phase":phase,"waitingAhead":admission.get("waitingAhead").and_then(Value::as_u64),
                "liveOwnerVerified":false,"creationProof":false}),
            (Some("UNOBSERVED"), _) => json!({"status":"UNOBSERVED","liveOwnerVerified":false}),
            _ => json!({"status":"UNAVAILABLE","liveOwnerVerified":false}),
        }
    });
    let mut projection = json!({
        "status":if phase == "NONE" && raw.get("handoffRequest").is_none() {"NO_ROLLOVER"} else {"DURABLE_SNAPSHOT"},
        "phase":phase,
        "targetGeneration":target_generation,
        "targetDigest":target_digest,
        "reconciliationRequired":raw.get("reconciliationRequired").and_then(Value::as_bool).unwrap_or(false),
        "contextMeterStatus":meter,
        "bootstrapProgress":bootstrap_progress,
        "handoffRequested":raw.get("handoffRequest").is_some_and(Value::is_object),
        "handoffCollected":raw.get("handoffRequest").and_then(|request| request.get("handoffCollected")).and_then(Value::as_bool),
        "continuationProved":phase == "CONTINUATION_QUEUED" && continuation_proof == "VERIFIED" && raw.get("continuationProved") == Some(&Value::Bool(true)),
        "continuationProofStatus":continuation_proof,
        "automation":automation,
        "creationAdmission":creation_admission,
    });
    if let Some(disposition) = raw.get("operatorDisposition") {
        projection["operatorDisposition"] = if disposition.get("status").and_then(Value::as_str)
            == Some("ABANDONED_UNKNOWN_NO_REPLAY")
            && disposition
                .get("resolutionId")
                .and_then(Value::as_str)
                .is_some_and(catdesk_wake::protocol::valid_id)
            && disposition.get("providerOutcome").and_then(Value::as_str) == Some("UNKNOWN")
            && disposition
                .get("complete")
                .and_then(Value::as_bool)
                .is_some()
        {
            json!({"status":"ABANDONED_UNKNOWN_NO_REPLAY","resolutionId":disposition["resolutionId"],
                "complete":disposition["complete"],"providerOutcome":"UNKNOWN","replayAllowed":false})
        } else {
            json!({"status":"UNAVAILABLE_OR_CHANGED","replayAllowed":false})
        };
    }
    projection
}

pub(crate) fn read_status(workspace: &Path) -> Result<Value, String> {
    read_status_projection(workspace, true)
}

pub(crate) fn read_summary(workspace: &Path) -> Result<Value, String> {
    read_status_projection(workspace, false)
}

fn read_status_projection(workspace: &Path, include_legacy_details: bool) -> Result<Value, String> {
    let workspace = workspace
        .canonicalize()
        .map_err(|_| "WEB_SCOPE: control workspace is unavailable")?;
    let runtime_mode = crate::wake_protocol_client::wake_runtime_mode_for_workspace(&workspace)?;
    let registry =
        AutonomousProjectRegistryStoreV1::open_read_only(workspace.join(".catdesk/projects"))
            .and_then(|store| store.load_registry())
            .map_err(|_| "WEB_SCOPE: control registry is unavailable")?;
    let web_projects =
        mcp::web_project_registry_status(&workspace, &json!({"projects":&registry.projects}));
    let retired_projects: Vec<_> = registry
        .retired_projects
        .iter()
        .map(|retired| {
            json!({
                "projectId":retired.project.project_id,
                "retirementId":retired.retirement_id,
                "retiredUtc":retired.retired_utc,
                "workspacePreserved":true,
                "historyPreserved":true
            })
        })
        .collect();
    let mut report = json!({"action":"web_status", "readOnly":true,
        "runtimeMode":runtime_mode, "webProjects":web_projects,"retiredProjects":retired_projects,
        "meaning":"Per-project registration and paired Wake readback. Browser authentication, delivery and continuation require their own receipts."});
    if !include_legacy_details {
        return Ok(report);
    }
    let projects: Vec<_> = registry
        .projects
        .iter()
        .map(|project| {
            let stored = serde_json::to_value(project).unwrap_or(Value::Null);
            json!({
                "projectId":project.project_id,
                "workspace":project.workspace,
                "nativeThreadId":project.codex_thread_id,
                "registeredConversationUrl":project.chatgpt_target_url,
                "conversationHistory":stored.get("chatgptTargetHistory"),
                "wake":target_status(&workspace, &project.project_id, runtime_mode),
                "context":context_status(&workspace,&project.project_id),
                "rollover":operator_rollover_status(&workspace,&project.project_id)
                    .unwrap_or_else(|_| json!({"status":"UNAVAILABLE_OR_BUSY"})),
                "initialization":rollover::onboarding::status(&workspace,&project.project_id)
                    .unwrap_or_else(|_| json!({"status":"UNAVAILABLE_OR_BUSY"})),
            })
        })
        .collect();
    report["projects"] = json!(projects);
    Ok(report)
}

#[derive(Clone, Copy)]
enum ProjectBrowserAction {
    Inspect,
    Login { preflight_only: bool },
}

fn inspect_project_browser(workspace: &Path, project: &str) -> Result<Value, String> {
    project_browser_action(workspace, project, ProjectBrowserAction::Inspect)
}

fn project_browser_action(
    workspace: &Path,
    project: &str,
    action: ProjectBrowserAction,
) -> Result<Value, String> {
    use crate::delegated::autonomy_projects::PreparedProjectScopeV1;
    // The development inspector retains its separate production-isolation
    // preflight. Never select the installed profile as its implicit fallback.
    if crate::wake_protocol_client::wake_runtime_mode_for_workspace(workspace)? != "INSTALLED_STORE"
    {
        return Err("WEB_BROWSER_INSTALLED_SCOPE_REQUIRED".into());
    }
    let prepared = PreparedProjectScopeV1::resolve(workspace, project)
        .map_err(|_| "WEB_BROWSER_PROJECT_UNAVAILABLE")?;
    let lease = acquire_web_work_lease(workspace, project)?;
    let paired = mcp::operator_read_project_web_target(workspace, project)
        .map_err(|_| "WEB_BROWSER_PAIRED_TARGET_REQUIRED")?
        .ok_or("WEB_BROWSER_PAIRED_TARGET_REQUIRED")?;
    let target = catdesk_wake::protocol::Target::new(paired.generation, paired.url)?;
    let guard = || {
        lease.check_target(&target)?;
        mcp::with_current_project_web_target(
            workspace,
            project,
            target.generation,
            &target.digest,
            |_, current| {
                prepared
                    .revalidate_registration()
                    .map_err(|_| "WEB_BROWSER_REGISTRATION_CHANGED")?;
                if current.url != target.url {
                    return Err("WEB_BROWSER_TARGET_CHANGED".into());
                }
                Ok(())
            },
        )
    };
    guard()?;
    let wake = catdesk_wake::store::Store::open(
        &crate::wake_protocol_client::wake_root_for_workspace(workspace)?,
    )?;
    match action {
        ProjectBrowserAction::Inspect => {
            catdesk_wake::runtime::inspect_registered_readiness(&wake, project, &target, &guard)
        }
        ProjectBrowserAction::Login { preflight_only } => {
            catdesk_wake::runtime::login_registered_profile(
                &wake,
                project,
                &target,
                preflight_only,
                &guard,
            )
        }
    }
}

pub(crate) async fn execute(action: WebAction, workspace: &Path) -> Result<Value, String> {
    let workspace = workspace
        .canonicalize()
        .map_err(|_| "WEB_SCOPE: control workspace is unavailable")?;
    match action {
        WebAction::RegisterProject {
            project_id,
            workspace: project_workspace,
            git_identity,
        } => {
            let runtime_mode =
                crate::wake_protocol_client::wake_runtime_mode_for_workspace(&workspace)?;
            let registry =
                AutonomousProjectRegistryStoreV1::open(workspace.join(".catdesk/projects"))
                    .map_err(|_| "WEB_PROJECT_REGISTRY_UNAVAILABLE")?;
            let project = registry
                .register_web_only_project(
                    &workspace,
                    &project_id,
                    &project_workspace,
                    &git_identity,
                )
                .map_err(|_| "WEB_PROJECT_REGISTER_REFUSED")?;
            Ok(json!({
                "action":"web_project_register", "status":"REGISTERED_WEB_ONLY",
                "projectId":project.project_id, "workspace":project.workspace,
                "gitIdentity":project.git_identity,
                "verificationProfile":project.verification_profile,
                "nativeThreadId":project.codex_thread_id,
                "targetUnbound":true, "runtimeMode":runtime_mode,
                "nativeSessionAction":"NONE", "wakeAction":"NONE",
            }))
        }
        WebAction::Status => read_status(&workspace),
        WebAction::BrowserInspect { project_id } => {
            inspect_project_browser(&workspace, &project_id)
        }
        WebAction::BrowserLogin {
            project_id,
            preflight_only,
        } => project_browser_action(
            &workspace,
            &project_id,
            ProjectBrowserAction::Login { preflight_only },
        ),
        WebAction::RetireProject {
            project_id,
            retirement_id,
            expected_generation,
            expected_digest,
        } => retirement::retire(
            &workspace,
            &project_id,
            &retirement_id,
            expected_generation,
            expected_digest.as_deref(),
        ),
        WebAction::ReadTarget { project_id } => {
            let runtime_mode =
                crate::wake_protocol_client::wake_runtime_mode_for_workspace(&workspace)?;
            Ok(json!({
                "action":"web_target_read", "projectId":project_id,
                "readOnly":true, "runtimeMode":runtime_mode,
                "wake":target_status_diagnosed(&workspace, &project_id, runtime_mode),
            }))
        }
        WebAction::BindTarget {
            project_id,
            conversation_url,
            expected_sha256,
            expected_generation,
        } => {
            let runtime_mode =
                crate::wake_protocol_client::wake_runtime_mode_for_workspace(&workspace)?;
            let target = mcp::operator_bind_project_web_target(
                &workspace,
                &project_id,
                &conversation_url,
                expected_sha256.as_deref(),
                expected_generation,
            )
            .map_err(|error| format!("WEB_TARGET: {}", reason(error)))?;
            Ok(
                json!({"action":"web_target_bind", "status":"PAIRED", "target":target,
                "runtimeMode":runtime_mode, "deliveryProved":false, "browserAction":"NONE"}),
            )
        }
        WebAction::ContextStatus { project_id } => Ok(context_status(&workspace, &project_id)),
        WebAction::ContextReceipts { project_id } => {
            receipts::reconcile(&workspace, &project_id, &|| Ok(()))
        }
        WebAction::ContextCapture { project_id } => {
            crate::web_context_control::capture_current(&workspace, &project_id).await
        }
        WebAction::ReviewRead {
            project_id,
            event_id,
        } => read_review(&workspace, &project_id, &event_id),
        WebAction::ReviewInspectResponse {
            project_id,
            event_id,
        } => inspect_review_response(
            &workspace,
            &project_id,
            &event_id,
            TaskObservation::SentResponse,
        ),
        WebAction::ReviewInspectHistoryTrace {
            project_id,
            event_id,
        } => inspect_review_response(
            &workspace,
            &project_id,
            &event_id,
            TaskObservation::HistoricalTrace,
        ),
        WebAction::ReviewInspectHistoryResponse {
            project_id,
            event_id,
        } => inspect_review_response(
            &workspace,
            &project_id,
            &event_id,
            TaskObservation::HistoricalResponse,
        ),
        WebAction::ReviewInspectSubmission {
            project_id,
            event_id,
        } => inspect_review_response(
            &workspace,
            &project_id,
            &event_id,
            TaskObservation::PendingSubmission,
        ),
        WebAction::ReviewReconcileSubmission {
            project_id,
            event_id,
        } => inspect_review_response(
            &workspace,
            &project_id,
            &event_id,
            TaskObservation::ReconcileSubmission,
        ),
        WebAction::ReviewInspectAppMenu {
            project_id,
            event_id,
        } => inspect_review_response(&workspace, &project_id, &event_id, TaskObservation::AppMenu),
        WebAction::ReviewInspectTrace {
            project_id,
            event_id,
        } => inspect_review_response(&workspace, &project_id, &event_id, TaskObservation::Trace),
        WebAction::ReviewReobserve {
            project_id,
            event_id,
        } => review::reobserve(&workspace, &project_id, &event_id),
        WebAction::ReviewReconcile {
            project_id,
            event_id,
        } => review::reconcile(&workspace, &project_id, &event_id),
        WebAction::ReviewDiagnose {
            project_id,
            event_id,
        } => review::diagnose(&workspace, &project_id, &event_id),
        WebAction::ReviewAuthorization {
            project_id,
            operation,
            input_file,
        } => crate::web_work::review_action(
            &workspace,
            &operation,
            read_work_input(&input_file, &project_id)?,
        ),
        WebAction::ReviewRoutePreflight {
            project_id,
            request_id,
        } => crate::web_work::review_route_preflight(&workspace, &project_id, &request_id),
        WebAction::WorkRequest {
            project_id,
            input_file,
        } => crate::web_work::request(&workspace, read_work_input(&input_file, &project_id)?),
        WebAction::WorkDeliver {
            project_id,
            request_id,
        } => crate::web_work::deliver(&workspace, &project_id, &request_id),
        WebAction::WorkLane {
            project_id,
            request_id,
            action,
        } => {
            crate::web_work::transition_execution_lane(&workspace, &project_id, &request_id, action)
        }
        WebAction::WorkManualWakeDeliverNext { project_id } => {
            crate::web_work::deliver_next_manual_wake(&workspace, &project_id)
        }
        WebAction::WorkManualWakeDeliver {
            project_id,
            request_id,
            call_id,
            event_id,
            retire_expired,
            expiry_refusal_sha256,
            recovery,
        } => {
            if let Some(sha) = expiry_refusal_sha256 {
                if !retire_expired || recovery.is_some() {
                    return Err("WEB_WORK_ARGUMENTS_INVALID".into());
                }
                return crate::web_work::retire_manual_wake_refusal(
                    &workspace,
                    &project_id,
                    &request_id,
                    &call_id,
                    &event_id,
                    Some(&sha),
                );
            }
            if let Some((kind, hash)) = recovery {
                return crate::web_work::recover_manual_wake(
                    &workspace,
                    &project_id,
                    &request_id,
                    &call_id,
                    &event_id,
                    kind,
                    &hash,
                );
            }
            let operation = if retire_expired {
                crate::web_work::retire_expired_manual_wake
            } else {
                crate::web_work::deliver_manual_wake
            };
            operation(&workspace, &project_id, &request_id, &call_id, &event_id)
        }
        WebAction::WorkInspect {
            project_id,
            request_id,
        } => crate::web_work::inspect_delivery(&workspace, &project_id, &request_id),
        WebAction::WorkResponse {
            project_id,
            request_id,
        } => crate::web_work::observe_response(&workspace, &project_id, &request_id),
        WebAction::WorkReconcile {
            project_id,
            request_id,
        } => crate::web_work::reconcile_delivery(&workspace, &project_id, &request_id),
        WebAction::WorkRetryPreSubmit {
            project_id,
            request_id,
            expected_delivery_sha256,
            timeout_evidence,
        } => {
            if let Some((path, proof_hash)) = timeout_evidence {
                let bytes = read_input_bytes(&path)?;
                if bytes.len() > 16 * 1024 {
                    return Err("WEB_INPUT_TOO_LARGE".into());
                }
                crate::web_work::retry_pre_submit_with_timeout(
                    &workspace,
                    &project_id,
                    &request_id,
                    &expected_delivery_sha256,
                    &bytes,
                    &proof_hash,
                )
            } else {
                crate::web_work::retry_pre_submit(
                    &workspace,
                    &project_id,
                    &request_id,
                    &expected_delivery_sha256,
                )
            }
        }
        WebAction::WorkResolve {
            project_id,
            input_file,
        } => crate::web_work::resolve(&workspace, read_work_input(&input_file, &project_id)?),
        WebAction::WorkAssociate {
            project_id,
            input_file,
            assignment_file,
        } => crate::web_work::associate(
            &workspace,
            read_work_input(&input_file, &project_id)?,
            &assignment_file,
        ),
        WebAction::WorkAssignmentPreflight {
            project_id,
            assignment_file,
        } => {
            let project =
                crate::delegated::autonomy_projects::resolve_registered_project_from_control_root(
                    &workspace,
                    &project_id,
                )
                .map_err(|_| "PROJECT_TASK_REGISTRATION_UNAVAILABLE")?;
            crate::project_mcp_task::preflight_fresh_assignment(&project, &assignment_file)
        }
        WebAction::WorkResumePrepare {
            project_id,
            input_file,
        } => {
            crate::web_work::resume_prepare(&workspace, read_work_input(&input_file, &project_id)?)
        }
        WebAction::WorkContext {
            project_id,
            operation,
            input_file,
        } => crate::web_work::context_action(
            &workspace,
            read_work_input(&input_file, &project_id)?,
            &operation,
        ),
        WebAction::WorkExecutionPermission {
            project_id,
            input_file,
            revoke,
            allow_manual_wake,
            allow_git_checkpoint,
            allow_git_sync,
            native_queue_task_id,
        } => {
            let input = read_work_input(&input_file, &project_id)?;
            if native_queue_task_id.is_some() || allow_git_checkpoint || allow_git_sync {
                crate::web_work::execution_permission_with_git_capabilities(
                    &workspace,
                    input,
                    revoke,
                    allow_manual_wake,
                    native_queue_task_id.as_deref(),
                    allow_git_checkpoint,
                    allow_git_sync,
                )
            } else if allow_manual_wake {
                crate::web_work::execution_permission_with_manual_wake(
                    &workspace, input, revoke, true,
                )
            } else {
                crate::web_work::execution_permission(&workspace, input, revoke)
            }
        }
        WebAction::ContextConfigure {
            project_id,
            input_file,
        } => {
            let key = paired_key(&workspace, &project_id)?;
            let policy: ContextPressurePolicy = read_input(&input_file)?;
            crate::web_context_control::configure(
                &workspace,
                json!({"projectId":project_id,"expectedTargetGeneration":key.target_generation,
                    "expectedTargetSha256":key.target_sha256(),"policy":policy}),
            )
        }
        WebAction::ContextObserve {
            project_id,
            input_file,
        } => {
            let input: ContextInput = read_input(&input_file)?;
            let key = paired_key(&workspace, &project_id)?;
            if input.schema_version != 1
                || input.key != key
                || input.events.is_empty()
                || input.events.len() > 512
            {
                return Err("WEB_CONTEXT_INPUT_SCOPE_INVALID".into());
            }
            for event in &input.events {
                crate::web_conversation_context::validate_observation(event.observation())?;
            }
            mcp::with_current_project_web_target(
                &workspace,
                &project_id,
                key.target_generation,
                &key.target_sha256(),
                |control, _| {
                    let store =
                        WebContextStore::open_nonblocking(control.join(".catdesk/web-context"))?;
                    let previous = store.active_key(&project_id)?;
                    store.bind_observed_target(key.clone(), previous.as_ref())?;
                    let pressure = store.record_observation_batch(
                        &key,
                        input.events.iter().map(ContextEvent::observation),
                    )?;
                    Ok(json!({"action":"web_context_observe","pressure":pressure,
                        "originAuthenticated":false,"pairedTargetVerified":true,
                        "rawTextPersisted":false,"browserAction":"NONE","hostStarted":false}))
                },
            )
        }
        WebAction::RolloverStatus { project_id } => {
            operator_rollover_status(&workspace, &project_id)
        }
        WebAction::RolloverHandoffRequest {
            project_id,
            source_task_id,
        } => rollover::request_handoff(&workspace, &project_id, &source_task_id),
        WebAction::RolloverHandoffCollect { project_id } => {
            rollover::collect_handoff(&workspace, &project_id)
        }
        WebAction::RolloverDeliverHandoff { project_id } => {
            rollover::deliver_handoff(&workspace, &project_id)
        }
        WebAction::RolloverReobserveHandoff { project_id } => {
            rollover::reobserve_handoff(&workspace, &project_id)
        }
        WebAction::InitializePrepare {
            project_id,
            intent_id,
            input_file,
        } => rollover::onboarding::prepare(
            &workspace,
            &project_id,
            &intent_id,
            read_input(&input_file)?,
        ),
        WebAction::InitializeExecute { project_id } => {
            rollover::onboarding::execute(&workspace, &project_id, &|| Ok(()))
        }
        WebAction::InitializeStatus { project_id } => {
            rollover::onboarding::status(&workspace, &project_id)
        }
        WebAction::InitializeRecover {
            project_id,
            input_file,
            execute,
        } => rollover::onboarding::recover(
            &workspace,
            &project_id,
            read_input(&input_file)?,
            execute,
            &|| Ok(()),
        ),
        WebAction::RolloverPrepare {
            project_id,
            handoff_file,
        } => rollover::prepare(
            &workspace,
            &project_id,
            rollover::read_handoff(&handoff_file)?,
        ),
        WebAction::RolloverExecute { project_id } => rollover::execute(&workspace, &project_id),
        WebAction::RolloverDeliverContinuation { project_id } => {
            rollover::deliver_continuation(&workspace, &project_id)
        }
        WebAction::RolloverReobserveContinuation { project_id } => {
            rollover::reobserve_continuation(&workspace, &project_id)
        }
        WebAction::RolloverAcceptInitialization {
            project_id,
            expected_intent_id,
            expected_target_generation,
            expected_target_sha256,
            acknowledgement,
        } => rollover::accept_initialization(
            &workspace,
            &project_id,
            &expected_intent_id,
            expected_target_generation,
            &expected_target_sha256,
            &acknowledgement,
        ),
        WebAction::RolloverInspectDraft {
            project_id,
            expected_intent_id,
        } => rollover::inspect_draft(&workspace, &project_id, &expected_intent_id),
        WebAction::RolloverInspectQuarantine {
            project_id,
            expected_intent_id,
        } => rollover::inspect_quarantine(&workspace, &project_id, &expected_intent_id),
        WebAction::RolloverArchiveDraft {
            project_id,
            expected_intent_id,
        } => rollover::archive_draft(&workspace, &project_id, &expected_intent_id),
        WebAction::RolloverRepairDraft {
            project_id,
            expected_intent_id,
            expected_raw_digest,
        } => rollover::repair_draft(
            &workspace,
            &project_id,
            &expected_intent_id,
            &expected_raw_digest,
        ),
        WebAction::RolloverQuarantine {
            project_id,
            expected_intent_id,
            observed_conversation_url,
        } => rollover::quarantine(
            &workspace,
            &project_id,
            &expected_intent_id,
            &observed_conversation_url,
        ),
        WebAction::RolloverDispositionPrepare {
            project_id,
            expected_intent_id,
            resolution_id,
            acknowledgement,
        } => rollover::prepare_quarantine_disposition(
            &workspace,
            &project_id,
            &expected_intent_id,
            &resolution_id,
            &acknowledgement,
        ),
        WebAction::RolloverDispositionConfirm {
            project_id,
            expected_intent_id,
            resolution_id,
            acknowledgement,
            confirmation_token,
        } => rollover::confirm_quarantine_disposition(
            &workspace,
            &project_id,
            &expected_intent_id,
            &resolution_id,
            &confirmation_token,
            &acknowledgement,
        ),
        WebAction::AutoTick { project_id } => auto::tick_project(&workspace, &project_id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ordinary_reconcile_selects_only_an_existing_request_without_send_overrides() {
        let base = args(&[
            "operator",
            "web",
            "work",
            "reconcile",
            "--project-id",
            "alpha",
            "--request-id",
            "request-a",
        ]);
        assert!(matches!(parse(&base), Ok(WebAction::WorkReconcile { .. })));
        let mut response_args = base.clone();
        response_args[3] = "response".into();
        assert!(matches!(
            parse(&response_args),
            Ok(WebAction::WorkResponse { .. })
        ));
        for flag in [
            "--force",
            "--message",
            "--conversation-url",
            "--execution-key",
            "--event-id",
            "--send",
        ] {
            let mut changed = base.clone();
            changed.extend(args(&[flag, "foreign"]));
            assert!(parse(&changed).is_err());
        }
    }
    #[test]
    fn ordinary_retry_requires_exact_delivery_cas_and_has_no_force_or_send_options() {
        let mut base = args(&[
            "operator",
            "web",
            "work",
            "retry-pre-submit",
            "--project-id",
            "alpha",
            "--request-id",
            "request-a",
            "--expected-delivery-sha256",
        ]);
        base.push("a".repeat(64));
        assert!(matches!(
            parse(&base),
            Ok(WebAction::WorkRetryPreSubmit { .. })
        ));
        assert!(parse(&base[..base.len() - 2]).is_err());
        for option in [
            "--force",
            "--message",
            "--event-id",
            "--conversation-url",
            "--workspace",
            "--execution-key",
            "--send",
        ] {
            let mut changed = base.clone();
            changed.extend(args(&[option, "unapproved"]));
            assert!(parse(&changed).is_err());
        }
        for hash in ["A".repeat(64), "a".repeat(63), "../foreign".into()] {
            let mut changed = base.clone();
            *changed.last_mut().unwrap() = hash;
            assert!(parse(&changed).is_err());
        }
    }

    #[test]
    fn ordinary_retry_timeout_proof_requires_both_frozen_file_and_hash() {
        let mut base = args(&[
            "operator",
            "web",
            "work",
            "retry-pre-submit",
            "--project-id",
            "alpha",
            "--request-id",
            "request-a",
            "--expected-delivery-sha256",
        ]);
        base.push("a".repeat(64));
        let mut complete = base.clone();
        complete.extend(args(&[
            "--timeout-evidence-file",
            "proof.json",
            "--expected-timeout-evidence-sha256",
        ]));
        complete.push("b".repeat(64));
        assert!(
            matches!(parse(&complete),Ok(WebAction::WorkRetryPreSubmit {timeout_evidence:Some((file,hash)),..})
            if file == Path::new("proof.json") && hash == "b".repeat(64))
        );
        for extra in [
            args(&["--timeout-evidence-file", "proof.json"]),
            args(&["--expected-timeout-evidence-sha256", &"b".repeat(64)]),
            args(&[
                "--timeout-evidence-file",
                "proof.json",
                "--expected-timeout-evidence-sha256",
                &"B".repeat(64),
            ]),
            args(&[
                "--timeout-evidence-file",
                "proof\n.json",
                "--expected-timeout-evidence-sha256",
                &"b".repeat(64),
            ]),
        ] {
            let mut changed = base.clone();
            changed.extend(extra);
            assert!(parse(&changed).is_err());
        }
        complete.extend(args(&["--send", "true"]));
        assert!(parse(&complete).is_err());
    }

    #[test]
    fn browser_inspection_accepts_only_registered_project_selector() {
        let base = args(&[
            "operator",
            "web",
            "browser",
            "inspect",
            "--project-id",
            "alpha",
        ]);
        assert!(
            matches!(parse(&base), Ok(WebAction::BrowserInspect { project_id }) if project_id == "alpha")
        );
        for option in [
            "--conversation-url",
            "--profile",
            "--request-id",
            "--seconds",
            "--input-file",
            "--runtime",
            "--workspace",
        ] {
            let mut changed = base.clone();
            changed.extend(args(&[option, "unapproved"]));
            assert!(parse(&changed).is_err(), "{option}");
        }
        let mut duplicate = base.clone();
        duplicate.extend(args(&["--project-id", "beta"]));
        assert!(parse(&duplicate).is_err());
        assert!(parse(&base[..4]).is_err());
    }

    #[test]
    fn browser_login_requires_exact_registered_project_and_closed_action() {
        for verb in ["login", "login-preflight"] {
            let base = args(&["operator", "web", "browser", verb, "--project-id", "alpha"]);
            assert!(
                matches!(parse(&base), Ok(WebAction::BrowserLogin { project_id, preflight_only })
                if project_id == "alpha" && preflight_only == (verb == "login-preflight"))
            );
            for option in [
                "--conversation-url",
                "--profile",
                "--seconds",
                "--runtime",
                "--workspace",
                "--input-file",
            ] {
                let mut changed = base.clone();
                changed.extend(args(&[option, "unapproved"]));
                assert!(parse(&changed).is_err(), "{option}");
            }
            let mut duplicate = base.clone();
            duplicate.extend(args(&["--project-id", "beta"]));
            assert!(parse(&duplicate).is_err());
            let mut execute = base.clone();
            execute.push("--execute".into());
            assert!(parse(&execute).is_err());
            assert!(parse(&base[..4]).is_err());
        }
    }

    #[test]
    fn work_inspection_requires_existing_request_without_message_or_route_override() {
        let base = args(&[
            "operator",
            "web",
            "work",
            "inspect",
            "--project-id",
            "alpha",
            "--request-id",
            "existing-one",
        ]);
        assert!(
            matches!(parse(&base), Ok(WebAction::WorkInspect { project_id, request_id }) if project_id == "alpha" && request_id == "existing-one")
        );
        for option in [
            "--event-id",
            "--message",
            "--delivery-file",
            "--conversation-url",
            "--force",
            "--input-file",
            "--workspace",
            "--profile",
            "--execution-key",
        ] {
            let mut invalid = base.clone();
            invalid.extend(args(&[option, "unapproved"]));
            assert!(parse(&invalid).is_err());
        }
        assert!(parse(&base[..base.len() - 2]).is_err());
    }

    #[test]
    fn first_conversation_commands_require_frozen_context_and_refuse_source_or_destination_override()
     {
        let command = args(&[
            "operator",
            "web",
            "initialize",
            "prepare",
            "--project-id",
            "first",
            "--intent-id",
            "initial-first",
            "--input-file",
            "context.json",
        ]);
        assert!(
            matches!(parse(&command).unwrap(),WebAction::InitializePrepare{ project_id,intent_id,.. } if project_id=="first" && intent_id=="initial-first")
        );
        for index in [4, 6, 8] {
            let mut missing = command.clone();
            missing.drain(index..index + 2);
            assert!(parse(&missing).is_err());
        }
        for verb in ["execute", "status"] {
            let command = args(&[
                "operator",
                "web",
                "initialize",
                verb,
                "--project-id",
                "first",
            ]);
            assert!(parse(&command).is_ok());
            for option in [
                "--url",
                "--message",
                "--force",
                "--source-task-id",
                "--predecessor",
            ] {
                let mut changed = command.clone();
                changed.extend(args(&[option, "foreign"]));
                assert!(parse(&changed).is_err());
            }
        }
    }

    #[test]
    fn initialization_recovery_requires_frozen_input_and_explicit_commit() {
        let base = args(&[
            "operator",
            "web",
            "initialize",
            "recover",
            "--project-id",
            "first",
            "--input-file",
            "recovery.json",
        ]);
        assert!(matches!(
            parse(&base).unwrap(),
            WebAction::InitializeRecover { execute: false, .. }
        ));
        let mut commit = base.clone();
        commit.push("--execute".into());
        assert!(matches!(
            parse(&commit).unwrap(),
            WebAction::InitializeRecover { execute: true, .. }
        ));
        commit.push("--execute".into());
        assert!(parse(&commit).is_err());
        assert!(parse(&base[..6]).is_err());
        for option in ["--url", "--force", "--message", "--submit"] {
            let mut invalid = base.clone();
            invalid.extend(args(&[option, "foreign"]));
            assert!(parse(&invalid).is_err());
        }
        for verb in ["execute", "status"] {
            assert!(
                parse(&args(&[
                    "operator",
                    "web",
                    "initialize",
                    verb,
                    "--project-id",
                    "first",
                    "--execute"
                ]))
                .is_err()
            );
        }
    }

    #[test]
    fn rollover_continuation_commands_select_only_registered_project_not_caller_payload() {
        for verb in ["deliver-continuation", "reobserve-continuation"] {
            let command = args(&["operator", "web", "rollover", verb, "--project-id", "alpha"]);
            let parsed = parse(&command).unwrap();
            assert!(matches!(parsed,
                WebAction::RolloverDeliverContinuation { project_id }
                | WebAction::RolloverReobserveContinuation { project_id } if project_id == "alpha"));
            for extra in [
                ["--event-id", "foreign"],
                ["--message", "altered"],
                ["--url", "https://chatgpt.com/c/foreign"],
            ] {
                let mut changed = command.clone();
                changed.extend(args(&extra));
                assert!(parse(&changed).is_err());
            }
        }
    }

    #[test]
    fn scoped_handoff_commands_select_only_the_registered_project_journal() {
        for verb in ["deliver-handoff", "reobserve-handoff"] {
            let command = args(&["operator", "web", "rollover", verb, "--project-id", "alpha"]);
            assert!(matches!(
                parse(&command).unwrap(),
                WebAction::RolloverDeliverHandoff { project_id }
                | WebAction::RolloverReobserveHandoff { project_id } if project_id == "alpha"
            ));
            for option in [
                "--event-id",
                "--message",
                "--url",
                "--source-task-id",
                "--force",
            ] {
                let mut invalid = command.clone();
                invalid.extend(args(&[option, "caller-supplied"]));
                assert!(parse(&invalid).is_err(), "{verb} {option}");
            }
        }
    }

    #[test]
    fn fresh_initialization_command_requires_explicit_identity_and_has_no_force_or_payload() {
        let command = args(&[
            "operator",
            "web",
            "rollover",
            "accept-initialization",
            "--project-id",
            "alpha",
            "--expected-intent-id",
            "intent-a",
            "--expected-target-generation",
            "2",
            "--expected-target-sha256",
            &"a".repeat(64),
            "--acknowledgement",
            "NEW_TASKS_ONLY_PRESERVE_PREDECESSOR_OWNERS",
        ]);
        assert!(
            matches!(parse(&command).unwrap(), WebAction::RolloverAcceptInitialization {
            project_id, expected_target_generation: 2, .. } if project_id == "alpha")
        );
        for index in [6, 8, 10, 12] {
            let mut missing = command.clone();
            missing.drain(index..index + 2);
            assert!(parse(&missing).is_err());
        }
        for extra in [
            ["--force", "true"],
            ["--message", "new payload"],
            ["--url", "https://chatgpt.com/c/foreign"],
        ] {
            let mut changed = command.clone();
            changed.extend(args(&extra));
            assert!(parse(&changed).is_err());
        }
    }

    #[test]
    fn review_tool_markers_are_closed_optional_ui_telemetry_without_execution_authority() {
        assert_eq!(review_tool_diagnostics(&json!({})).unwrap(), None);
        let value = json!({"schemaVersion":1,"basis":"VISIBLE_UI_MARKERS_ONLY_NOT_EXECUTION_RECEIPT",
            "scope":"EXACT_USER_EXCHANGE","selectorCoverage":"KNOWN_MARKERS_ONLY",
            "callMarkers":2,"resultMarkers":1,"errorMarkers":1,"busyMarkers":0,"countOverflow":false});
        assert_eq!(
            review_tool_diagnostics(&json!({"toolDiagnostics":value})).unwrap(),
            Some(value.clone())
        );
        for (field, changed) in [
            ("callMarkers", json!(true)),
            ("callMarkers", json!(65)),
            ("schemaVersion", json!(true)),
            ("scope", json!("OTHER_CHAT")),
            ("countOverflow", json!(0)),
            ("arguments", json!("PRIVATE_KEY")),
        ] {
            let mut invalid = value.clone();
            invalid[field] = changed;
            assert_eq!(
                review_tool_diagnostics(&json!({"toolDiagnostics":invalid})).unwrap_err(),
                "WEB_REVIEW_TOOL_DIAGNOSTICS_INVALID"
            );
        }
        let unavailable = json!({"status":"UNAVAILABLE","reason":"UI_MARKERS_UNPROVEN",
            "basis":"VISIBLE_UI_MARKERS_ONLY_NOT_EXECUTION_RECEIPT"});
        assert_eq!(
            review_tool_diagnostics(&json!({"toolDiagnostics":unavailable})).unwrap(),
            Some(unavailable)
        );
    }
    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| (*v).into()).collect()
    }

    #[cfg(windows)]
    #[test]
    fn diagnosed_review_read_preserves_sent_evidence_and_never_promotes_timeout_text() {
        use catdesk_wake::{
            runtime::{SnapshotDiagnostic, SnapshotReadPhase, SnapshotReadReport},
            store::{Phase, Receipt, now},
        };
        let (control, _, wake, _, event) = crate::web_work::tests::assignment_fixture_for("alpha");
        wake.publish(&event).unwrap();
        let owner = wake.host_lock().unwrap();
        let delivery = wake.claim(&event, &owner).unwrap();
        wake.transition(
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
            target_generation: delivery.target.generation,
            target_digest: delivery.target.digest.clone(),
            message_digest: delivery.message_digest.clone(),
            sent_utc: now(),
            evidence: "EXACT_USER_MESSAGE_APPENDED".into(),
        };
        wake.record_exact_receipt_timer(&event.event_id, &receipt)
            .unwrap();
        wake.transition(
            &event.event_id,
            owner.owner(),
            Phase::Sent,
            Some(receipt),
            None,
        )
        .unwrap();
        drop(owner);
        let paths = [
            wake.root().join("config.json"),
            wake.root().join("control.json"),
            wake.root()
                .join(format!("deliveries/{}.json", event.event_id)),
            wake.root().join(format!("turns/{}.json", event.event_id)),
            control.join(".catdesk/projects/projects.json"),
            control.join(".catdesk/web-work/alpha.json"),
        ];
        let before: Vec<_> = paths.iter().map(|p| std::fs::read(p).unwrap()).collect();
        // Reproduce contention before browser startup. A held lock
        // consumes only the two local rechecks and never starts a reader.
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(wake.root().join("transaction.lock"))
            .unwrap();
        lock.lock().unwrap();
        let checks = std::cell::Cell::new(0);
        let busy = read_review_using(
            &control,
            "alpha",
            &event.event_id,
            None,
            &|| {
                checks.set(checks.get() + 1);
                Ok(())
            },
            |_, _, _, _, _| panic!("busy target must not start a browser"),
        );
        assert_eq!(busy.unwrap_err(), "WEB_TARGET_WAKE_CONFIG_BUSY");
        assert_eq!(checks.get(), 3);
        let held = std::cell::RefCell::new(Some(lock));
        checks.set(0);
        let result = read_review_using(
            &control,
            "alpha",
            &event.event_id,
            None,
            &|| {
                checks.set(checks.get() + 1);
                if checks.get() == 2 {
                    drop(held.borrow_mut().take());
                }
                Ok(())
            },
            |_, project, target, id, guard| {
                assert_eq!(project, "alpha");
                assert_eq!(id, event.event_id);
                assert_eq!(target, &delivery.target);
                guard().unwrap();
                SnapshotReadReport {
                    snapshot: Some(json!({"private":"never forward failure text"})),
                    failure: Some("SOURCE_SNAPSHOT_TIMEOUT".into()),
                    diagnostic: SnapshotDiagnostic {
                        phase: SnapshotReadPhase::AdapterReadyWait,
                        elapsed_millis: 90000,
                        budget_millis: 90000,
                    },
                }
            },
        )
        .unwrap();
        assert_eq!(result["eventVerified"], false);
        assert_eq!(result["reason"], "SOURCE_SNAPSHOT_TIMEOUT");
        assert_eq!(result["diagnostic"]["phase"], "ADAPTER_READY_WAIT");
        assert!(result.get("response").is_none() && result.get("snapshot").is_none());
        assert!(!result.to_string().contains("never forward"));
        let tools = json!({"status":"UNAVAILABLE","reason":"UI_MARKERS_UNPROVEN",
            "basis":"VISIBLE_UI_MARKERS_ONLY_NOT_EXECUTION_RECEIPT"});
        let snapshot = json!({"toolDiagnostics":tools,"messages":[
            {"role":"USER","text":event.message,"textComplete":true},
            {"role":"ASSISTANT","text":"Verified review body.","textComplete":true}
        ]});
        let success = read_review_using(
            &control,
            "alpha",
            &event.event_id,
            None,
            &|| Ok(()),
            |_, _, _, _, _| SnapshotReadReport {
                snapshot: Some(snapshot),
                failure: None,
                diagnostic: SnapshotDiagnostic {
                    phase: SnapshotReadPhase::Complete,
                    elapsed_millis: 10,
                    budget_millis: 90000,
                },
            },
        )
        .unwrap();
        assert_eq!(success["eventVerified"], true);
        assert_eq!(success["response"], "Verified review body.");
        assert_eq!(success["toolDiagnostics"], tools);
        for placeholder in [
            "This response couldn't load",
            "This response\ncouldn’t load",
        ] {
            let unavailable = read_review_using(
                &control,
                "alpha",
                &event.event_id,
                None,
                &|| Ok(()),
                |_, _, _, _, _| SnapshotReadReport {
                    snapshot: Some(json!({"messages":[
                        {"role":"USER","text":event.message,"textComplete":true},
                        {"role":"ASSISTANT","text":placeholder,"textComplete":true}
                    ]})),
                    failure: None,
                    diagnostic: SnapshotDiagnostic {
                        phase: SnapshotReadPhase::Complete,
                        elapsed_millis: 10,
                        budget_millis: 90000,
                    },
                },
            )
            .unwrap();
            assert_eq!(unavailable["eventVerified"], false);
            assert_eq!(unavailable["status"], "UNVERIFIED_EVENT_SNAPSHOT");
            assert_eq!(unavailable["reason"], "WEB_REVIEW_RESPONSE_LOAD_ERROR");
            assert_eq!(unavailable["sendAttempted"], false);
            assert!(unavailable.get("response").is_none());
        }
        assert!(
            read_review_using(
                &control,
                "alpha",
                &event.event_id,
                Some((delivery.target.generation + 1, &delivery.target.digest)),
                &|| Ok(()),
                |_, _, _, _, _| panic!("wrong target must refuse before any reader")
            )
            .is_err()
        );
        for (path, original) in paths.iter().zip(before) {
            assert_eq!(std::fs::read(path).unwrap(), original);
        }
    }

    #[cfg(windows)]
    #[test]
    fn review_read_attributes_exact_manual_wake_and_refuses_receipt_or_assignment_drift() {
        use catdesk_wake::{
            protocol::{WakePurpose, digest},
            runtime::{SnapshotDiagnostic, SnapshotReadPhase, SnapshotReadReport},
            store::{Delivery, Phase, Receipt, WakeIntent, now},
        };
        let (control, assignment, wake, pins, source) =
            crate::web_work::tests::assignment_fixture_for("alpha");
        wake.publish(&source).unwrap();
        let associated = crate::web_work::associate(&control, pins.clone(), &assignment).unwrap();
        let target = wake.config().unwrap().targets["alpha"].clone();
        let message = crate::wake_protocol_client::registered_manual_wake_message(
            "alpha",
            "request-a",
            "task-fixture",
            &source.event_id,
            "fixture-turn",
        );
        let event = wake
            .produce_expected_wake(
                "alpha",
                &message,
                &target,
                WakeIntent {
                    purpose: WakePurpose::ManualEndTurn,
                    source_event_id: &source.event_id,
                    source_turn_id: "fixture-turn",
                    priority: 1,
                    ttl_seconds: 600,
                },
            )
            .unwrap();
        let owner = wake.host_lock().unwrap();
        wake.claim(&event, &owner).unwrap();
        wake.transition(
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
            target_generation: target.generation,
            target_digest: target.digest.clone(),
            message_digest: digest(&message),
            sent_utc: now(),
            evidence: "EXACT_USER_MESSAGE_APPENDED".into(),
        };
        wake.transition(
            &event.event_id,
            owner.owner(),
            Phase::Sent,
            Some(receipt),
            None,
        )
        .unwrap();
        drop(owner);
        let report = || SnapshotReadReport {
            snapshot: Some(json!({"messages":[
                {"role":"USER","text":message,"textComplete":true},
                {"role":"ASSISTANT","text":"Fixture next turn.","textComplete":true}
            ]})),
            failure: None,
            diagnostic: SnapshotDiagnostic {
                phase: SnapshotReadPhase::Complete,
                elapsed_millis: 10,
                budget_millis: 90000,
            },
        };
        let observed = read_review_using(
            &control,
            "alpha",
            &event.event_id,
            None,
            &|| Ok(()),
            |_, _, _, _, _| report(),
        )
        .unwrap();
        assert_eq!(observed["eventVerified"], true);
        let attribution = &observed["taskAttribution"];
        assert_eq!(attribution["requestId"], "request-a");
        assert_eq!(attribution["taskId"], "task-fixture");
        assert_eq!(attribution["sourceEventId"], source.event_id);
        assert_eq!(attribution["sourceTurnId"], "fixture-turn");
        assert_eq!(attribution["assignmentSha256"], pins["assignmentSha256"]);
        assert_eq!(
            attribution["scopeSha256"],
            associated["taskAssignment"]["scopeSha256"]
        );
        assert_eq!(attribution["executionVerified"], false);

        let delivery_path = wake
            .root()
            .join(format!("deliveries/{}.json", event.event_id));
        let original = std::fs::read(&delivery_path).unwrap();
        let outcome = read_review_using(
            &control,
            "alpha",
            &event.event_id,
            None,
            &|| Ok(()),
            |_, _, _, _, _| {
                let mut changed: Delivery = serde_json::from_slice(&original).unwrap();
                changed.receipt.as_mut().unwrap().sent_utc += 1;
                std::fs::write(&delivery_path, serde_json::to_vec(&changed).unwrap()).unwrap();
                report()
            },
        );
        assert_eq!(outcome.unwrap_err(), "WEB_REVIEW_DELIVERY_SCOPE_CHANGED");
        std::fs::write(&delivery_path, original).unwrap();

        let ledger_path = control.join(".catdesk/web-work/alpha.json");
        let ledger_bytes = std::fs::read(&ledger_path).unwrap();
        let outcome = read_review_using(
            &control,
            "alpha",
            &event.event_id,
            None,
            &|| Ok(()),
            |_, _, _, _, _| {
                let mut ledger: Value = serde_json::from_slice(&ledger_bytes).unwrap();
                ledger["records"][0]["taskAssignment"]["scopeSha256"] = json!("e".repeat(64));
                std::fs::write(&ledger_path, serde_json::to_vec(&ledger).unwrap()).unwrap();
                report()
            },
        );
        assert_eq!(outcome.unwrap_err(), "WEB_REVIEW_TASK_BINDING_CHANGED");
        std::fs::write(&ledger_path, ledger_bytes).unwrap();
        let parent = control.parent().unwrap().canonicalize().unwrap();
        assert_eq!(
            parent.parent(),
            Some(std::env::temp_dir().canonicalize().unwrap().as_path())
        );
        let name = parent.file_name().unwrap().to_str().unwrap();
        assert!(uuid::Uuid::parse_str(name.strip_prefix("project-task-").unwrap()).is_ok());
        drop(wake);
        std::fs::remove_dir_all(parent).unwrap();
    }

    #[test]
    fn quarantine_disposition_cli_requires_explicit_unknown_ack_and_exact_identity() {
        let prepare = args(&[
            "operator",
            "web",
            "rollover",
            "disposition-prepare",
            "--project-id",
            "alpha",
            "--expected-intent-id",
            "intent-a",
            "--resolution-id",
            "resolution-a",
            "--acknowledge-unknown",
            "ABANDONED_UNKNOWN_NO_REPLAY",
        ]);
        assert!(matches!(
            parse(&prepare).unwrap(),
            WebAction::RolloverDispositionPrepare { .. }
        ));
        let mut missing = prepare.clone();
        missing.truncate(missing.len() - 2);
        assert!(parse(&missing).is_err());
        let mut wrong = prepare.clone();
        *wrong.last_mut().unwrap() = "FAILED".into();
        assert!(parse(&wrong).is_err());
        let mut confirm = prepare;
        confirm[3] = "disposition-confirm".into();
        assert!(parse(&confirm).is_err());
        confirm.extend(args(&["--confirmation-token", "confirmed-token"]));
        assert!(matches!(
            parse(&confirm).unwrap(),
            WebAction::RolloverDispositionConfirm { .. }
        ));
        confirm.extend(args(&["--force", "true"]));
        assert!(parse(&confirm).is_err());
    }

    #[test]
    fn quarantine_disposition_status_keeps_unknown_and_redacts_private_authority() {
        let raw = json!({"phase":"QUARANTINED","operatorDisposition":{
            "status":"ABANDONED_UNKNOWN_NO_REPLAY","resolutionId":"resolution-a",
            "complete":true,"providerOutcome":"UNKNOWN","confirmationToken":"private-token",
            "originalJournalPreserved":true}});
        let status = registry_rollover_projection(&raw);
        assert_eq!(status["phase"], "QUARANTINED");
        assert_eq!(
            status["operatorDisposition"]["status"],
            "ABANDONED_UNKNOWN_NO_REPLAY"
        );
        assert_eq!(status["operatorDisposition"]["complete"], true);
        assert_eq!(status["operatorDisposition"]["providerOutcome"], "UNKNOWN");
        assert!(!status.to_string().contains("private-token"));
        assert_eq!(status["continuationProved"], false);
    }

    #[test]
    fn retirement_requires_stable_identity_and_exact_target_without_overrides() {
        for (generation, digest) in [("0", "none".to_owned()), ("3", "a".repeat(64))] {
            let command = args(&[
                "operator",
                "web",
                "project",
                "retire",
                "--project-id",
                "alpha",
                "--retirement-id",
                "retirement-one",
                "--expected-wake-generation",
                generation,
                "--expected-target-sha256",
                &digest,
            ]);
            assert!(matches!(
                parse(&command),
                Ok(WebAction::RetireProject { .. })
            ));
            for length in [6, 8, 10] {
                assert!(parse(&command[..length]).is_err());
            }
            for (option, value) in [
                ("--force", "true"),
                ("--workspace", "elsewhere"),
                ("--project-id", "beta"),
                ("--retirement-id", "changed"),
            ] {
                let mut invalid = command.clone();
                invalid.extend(args(&[option, value]));
                assert!(parse(&invalid).is_err());
            }
            for (index, value) in [(7, "../other"), (9, "03"), (11, "bad-digest")] {
                let mut invalid = command.clone();
                invalid[index] = value.into();
                assert!(parse(&invalid).is_err());
            }
        }
        for (generation, digest) in [("0", "a".repeat(64)), ("1", "none".to_owned())] {
            assert!(
                parse(&args(&[
                    "operator",
                    "web",
                    "project",
                    "retire",
                    "--project-id",
                    "alpha",
                    "--retirement-id",
                    "retirement-one",
                    "--expected-wake-generation",
                    generation,
                    "--expected-target-sha256",
                    &digest
                ]))
                .is_err()
            );
        }
    }

    #[test]
    fn work_commands_require_exact_project_and_input_without_scope_overrides() {
        for verb in ["request", "resolve"] {
            let command = args(&[
                "operator",
                "web",
                "work",
                verb,
                "--project-id",
                "alpha",
                "--input-file",
                "work.json",
            ]);
            let parsed = parse(&command).unwrap();
            assert_eq!(
                parsed,
                if verb == "request" {
                    WebAction::WorkRequest {
                        project_id: "alpha".into(),
                        input_file: "work.json".into(),
                    }
                } else {
                    WebAction::WorkResolve {
                        project_id: "alpha".into(),
                        input_file: "work.json".into(),
                    }
                }
            );
            assert!(parse(&command[..6]).is_err());
            for (option, value) in [
                ("--project-id", "beta"),
                ("--input-file", "other.json"),
                ("--workspace", "private-workspace"),
                ("--conversation-url", "private-target"),
                ("--force", "true"),
            ] {
                let mut invalid = command.clone();
                invalid.extend(args(&[option, value]));
                assert!(parse(&invalid).is_err());
            }
            let mut empty = command;
            empty.last_mut().unwrap().clear();
            assert!(parse(&empty).is_err());
        }
    }

    #[test]
    fn review_read_large_answer_preserves_limits_and_discussion_is_not_a_placeholder() {
        let expected = catdesk_wake::protocol::digest("approved review request");
        let mut snapshot = json!({"messages":[
            {"role":"USER","text":"approved review request","textComplete":true},
            {"role":"ASSISTANT","text":"r".repeat(16000),"textComplete":true}
        ]});
        assert_eq!(review_text(&snapshot, &expected).unwrap().len(), 16000);
        for size in [33980, 48 * 1024, 63440, 96 * 1024] {
            snapshot["messages"][1]["text"] = json!("r".repeat(size));
            assert_eq!(review_text(&snapshot, &expected).unwrap().len(), size);
        }
        snapshot["messages"][1]["text"] = json!("😀".repeat(24576));
        assert_eq!(review_text(&snapshot, &expected).unwrap().len(), 96 * 1024);
        snapshot["messages"][1]["text"] = json!("😀".repeat(24577));
        assert!(review_text(&snapshot, &expected).is_err());
        snapshot["messages"][1]["text"] =
            json!("A UI may say This response couldn't load. Preserve the receipt.");
        assert!(review_text(&snapshot, &expected).is_ok());
        snapshot["messages"][1]["text"] = json!("r".repeat(96 * 1024 + 1));
        assert_eq!(
            review_text(&snapshot, &expected).unwrap_err(),
            "WEB_REVIEW_RESPONSE_NOT_COMPLETE"
        );
        snapshot["messages"][1]["text"] = json!("r".repeat(16000));
        snapshot["messages"][1]["textComplete"] = json!(false);
        assert!(review_text(&snapshot, &expected).is_err());
        snapshot["messages"][1]["textComplete"] = json!(true);
        assert!(review_text(&snapshot, &"0".repeat(64)).is_err());
    }

    #[test]
    fn review_read_distinguishes_load_failure_without_accepting_placeholder_text() {
        let message_digest = catdesk_wake::protocol::digest("approved review request");
        for placeholder in [
            "This response couldn't load",
            "This response couldn’t load",
            "This RESPONSE\ncouldn’t\tload",
            "This response\u{00a0}couldn‘t load",
        ] {
            let mut snapshot = json!({"messages":[
                {"role":"USER","text":"approved review request","textComplete":true},
                {"role":"ASSISTANT","text":placeholder,"textComplete":true}
            ]});
            assert_eq!(
                review_text(&snapshot, &message_digest).unwrap_err(),
                "WEB_REVIEW_RESPONSE_LOAD_ERROR",
                "placeholder must remain unverified: {placeholder:?}"
            );
            assert_eq!(
                review_text(&snapshot, &"0".repeat(64)).unwrap_err(),
                "WEB_REVIEW_EVENT_NOT_LATEST_OR_INCOMPLETE"
            );
            snapshot["messages"][1]["textComplete"] = json!(false);
            assert_eq!(
                review_text(&snapshot, &message_digest).unwrap_err(),
                "WEB_REVIEW_RESPONSE_NOT_COMPLETE"
            );
        }
    }

    #[test]
    fn review_read_rejects_wrapped_load_error_instead_of_accepting_it_as_review() {
        let message_digest = catdesk_wake::protocol::digest("approved review request");
        for placeholder in [
            "This RESPONSE\ncouldn’t\tload",
            "This response\u{00a0}couldn‘t load",
        ] {
            let snapshot = json!({"messages":[
                {"role":"USER","text":"approved review request","textComplete":true},
                {"role":"ASSISTANT","text":placeholder,"textComplete":true}
            ]});
            assert!(
                review_text(&snapshot, &message_digest).is_err(),
                "load placeholder must not become verified review text: {placeholder:?}"
            );
        }
    }

    #[test]
    fn review_read_requires_exact_latest_complete_delivered_pair() {
        let message_digest = catdesk_wake::protocol::digest("approved review request");
        let mut snapshot = json!({"messages":[
            {"role":"USER","text":"approved review\nrequest","textComplete":true},
            {"role":"ASSISTANT","text":"Review findings.","textComplete":true}
        ]});
        assert_eq!(
            review_text(&snapshot, &message_digest).unwrap(),
            "Review findings."
        );
        assert!(review_text(&snapshot, &"0".repeat(64)).is_err());
        snapshot["messages"][1]["textComplete"] = json!(false);
        assert!(review_text(&snapshot, &message_digest).is_err());
        snapshot["messages"][1]["textComplete"] = json!(true);
        snapshot["messages"][1]["text"] = json!("This response couldn’t load");
        assert!(review_text(&snapshot, &message_digest).is_err());
        snapshot["messages"].as_array_mut().unwrap().push(json!({
            "role":"USER","text":"different task","textComplete":true
        }));
        assert!(review_text(&snapshot, &message_digest).is_err());
        let valid = args(&[
            "operator",
            "web",
            "review",
            "read",
            "--project-id",
            "catdesk",
            "--event-id",
            "review-one",
        ]);
        assert!(matches!(parse(&valid), Ok(WebAction::ReviewRead { .. })));
        assert!(parse(&valid[..6]).is_err());
        let mut invalid = valid;
        invalid.extend(args(&["--submit", "true"]));
        assert!(parse(&invalid).is_err());
    }

    #[test]
    fn review_reobserve_accepts_only_one_project_and_existing_event() {
        let valid = args(&[
            "operator",
            "web",
            "review",
            "reobserve",
            "--project-id",
            "alpha",
            "--event-id",
            "review-one",
        ]);
        assert!(matches!(
            parse(&valid),
            Ok(WebAction::ReviewReobserve { .. })
        ));
        for extra in ["--url", "--message", "--send", "--max-runtime-seconds"] {
            let mut invalid = valid.clone();
            invalid.extend(args(&[extra, "override"]));
            assert!(parse(&invalid).is_err());
        }
        let mut invalid = valid;
        *invalid.last_mut().unwrap() = "../event".into();
        assert!(parse(&invalid).is_err());
    }

    #[test]
    fn response_inspection_is_explicit_and_refuses_send_and_scope_overrides() {
        let valid = args(&[
            "operator",
            "web",
            "review",
            "inspect-response",
            "--project-id",
            "alpha",
            "--event-id",
            "wake-intent-existing",
        ]);
        assert!(matches!(
            parse(&valid),
            Ok(WebAction::ReviewInspectResponse { .. })
        ));
        let mut historical = valid.clone();
        historical[3] = "inspect-history-response".into();
        assert!(matches!(
            parse(&historical),
            Ok(WebAction::ReviewInspectHistoryResponse { .. })
        ));
        for extra in [
            ["--submit", "true"],
            ["--retry", "true"],
            ["--conversation-url", "https://chatgpt.com/c/foreign"],
        ] {
            let mut changed = historical.clone();
            changed.extend(args(&extra));
            assert!(parse(&changed).is_err());
        }
        for extra in [
            ["--submit", "true"],
            ["--conversation-url", "https://chatgpt.com/c/foreign"],
            ["--input-file", "payload.json"],
        ] {
            let mut changed = valid.clone();
            changed.extend(args(&extra));
            assert!(parse(&changed).is_err());
        }
        assert!(parse(&valid[..6]).is_err());
    }

    #[test]
    fn app_menu_inspection_is_explicit_task_bound_and_cannot_select_or_send() {
        let valid = args(&[
            "operator",
            "web",
            "review",
            "inspect-app-menu",
            "--project-id",
            "alpha",
            "--event-id",
            "wake-intent-existing",
        ]);
        assert!(matches!(
            parse(&valid),
            Ok(WebAction::ReviewInspectAppMenu { .. })
        ));
        for extra in [
            "--select",
            "--app",
            "--url",
            "--submit",
            "--input-file",
            "--key",
            "--force",
        ] {
            let mut changed = valid.clone();
            changed.extend(args(&[extra, "foreign"]));
            assert!(parse(&changed).is_err());
        }
        assert!(parse(&valid[..6]).is_err());
    }

    #[test]
    fn trace_inspection_selects_only_an_existing_task_event_without_click_or_replay_override() {
        let valid = args(&[
            "operator",
            "web",
            "review",
            "inspect-trace",
            "--project-id",
            "alpha",
            "--event-id",
            "wake-intent-existing",
        ]);
        assert!(matches!(
            parse(&valid),
            Ok(WebAction::ReviewInspectTrace { .. })
        ));
        let mut history = valid.clone();
        history[3] = "inspect-history-trace".into();
        assert!(matches!(
            parse(&history),
            Ok(WebAction::ReviewInspectHistoryTrace { .. })
        ));
        for key in [
            "--selector",
            "--url",
            "--input-file",
            "--submit",
            "--force",
            "--retry",
            "--profile",
        ] {
            let mut changed = valid.clone();
            changed.extend(args(&[key, "foreign"]));
            assert!(parse(&changed).is_err());
            let mut historical = history.clone();
            historical.extend(args(&[key, "foreign"]));
            assert!(parse(&historical).is_err());
        }
        assert!(parse(&valid[..6]).is_err());
    }

    #[test]
    fn submission_inspection_selects_only_registered_project_and_existing_event() {
        let valid = args(&[
            "operator",
            "web",
            "review",
            "inspect-submission",
            "--project-id",
            "alpha",
            "--event-id",
            "wake-intent-existing",
        ]);
        assert!(matches!(
            parse(&valid),
            Ok(WebAction::ReviewInspectSubmission { .. })
        ));
        for option in [
            "--submit",
            "--force",
            "--message",
            "--input-file",
            "--profile",
            "--conversation-url",
            "--execution-key",
        ] {
            let mut invalid = valid.clone();
            invalid.extend(args(&[option, "foreign"]));
            assert!(parse(&invalid).is_err());
        }
        assert!(parse(&valid[..6]).is_err());
        let mut reconcile = valid.clone();
        reconcile[3] = "reconcile-submission".into();
        assert!(matches!(
            parse(&reconcile),
            Ok(WebAction::ReviewReconcileSubmission { .. })
        ));
        for option in [
            "--submit",
            "--force",
            "--receipt",
            "--conversation-url",
            "--execution-key",
        ] {
            let mut changed = reconcile.clone();
            changed.extend(args(&[option, "foreign"]));
            assert!(parse(&changed).is_err());
        }
    }

    #[test]
    fn review_retry_pre_submit_accepts_only_frozen_project_input() {
        let valid = args(&[
            "operator",
            "web",
            "review",
            "retry-pre-submit",
            "--project-id",
            "alpha",
            "--input-file",
            "review.json",
        ]);
        assert!(
            matches!(parse(&valid), Ok(WebAction::ReviewAuthorization { operation, .. }) if operation == "retry-pre-submit")
        );
        for flag in ["--url", "--message", "--force", "--submit"] {
            let mut invalid = valid.clone();
            invalid.extend(args(&[flag, "override"]));
            assert!(parse(&invalid).is_err());
        }
    }

    #[test]
    fn review_reconcile_has_only_existing_project_event_inputs() {
        let valid = args(&[
            "operator",
            "web",
            "review",
            "reconcile",
            "--project-id",
            "alpha",
            "--event-id",
            "review-one",
        ]);
        assert!(matches!(
            parse(&valid),
            Ok(WebAction::ReviewReconcile { .. })
        ));
        assert!(parse(&valid[..6]).is_err());
        for flag in [
            "--url",
            "--message",
            "--submit",
            "--force",
            "--max-runtime-seconds",
        ] {
            let mut invalid = valid.clone();
            invalid.extend(args(&[flag, "override"]));
            assert!(parse(&invalid).is_err());
        }
    }

    #[test]
    fn review_diagnose_has_no_sender_or_destination_override() {
        let valid = args(&[
            "operator",
            "web",
            "review",
            "diagnose",
            "--project-id",
            "alpha",
            "--event-id",
            "review-one",
        ]);
        assert!(matches!(
            parse(&valid),
            Ok(WebAction::ReviewDiagnose { .. })
        ));
        for flag in [
            "--url",
            "--message",
            "--submit",
            "--force",
            "--max-runtime-seconds",
        ] {
            let mut invalid = valid.clone();
            invalid.extend(args(&[flag, "override"]));
            assert!(parse(&invalid).is_err());
        }
    }

    #[test]
    fn scoped_review_commands_never_accept_destination_or_execution_overrides() {
        for verb in ["authorize", "revoke", "preflight", "run", "resume"] {
            let valid = args(&[
                "operator",
                "web",
                "review",
                verb,
                "--project-id",
                "alpha",
                "--input-file",
                "frozen.json",
            ]);
            assert!(matches!(
                parse(&valid),
                Ok(WebAction::ReviewAuthorization { .. })
            ));
            for override_flag in [
                "--url",
                "--workspace",
                "--message",
                "--force",
                "--max-runtime-seconds",
            ] {
                let mut invalid = valid.clone();
                invalid.extend(args(&[override_flag, "override"]));
                assert!(parse(&invalid).is_err());
            }
            assert!(parse(&valid[..6]).is_err());
        }
    }

    #[test]
    fn private_initial_context_commands_are_closed_and_never_accept_payload_or_runtime_overrides() {
        for operation in [
            "context-prepare",
            "context-send",
            "context-reconcile",
            "context-continue",
            "context-deliver-continuation",
            "context-clarify-identity",
            "context-deliver-clarification",
            "context-clarify-transport",
            "context-deliver-transport-clarification",
            "context-resume-serving",
            "context-deliver-serving-recovery",
            "context-prepare-route-probe",
            "context-deliver-route-probe",
            "context-retry-prepare",
        ] {
            let command = args(&[
                "operator",
                "web",
                "work",
                operation,
                "--project-id",
                "alpha",
                "--input-file",
                "pins.json",
            ]);
            assert_eq!(
                parse(&command).unwrap(),
                WebAction::WorkContext {
                    project_id: "alpha".into(),
                    operation: operation.into(),
                    input_file: "pins.json".into(),
                }
            );
            for flag in [
                "--message",
                "--conversation-url",
                "--workspace",
                "--execution-key",
                "--max-runtime-seconds",
                "--native-queue-task-id",
                "--assignment-file",
            ] {
                let mut invalid = command.clone();
                invalid.extend(args(&[flag, "override"]));
                assert!(parse(&invalid).is_err());
            }
            let mut invalid = command.clone();
            invalid.push("--allow-manual-wake".into());
            assert!(parse(&invalid).is_err());
            assert!(parse(&command[..6]).is_err());
        }
    }

    #[test]
    fn receipt_only_reconciliation_accepts_no_payload_route_or_browser_overrides() {
        let command = args(&[
            "operator",
            "web",
            "context",
            "reconcile-receipts",
            "--project-id",
            "alpha",
        ]);
        assert_eq!(
            parse(&command).unwrap(),
            WebAction::ContextReceipts {
                project_id: "alpha".into()
            }
        );
        for flag in [
            "--message",
            "--url",
            "--workspace",
            "--event-id",
            "--input-file",
            "--max-runtime-seconds",
        ] {
            let mut bad = command.clone();
            bad.extend(args(&[flag, "override"]));
            assert!(parse(&bad).is_err());
        }
    }

    #[test]
    fn assignment_commands_are_operator_only_explicit_and_prepare_never_accepts_launch_options() {
        let common = [
            "operator",
            "web",
            "work",
            "resume-prepare",
            "--project-id",
            "alpha",
            "--input-file",
            "pins.json",
        ];
        assert_eq!(
            parse(&args(&common)).unwrap(),
            WebAction::WorkResumePrepare {
                project_id: "alpha".into(),
                input_file: "pins.json".into()
            }
        );
        let mut associate = args(&common);
        associate[3] = "associate".into();
        assert!(parse(&associate).is_err());
        associate.extend(args(&["--assignment-file", "assignment.json"]));
        assert_eq!(
            parse(&associate).unwrap(),
            WebAction::WorkAssociate {
                project_id: "alpha".into(),
                input_file: "pins.json".into(),
                assignment_file: "assignment.json".into()
            }
        );
        for option in [
            "--assignment-file",
            "--launch",
            "--force",
            "--port",
            "--token",
        ] {
            let mut invalid = args(&common);
            invalid.extend(args(&[option, "value"]));
            assert!(parse(&invalid).is_err());
        }
    }

    #[test]
    fn assignment_preflight_accepts_only_a_project_and_absolute_draft() {
        let path = std::env::temp_dir().join("assignment.json");
        let base = args(&[
            "operator",
            "web",
            "work",
            "assignment-preflight",
            "--project-id",
            "alpha",
            "--assignment-file",
            path.to_str().unwrap(),
        ]);
        assert_eq!(
            parse(&base).unwrap(),
            WebAction::WorkAssignmentPreflight {
                project_id: "alpha".into(),
                assignment_file: path
            }
        );
        let mut relative = base.clone();
        *relative.last_mut().unwrap() = "assignment.json".into();
        assert!(parse(&relative).is_err());
        for flags in [
            &["--execute"][..],
            &["--allow-manual-wake"][..],
            &["--input-file", "pins.json"][..],
            &["--workspace", "other"][..],
        ] {
            let mut changed = base.clone();
            changed.extend(args(flags));
            assert!(parse(&changed).is_err());
        }
    }

    #[test]
    fn target_binding_requires_explicit_previous_authority() {
        let base = [
            "operator",
            "web",
            "target",
            "bind",
            "--project-id",
            "alpha",
            "--conversation-url",
            "https://chatgpt.com/c/new",
        ];
        assert!(parse(&args(&base)).is_err());
        let mut complete = args(&base);
        complete.extend(args(&[
            "--expected-current-target-sha256",
            "none",
            "--expected-wake-generation",
            "0",
        ]));
        assert!(matches!(
            parse(&complete),
            Ok(WebAction::BindTarget {
                expected_sha256: None,
                expected_generation: 0,
                ..
            })
        ));
    }

    #[test]
    fn execution_permission_is_local_and_accepts_no_remote_key_or_path_options() {
        for (verb, revoke) in [("execution-grant", false), ("execution-revoke", true)] {
            let base = args(&[
                "operator",
                "web",
                "work",
                verb,
                "--project-id",
                "alpha",
                "--input-file",
                "pins.json",
            ]);
            assert_eq!(
                parse(&base).unwrap(),
                WebAction::WorkExecutionPermission {
                    project_id: "alpha".into(),
                    input_file: "pins.json".into(),
                    revoke,
                    allow_manual_wake: false,
                    allow_git_checkpoint: false,
                    allow_git_sync: false,
                    native_queue_task_id: None,
                }
            );
            for option in [
                "--execution-key",
                "--workspace",
                "--assignment-file",
                "--force",
            ] {
                let mut invalid = base.clone();
                invalid.extend(args(&[option, "value"]));
                assert!(parse(&invalid).is_err());
            }
        }
    }

    #[test]
    fn scoped_work_delivery_cli_accepts_only_existing_request_identity() {
        let base = args(&[
            "operator",
            "web",
            "work",
            "deliver",
            "--project-id",
            "alpha",
            "--request-id",
            "existing-one",
        ]);
        assert_eq!(
            parse(&base).unwrap(),
            WebAction::WorkDeliver {
                project_id: "alpha".into(),
                request_id: "existing-one".into()
            }
        );
        for option in [
            "--message",
            "--event-id",
            "--conversation-url",
            "--workspace",
            "--force",
            "--input-file",
            "--execution-key",
            "--max-runtime-seconds",
        ] {
            let mut invalid = base.clone();
            invalid.extend(args(&[option, "unexpected"]));
            assert!(parse(&invalid).is_err(), "{option}");
        }
        assert!(parse(&base[..base.len() - 2]).is_err());
        let mut invalid = base.clone();
        *invalid.last_mut().unwrap() = "../other".into();
        assert!(parse(&invalid).is_err());
    }

    #[test]
    fn manual_wake_delivery_cli_accepts_only_retained_task_event_identity() {
        let base = args(&[
            "operator",
            "web",
            "work",
            "manual-wake-deliver",
            "--project-id",
            "alpha",
            "--request-id",
            "existing-one",
            "--call-id",
            "wake-one",
            "--event-id",
            "wake-intent-one",
        ]);
        assert_eq!(
            parse(&base).unwrap(),
            WebAction::WorkManualWakeDeliver {
                project_id: "alpha".into(),
                request_id: "existing-one".into(),
                call_id: "wake-one".into(),
                event_id: "wake-intent-one".into(),
                retire_expired: false,
                expiry_refusal_sha256: None,
                recovery: None,
            }
        );
        let mut retry = base.clone();
        retry[3] = "manual-wake-retry-startup".into();
        assert!(parse(&retry).is_err());
        retry.extend(args(&["--expected-delivery-sha256", &"A".repeat(64)]));
        assert!(parse(&retry).is_err());
        *retry.last_mut().unwrap() = "a".repeat(64);
        assert!(
            matches!(parse(&retry).unwrap(), WebAction::WorkManualWakeDeliver {
            retire_expired: false, recovery: Some((catdesk_wake::store::ManualWakeRecovery::Startup,hash)), ..
        } if hash == "a".repeat(64))
        );
        retry[3] = "manual-wake-retire-expired".into();
        assert!(
            matches!(parse(&retry).unwrap(), WebAction::WorkManualWakeDeliver {
            retire_expired: true, recovery: None, expiry_refusal_sha256:Some(hash), ..
        } if hash=="a".repeat(64))
        );
        retry[3] = "manual-wake-deliver".into();
        assert!(parse(&retry).is_err());
        retry[3] = "manual-wake-recover-pairing".into();
        assert!(
            matches!(parse(&retry).unwrap(), WebAction::WorkManualWakeDeliver {
            retire_expired: false, recovery: Some((catdesk_wake::store::ManualWakeRecovery::Pairing,hash)), ..
        } if hash == "a".repeat(64))
        );
        assert!(parse(&retry[..retry.len() - 2]).is_err());
        retry.extend(args(&["--force", "true"]));
        assert!(parse(&retry).is_err());
        for option in [
            "--message",
            "--conversation-url",
            "--workspace",
            "--force",
            "--input-file",
            "--execution-key",
            "--max-runtime-seconds",
            "--native-queue-task-id",
        ] {
            let mut bad = base.clone();
            bad.extend(args(&[option, "unexpected"]));
            assert!(parse(&bad).is_err(), "{option}");
        }
        for omit in ["--request-id", "--call-id", "--event-id"] {
            let mut bad = base.clone();
            let i = bad.iter().position(|s| s == omit).unwrap();
            bad.drain(i..i + 2);
            assert!(parse(&bad).is_err());
        }
        let mut bad = base.clone();
        *bad.last_mut().unwrap() = "../other".into();
        assert!(parse(&bad).is_err());
    }

    #[test]
    fn manual_wake_deliver_next_accepts_only_the_project_selector() {
        let base = args(&[
            "operator",
            "web",
            "work",
            "manual-wake-deliver-next",
            "--project-id",
            "alpha",
        ]);
        assert_eq!(
            parse(&base).unwrap(),
            WebAction::WorkManualWakeDeliverNext {
                project_id: "alpha".into()
            }
        );
        for option in [
            "--request-id",
            "--event-id",
            "--call-id",
            "--message",
            "--workspace",
            "--force",
        ] {
            let mut bad = base.clone();
            bad.extend(args(&[option, "unexpected"]));
            assert!(parse(&bad).is_err(), "{option}");
        }
    }

    #[test]
    fn native_queue_permission_requires_exact_local_grant_option() {
        let base = args(&[
            "operator",
            "web",
            "work",
            "execution-grant",
            "--project-id",
            "alpha",
            "--input-file",
            "pins.json",
            "--native-queue-task-id",
            "native-task",
        ]);
        assert!(
            matches!(parse(&base), Ok(WebAction::WorkExecutionPermission { native_queue_task_id: Some(id), .. }) if id == "native-task")
        );
        for verb in ["execution-revoke", "resume-prepare", "request"] {
            let mut refused = base.clone();
            refused[3] = verb.into();
            assert!(parse(&refused).is_err());
        }
    }

    #[test]
    fn manual_wake_permission_requires_explicit_local_grant_flag() {
        let base = args(&[
            "operator",
            "web",
            "work",
            "execution-grant",
            "--project-id",
            "alpha",
            "--input-file",
            "pins.json",
        ]);
        let mut permitted = base.clone();
        permitted.push("--allow-manual-wake".into());
        assert!(matches!(
            parse(&permitted),
            Ok(WebAction::WorkExecutionPermission {
                allow_manual_wake: true,
                revoke: false,
                ..
            })
        ));
        let mut duplicate = permitted.clone();
        duplicate.push("--allow-manual-wake".into());
        assert!(parse(&duplicate).is_err());
        let mut refused = permitted.clone();
        refused[3] = "execution-revoke".into();
        assert!(parse(&refused).is_err());
        refused[3] = "request".into();
        assert!(parse(&refused).is_err());
        permitted.push("false".into());
        assert!(parse(&permitted).is_err());
    }

    #[test]
    fn work_execution_git_permissions_are_explicit_and_sync_requires_checkpoint() {
        let base = args(&[
            "operator",
            "web",
            "work",
            "execution-grant",
            "--project-id",
            "alpha",
            "--input-file",
            "pins.json",
        ]);
        let mut both = base.clone();
        both.extend(args(&["--allow-git-checkpoint", "--allow-git-sync"]));
        assert!(matches!(
            parse(&both),
            Ok(WebAction::WorkExecutionPermission {
                allow_git_checkpoint: true,
                allow_git_sync: true,
                ..
            })
        ));
        let mut only_sync = base.clone();
        only_sync.push("--allow-git-sync".into());
        assert!(parse(&only_sync).is_err());
        let mut duplicate = both.clone();
        duplicate.push("--allow-git-checkpoint".into());
        assert!(parse(&duplicate).is_err());
        let mut revoke = both;
        revoke[3] = "execution-revoke".into();
        assert!(parse(&revoke).is_err());
    }

    #[test]
    fn web_only_registration_requires_exact_project_git_scope() {
        let complete = args(&[
            "operator",
            "web",
            "project",
            "register",
            "--project-id",
            "alpha",
            "--workspace",
            "C:\\Projects\\alpha",
            "--git-identity",
            "https://example.test/alpha.git",
        ]);
        assert!(matches!(
            parse(&complete),
            Ok(WebAction::RegisterProject {
                project_id,
                git_identity,
                ..
            }) if project_id == "alpha" && git_identity == "https://example.test/alpha.git"
        ));
        for invalid in [
            &complete[..complete.len() - 2],
            &complete[..complete.len() - 4],
        ] {
            assert!(parse(invalid).is_err());
        }
        let mut unexpected = complete;
        unexpected.extend(args(&["--codex-thread-id", "some-thread"]));
        assert!(parse(&unexpected).is_err());
    }

    #[test]
    fn duplicate_scope_or_extra_mutation_options_are_rejected() {
        for tail in [
            vec!["--project-id", "alpha", "--project-id", "beta"],
            vec!["--project-id", "alpha", "--force", "true"],
            vec!["--project-id", "../alpha"],
        ] {
            let mut command = args(&["operator", "web", "target", "read"]);
            command.extend(args(&tail));
            assert!(parse(&command).is_err());
        }
    }

    #[test]
    fn draft_inspection_requires_one_exact_intent_without_mutation_options() {
        let base = args(&[
            "operator",
            "web",
            "rollover",
            "inspect-draft",
            "--project-id",
            "alpha",
        ]);
        assert!(parse(&base).is_err());
        let mut complete = base.clone();
        complete.extend(args(&["--expected-intent-id", "intent-a"]));
        assert!(
            matches!(parse(&complete), Ok(WebAction::RolloverInspectDraft {
            project_id, expected_intent_id
        }) if project_id == "alpha" && expected_intent_id == "intent-a")
        );
        for tail in [
            vec!["--expected-intent-id", "../other"],
            vec!["--expected-intent-id", "intent-a", "--clear", "true"],
            vec!["--expected-intent-id", "intent-a", "--submit", "true"],
        ] {
            let mut invalid = base.clone();
            invalid.extend(args(&tail));
            assert!(parse(&invalid).is_err());
        }
    }

    #[test]
    fn draft_archival_requires_exact_scope_and_has_no_force_or_send_option() {
        let mut complete = args(&[
            "operator",
            "web",
            "rollover",
            "archive-draft",
            "--project-id",
            "alpha",
            "--expected-intent-id",
            "intent-a",
        ]);
        assert!(
            matches!(parse(&complete), Ok(WebAction::RolloverArchiveDraft {
            project_id, expected_intent_id
        }) if project_id == "alpha" && expected_intent_id == "intent-a")
        );
        assert!(parse(&complete[..6]).is_err());
        for flag in ["--force", "--submit", "--clear", "--draft-file"] {
            let mut invalid = complete.clone();
            invalid.extend(args(&[flag, "true"]));
            assert!(parse(&invalid).is_err());
        }
        complete[7] = "../other".into();
        assert!(parse(&complete).is_err());
    }

    #[test]
    fn draft_repair_requires_exact_raw_witness_without_send_options() {
        let mut complete = args(&[
            "operator",
            "web",
            "rollover",
            "repair-draft",
            "--project-id",
            "alpha",
            "--expected-intent-id",
            "intent-a",
            "--expected-raw-digest",
            &"a".repeat(64),
        ]);
        assert!(
            matches!(parse(&complete), Ok(WebAction::RolloverRepairDraft {
            project_id, expected_intent_id, expected_raw_digest
        }) if project_id == "alpha" && expected_intent_id == "intent-a"
            && expected_raw_digest == "a".repeat(64))
        );
        assert!(parse(&complete[..8]).is_err());
        for flag in ["--force", "--submit", "--clear", "--draft-file"] {
            let mut invalid = complete.clone();
            invalid.extend(args(&[flag, "true"]));
            assert!(parse(&invalid).is_err());
        }
        complete[9] = "a".repeat(63);
        assert!(parse(&complete).is_err());
        complete[9] = "G".repeat(64);
        assert!(parse(&complete).is_err());
    }

    #[test]
    fn quarantine_requires_exact_intent_and_observed_conversation() {
        let complete = args(&[
            "operator",
            "web",
            "rollover",
            "quarantine",
            "--project-id",
            "alpha",
            "--expected-intent-id",
            "intent-a",
            "--observed-conversation-url",
            "https://chatgpt.com/c/fragmented-orphan",
        ]);
        assert!(
            matches!(parse(&complete), Ok(WebAction::RolloverQuarantine { project_id, expected_intent_id, .. }) if project_id == "alpha" && expected_intent_id == "intent-a")
        );
        assert!(parse(&complete[..8]).is_err());
        let inspection = args(&[
            "operator",
            "web",
            "rollover",
            "inspect-quarantine",
            "--project-id",
            "alpha",
            "--expected-intent-id",
            "intent-a",
        ]);
        assert!(
            matches!(parse(&inspection), Ok(WebAction::RolloverInspectQuarantine {
            project_id, expected_intent_id }) if project_id == "alpha" && expected_intent_id == "intent-a")
        );
        assert!(parse(&inspection[..6]).is_err());
        let mut redirect = inspection;
        redirect.extend(args(&["--candidate-url", "https://chatgpt.com/c/other"]));
        assert!(parse(&redirect).is_err());
        let mut invalid = complete.clone();
        *invalid.last_mut().unwrap() = "https://example.com/c/untrusted".into();
        assert!(parse(&invalid).is_err());
        let mut extra = complete;
        extra.extend(args(&["--force", "true"]));
        assert!(parse(&extra).is_err());
    }

    #[test]
    fn automatic_handoff_commands_require_exact_project_and_task_scope() {
        let request = args(&[
            "operator",
            "web",
            "rollover",
            "handoff-request",
            "--project-id",
            "alpha",
            "--source-task-id",
            "task-a",
        ]);
        assert!(matches!(
            parse(&request),
            Ok(WebAction::RolloverHandoffRequest {
                project_id,
                source_task_id
            }) if project_id == "alpha" && source_task_id == "task-a"
        ));
        let collect = args(&[
            "operator",
            "web",
            "rollover",
            "handoff-collect",
            "--project-id",
            "alpha",
        ]);
        assert!(matches!(
            parse(&collect),
            Ok(WebAction::RolloverHandoffCollect { project_id }) if project_id == "alpha"
        ));
        for invalid in [
            args(&[
                "operator",
                "web",
                "rollover",
                "handoff-request",
                "--project-id",
                "alpha",
            ]),
            args(&[
                "operator",
                "web",
                "rollover",
                "handoff-request",
                "--project-id",
                "alpha",
                "--source-task-id",
                "../other",
            ]),
            args(&[
                "operator",
                "web",
                "rollover",
                "handoff-collect",
                "--project-id",
                "alpha",
                "--source-task-id",
                "task-a",
            ]),
        ] {
            assert!(parse(&invalid).is_err());
        }
    }

    #[test]
    fn auto_tick_requires_one_exact_project_scope() {
        let command = args(&["operator", "web", "auto", "tick", "--project-id", "alpha"]);
        assert!(matches!(
            parse(&command),
            Ok(WebAction::AutoTick { project_id }) if project_id == "alpha"
        ));
        let extra = args(&[
            "operator",
            "web",
            "auto",
            "tick",
            "--project-id",
            "alpha",
            "--force",
            "true",
        ]);
        assert!(parse(&extra).is_err());
    }

    #[test]
    fn creation_admission_projection_is_durable_metadata_not_delivery_or_owner_proof() {
        let projected = registry_rollover_projection(&json!({"phase":"PREPARED",
            "creationAdmission":{"status":"DURABLE_SNAPSHOT","phase":"WAITING","waitingAhead":2,
                "liveOwnerVerified":true,"creationProof":true,"handoff":"private text"}}));
        assert_eq!(projected["creationAdmission"]["phase"], "WAITING");
        assert_eq!(projected["creationAdmission"]["waitingAhead"], 2);
        assert_eq!(projected["creationAdmission"]["liveOwnerVerified"], false);
        assert_eq!(projected["creationAdmission"]["creationProof"], false);
        assert!(!projected.to_string().contains("private text"));
    }

    #[test]
    fn registry_rollover_projection_exposes_progress_without_private_handoff() {
        let raw = json!({
            "phase":"RESPONSE_PENDING",
            "source":{"url":"https://chatgpt.com/c/private-source"},
            "receipt":{"assistantText":"private answer"},
            "handoffRequest":{"handoffCollected":true,"message":"private handoff"},
            "reconciliationRequired":false,
            "contextMeterStatus":"PENDING",
            "bootstrapProgress":"SEND_ATTEMPTED",
            "automation":{"stage":"WAKE_STOPPED","reason":"WAKE_CONTROL_CHANGED",
                "tickUtc":123,"targetGeneration":7}
        });
        let summary = registry_rollover_projection(&raw);
        assert_eq!(summary["status"], "DURABLE_SNAPSHOT");
        assert_eq!(summary["phase"], "RESPONSE_PENDING");
        assert_eq!(summary["automation"]["stage"], "WAKE_STOPPED");
        assert_eq!(summary["automation"]["targetGeneration"], 7);
        assert!(summary["automation"]["lastFailure"].is_null());
        assert_eq!(summary["handoffCollected"], true);
        assert_eq!(summary["bootstrapProgress"], "SEND_ATTEMPTED");
        assert_eq!(summary["continuationProved"], false);
        assert_eq!(summary["continuationProofStatus"], "NOT_CHECKED");
        for (phase, proof, value, expected) in [
            ("CONTINUATION_QUEUED", "VERIFIED", true, true),
            ("CONTINUATION_QUEUED", "VERIFIED", false, false),
            ("RESPONSE_PENDING", "VERIFIED", true, false),
            ("CONTINUATION_QUEUED", "private-path", true, false),
        ] {
            let projected = registry_rollover_projection(&json!({"phase":phase,
                "continuationProofStatus":proof,"continuationProved":value}));
            assert_eq!(projected["continuationProved"], expected);
            assert!(!projected.to_string().contains("private-path"));
        }
        let encoded = summary.to_string();
        for private in ["private-source", "private answer", "private handoff"] {
            assert!(!encoded.contains(private));
        }
        let bad = registry_rollover_projection(&json!({
            "phase":"NONE","automation":{"stage":"C:\\private\\secret.txt",
                "reason":"C:\\private\\secret.txt"}
        }));
        assert_eq!(bad["automation"]["stage"], "UNKNOWN_STAGE");
        assert!(bad["automation"]["reason"].is_null());
        assert!(!bad.to_string().contains("secret.txt"));
        let target_wait = registry_rollover_projection(&json!({
            "phase":"NONE","automation":{"stage":"AWAITING_TARGET",
                "reason":"WEB_TARGET_WAKE_CONFIG_BUSY","targetGeneration":null}
        }));
        assert_eq!(target_wait["automation"]["stage"], "AWAITING_TARGET");
        assert_eq!(
            target_wait["automation"]["reason"],
            "WEB_TARGET_WAKE_CONFIG_BUSY"
        );
        assert!(target_wait["automation"]["targetGeneration"].is_null());
        assert!(target_wait["automation"]["lastFailure"].is_null());
        for progress in ["TEXT_ENTRY_AUTHORIZED", "DRAFT_READY", "SEND_ATTEMPTED"] {
            let projected = registry_rollover_projection(&json!({
                "phase":"SUBMITTING", "bootstrapProgress":progress
            }));
            assert_eq!(projected["bootstrapProgress"], progress);
        }
        let invalid_progress = registry_rollover_projection(&json!({
            "phase":"SUBMITTING", "bootstrapProgress":"private draft content"
        }));
        assert!(invalid_progress["bootstrapProgress"].is_null());
        assert!(
            !invalid_progress
                .to_string()
                .contains("private draft content")
        );
        assert!(
            registry_rollover_projection(&json!({"phase":"SUBMITTING"}))["bootstrapProgress"]
                .is_null()
        );
        let failed = registry_rollover_projection(&json!({
            "phase":"PREPARED", "source":{"generation":7,"digest":"a".repeat(64)},
            "automation":{"stage":"ATTENTION","reason":"WEB_ROLLOVER_NOT_DUE_OR_DISABLED",
                "targetGeneration":7,"lastFailure":{"reason":"EXISTING_DRAFT",
                    "tickUtc":42,"targetGeneration":7}}
        }));
        assert_eq!(
            failed["automation"]["reason"],
            "WEB_ROLLOVER_NOT_DUE_OR_DISABLED"
        );
        assert_eq!(
            failed["automation"]["lastFailure"]["reason"],
            "EXISTING_DRAFT"
        );
        assert!(failed["automation"]["lastFailure"]["requiredAction"].is_null());
        let malformed_failure = registry_rollover_projection(&json!({
            "phase":"PREPARED", "automation":{"stage":"ATTENTION",
                "lastFailure":{"reason":"C:\\private\\secret.txt", "tickUtc":42,
                    "targetGeneration":7}}
        }));
        assert!(malformed_failure["automation"]["lastFailure"].is_null());
        assert!(!malformed_failure.to_string().contains("secret.txt"));
        let requested = registry_rollover_projection(&json!({
            "phase":"NONE","handoffRequest":{"source":{"generation":4},
                "handoffCollected":false},"automation":null
        }));
        assert_eq!(requested["status"], "DURABLE_SNAPSHOT");
        assert_eq!(requested["phase"], "NONE");
        assert_eq!(requested["targetGeneration"], 4);
        assert_eq!(requested["handoffRequested"], true);
        let quarantined = registry_rollover_projection(&json!({
            "phase":"QUARANTINED",
            "quarantine":{"observedConversationUrl":"https://chatgpt.com/c/private-orphan"},
            "automation":{"stage":"QUARANTINED","reason":"WEB_ROLLOVER_QUARANTINED_NO_REPLAY"}
        }));
        assert_eq!(quarantined["phase"], "QUARANTINED");
        assert_eq!(quarantined["automation"]["stage"], "QUARANTINED");
        assert!(!quarantined.to_string().contains("private-orphan"));
    }

    #[test]
    fn registry_rollover_status_missing_and_malformed_state_is_local_and_read_only() {
        let workspace = std::env::temp_dir().join(format!(
            "catdesk-web-registry-status-{}",
            uuid::Uuid::new_v4()
        ));
        let missing = registry_rollover_status(&workspace, "alpha");
        assert_eq!(missing["status"], "UNOBSERVED");
        assert!(
            !workspace.exists(),
            "read did not create an absent workspace"
        );
        let partial_root = workspace.join(".catdesk/web-rollovers/delta");
        std::fs::create_dir_all(&partial_root).expect("partial project root");
        assert!(rollover_status_read_only(&workspace, "delta").is_err());
        assert!(
            !partial_root.join("project.lock").exists(),
            "read did not create a lock"
        );
        let project_root = workspace.join(".catdesk/web-rollovers/beta");
        std::fs::create_dir_all(&project_root).expect("fixture project root");
        std::fs::write(project_root.join("project.lock"), b"").expect("existing lock");
        std::fs::write(project_root.join("active.json"), b"not-json").expect("malformed pointer");
        let malformed = registry_rollover_status(&workspace, "beta");
        assert_eq!(malformed["status"], "UNAVAILABLE_OR_BUSY");
        assert_eq!(
            registry_rollover_status(&workspace, "alpha")["status"],
            "UNOBSERVED"
        );
        let healthy_root = workspace.join(".catdesk/web-rollovers/gamma");
        std::fs::create_dir_all(&healthy_root).expect("healthy project root");
        std::fs::write(healthy_root.join("project.lock"), b"").expect("healthy lock");
        std::fs::write(
            healthy_root.join("auto-status.json"),
            serde_json::to_vec(&json!({"schemaVersion":1,"projectId":"gamma",
                "tickUtc":42,"stage":"WAKE_STOPPED","targetGeneration":3,
                "reason":"WAKE_CONTROL_CHANGED"}))
            .unwrap(),
        )
        .expect("healthy automation status");
        let healthy = registry_rollover_status(&workspace, "gamma");
        assert_eq!(healthy["status"], "NO_ROLLOVER");
        assert_eq!(healthy["phase"], "NONE");
        assert_eq!(healthy["automation"]["stage"], "WAKE_STOPPED");
        assert_eq!(
            registry_rollover_status(&workspace, "beta")["status"],
            "UNAVAILABLE_OR_BUSY"
        );
        std::fs::remove_dir_all(workspace).expect("fixture cleanup");
    }
}
