use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use super::EXECUTION_CONTRACT_SCHEMA_VERSION;
use super::contracts::{ExecutionContractV1, PatchId, RunId, TurnId, validate_contract};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchProposalV1 {
    pub schema_version: u32,
    pub patch_id: PatchId,
    pub parent_patch_id: Option<PatchId>,
    pub run_id: RunId,
    pub turn_id: TurnId,
    pub base_snapshot_hash: String,
    pub target_paths: Vec<String>,
    pub expected_preimage_hashes: Vec<FileHashV1>,
    pub operations: Vec<ReplaceOperationV1>,
    pub model_rationale: String,
    pub claimed_acceptance_criteria: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileHashV1 {
    pub path: String,
    pub hash: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplaceOperationV1 {
    pub path: String,
    pub old: String,
    pub new: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PatchPreviewStatus {
    Accepted,
    Rejected,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchPreviewV1 {
    pub patch_id: PatchId,
    pub status: PatchPreviewStatus,
    pub target_paths: Vec<String>,
    pub preview_diff: String,
    pub rejection_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PatchApplyStatus {
    Applied,
    Rejected,
    Conflicted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchApplyResultV1 {
    pub patch_id: PatchId,
    pub status: PatchApplyStatus,
    pub actual_paths_changed: Vec<String>,
    pub before_hashes: Vec<FileHashV1>,
    pub after_hashes: Vec<FileHashV1>,
    pub actual_diff: String,
    pub rejection_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchComparisonV1 {
    pub parent_patch_id: PatchId,
    pub candidate_patch_id: PatchId,
    pub files_added: Vec<String>,
    pub files_removed: Vec<String>,
    pub files_modified: Vec<String>,
    pub superseded_operations: usize,
    pub net_operation_delta: isize,
    pub scope_warnings: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActualDiffArtifactV1 {
    pub base_ref: String,
    pub paths: Vec<String>,
    pub diff_hash: String,
    pub diff: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PatchError {
    Io(String),
    Validation(String),
    OutOfScope(String),
    StaleBase(String),
    Conflict(String),
    Git(String),
    FalseSuccess(String),
}

pub struct PatchEngine<'a> {
    workspace_root: &'a Path,
    contract: &'a ExecutionContractV1,
}

impl<'a> PatchEngine<'a> {
    pub fn new(
        workspace_root: &'a Path,
        contract: &'a ExecutionContractV1,
    ) -> Result<Self, PatchError> {
        validate_contract(contract).map_err(PatchError::Validation)?;
        Ok(Self {
            workspace_root,
            contract,
        })
    }

    pub fn preview(&self, proposal: &PatchProposalV1) -> Result<PatchPreviewV1, PatchError> {
        self.validate_proposal(proposal)?;
        let before_after = self.compute_before_after(proposal)?;
        Ok(PatchPreviewV1 {
            patch_id: proposal.patch_id.clone(),
            status: PatchPreviewStatus::Accepted,
            target_paths: proposal.target_paths.clone(),
            preview_diff: render_preview_diff(&before_after),
            rejection_reason: None,
        })
    }

    pub fn apply(&self, proposal: &PatchProposalV1) -> Result<PatchApplyResultV1, PatchError> {
        self.apply_with_scope(proposal, false)
    }

    pub(crate) fn apply_task_scoped(
        &self,
        proposal: &PatchProposalV1,
    ) -> Result<PatchApplyResultV1, PatchError> {
        self.apply_with_scope(proposal, true)
    }

    fn apply_with_scope(
        &self,
        proposal: &PatchProposalV1,
        task_scoped: bool,
    ) -> Result<PatchApplyResultV1, PatchError> {
        if task_scoped {
            let scope = crate::workspace_tools::TaskReadScope::new(
                self.workspace_root,
                &self.contract.allowed_paths,
                &self.contract.forbidden_paths,
            )
            .map_err(PatchError::Validation)?;
            for path in proposal
                .target_paths
                .iter()
                .chain(proposal.operations.iter().map(|operation| &operation.path))
                .chain(
                    proposal
                        .expected_preimage_hashes
                        .iter()
                        .map(|preimage| &preimage.path),
                )
            {
                scope
                    .resolve_requested(path, false)
                    .map_err(PatchError::Validation)?;
            }
        }
        self.preview(proposal)?;
        let before_after = self.compute_before_after(proposal)?;
        if before_after.len() != 1 {
            return Err(PatchError::Validation(
                "T-0023D supports one file per patch application".into(),
            ));
        }
        let mut before_hashes = Vec::new();
        let mut after_hashes = Vec::new();
        for file in &before_after {
            before_hashes.push(FileHashV1 {
                path: file.path.clone(),
                hash: stable_text_hash(&file.before),
            });
            if file.was_absent {
                atomic_create_contained(self.workspace_root, &file.path, &file.after)?;
            } else {
                atomic_write_contained(self.workspace_root, &file.path, &file.after)?;
            }
            after_hashes.push(FileHashV1 {
                path: file.path.clone(),
                hash: stable_text_hash(&file.after),
            });
        }
        Ok(PatchApplyResultV1 {
            patch_id: proposal.patch_id.clone(),
            status: PatchApplyStatus::Applied,
            actual_paths_changed: before_after.iter().map(|file| file.path.clone()).collect(),
            before_hashes,
            after_hashes,
            actual_diff: if task_scoped {
                self.actual_git_diff_task_scoped(&proposal.target_paths)?
                    .diff
            } else {
                self.actual_git_diff(&proposal.target_paths)?.diff
            },
            rejection_reason: None,
        })
    }

    pub fn actual_git_diff(&self, paths: &[String]) -> Result<ActualDiffArtifactV1, PatchError> {
        let mut command = Command::new("git");
        command.arg("diff").arg("--");
        for path in paths {
            validate_relative_path(path)?;
            command.arg(path);
        }
        let output = command
            .current_dir(self.workspace_root)
            .output()
            .map_err(|error| PatchError::Git(error.to_string()))?;
        if !output.status.success() {
            return Err(PatchError::Git(
                String::from_utf8_lossy(&output.stderr).to_string(),
            ));
        }
        let mut diff = String::from_utf8_lossy(&output.stdout).to_string();
        let mut name_command = Command::new("git");
        name_command.arg("diff").arg("--name-only").arg("--");
        for path in paths {
            name_command.arg(path);
        }
        let name_output = name_command
            .current_dir(self.workspace_root)
            .output()
            .map_err(|error| PatchError::Git(error.to_string()))?;
        if !name_output.status.success() {
            return Err(PatchError::Git(
                String::from_utf8_lossy(&name_output.stderr).to_string(),
            ));
        }
        let mut changed_paths = String::from_utf8_lossy(&name_output.stdout)
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| line.replace('\\', "/"))
            .collect::<Vec<_>>();
        let untracked_output = Command::new("git")
            .args(["ls-files", "--others", "--exclude-standard", "--"])
            .args(paths)
            .current_dir(self.workspace_root)
            .output()
            .map_err(|error| PatchError::Git(error.to_string()))?;
        if !untracked_output.status.success() {
            return Err(PatchError::Git(
                String::from_utf8_lossy(&untracked_output.stderr).to_string(),
            ));
        }
        for path in String::from_utf8_lossy(&untracked_output.stdout)
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| line.replace('\\', "/"))
        {
            if !changed_paths.contains(&path) {
                changed_paths.push(path.clone());
            }
            let text = fs::read_to_string(contained_path(self.workspace_root, &path)?)?;
            diff.push_str(&format!(
                "--- /dev/null\n+++ b/{path}\n@@ untracked @@\n+{text}"
            ));
            if !diff.ends_with('\n') {
                diff.push('\n');
            }
        }
        Ok(ActualDiffArtifactV1 {
            base_ref: "HEAD".into(),
            paths: changed_paths,
            diff_hash: stable_text_hash(&diff),
            diff,
        })
    }

    pub(crate) fn actual_git_diff_task_scoped(
        &self,
        paths: &[String],
    ) -> Result<ActualDiffArtifactV1, PatchError> {
        use crate::workspace_tools::TaskReadScope;
        let scope = TaskReadScope::new(
            self.workspace_root,
            &self.contract.allowed_paths,
            &self.contract.forbidden_paths,
        )
        .map_err(PatchError::Validation)?;
        let selections = paths
            .iter()
            .map(|path| scope.resolve_requested(path, true))
            .collect::<Result<Vec<_>, _>>()
            .map_err(PatchError::Validation)?;

        // Enumerate index path names only. A broad diff/name-only invocation
        // could already read forbidden working-tree contents before filtering.
        let index = self.task_scoped_git(&["ls-files", "--cached", "-z"], &[])?;
        let index_paths = index
            .split(|byte| *byte == 0)
            .filter(|raw| !raw.is_empty())
            .map(|raw| {
                std::str::from_utf8(raw)
                    .map(str::to_owned)
                    .map_err(|_| PatchError::Git("task index path is not UTF-8".into()))
            })
            .collect::<Result<BTreeSet<_>, _>>()?;
        let mut tracked = BTreeSet::new();
        for path in &index_paths {
            let candidate = self.workspace_root.join(path);
            if scope.selected_candidate(&candidate, &selections).is_some() {
                // A tracked file replaced by a directory still has a deletion
                // to report. Refuse an ambiguous index namespace before Git
                // could expand that directory pathspec into indexed children.
                let descendant_prefix = format!("{path}/");
                if index_paths
                    .range(descendant_prefix.clone()..)
                    .next()
                    .is_some_and(|other| other.starts_with(&descendant_prefix))
                {
                    return Err(PatchError::Validation(
                        "task diff index has an ambiguous file/directory path".into(),
                    ));
                }
                tracked.insert(path.to_owned());
            }
        }

        let mut diff = String::new();
        let mut changed_paths = BTreeSet::new();
        let tracked = tracked.into_iter().collect::<Vec<_>>();
        // Keep quoted Windows argv comfortably below 32K UTF-16 units. A broad
        // directory selection is split rather than becoming an unscoped call.
        let mut offset = 0;
        while offset < tracked.len() {
            let mut end = offset;
            let mut units = 1024usize;
            while end < tracked.len() && end - offset < 64 {
                let next = tracked[end]
                    .encode_utf16()
                    .count()
                    .saturating_mul(2)
                    .saturating_add(3);
                if units.saturating_add(next) > 24_000 {
                    break;
                }
                units += next;
                end += 1;
            }
            if end == offset {
                return Err(PatchError::Validation(
                    "task diff path exceeds the bounded command line".into(),
                ));
            }
            let selected = &tracked[offset..end];
            let body = self.task_scoped_git(
                &[
                    "diff",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-renames",
                    "--no-color",
                    "--ignore-submodules=all",
                    "--",
                ],
                selected,
            )?;
            diff.push_str(&String::from_utf8_lossy(&body));
            let names = self.task_scoped_git(
                &[
                    "diff",
                    "--name-only",
                    "-z",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-renames",
                    "--ignore-submodules=all",
                    "--",
                ],
                selected,
            )?;
            for raw in names.split(|byte| *byte == 0).filter(|raw| !raw.is_empty()) {
                let path = std::str::from_utf8(raw)
                    .map_err(|_| PatchError::Git("task diff path is not UTF-8".into()))?;
                if !selected.iter().any(|selected| selected == path) {
                    return Err(PatchError::Git(
                        "literal task diff returned an unselected path".into(),
                    ));
                }
                changed_paths.insert(path.to_owned());
            }
            offset = end;
        }

        for file in scope
            .selected_files(&selections)
            .map_err(PatchError::Validation)?
        {
            // Git tracks path names, not every object reachable through an
            // indexed alias. The walker retains the lexical worktree path.
            let path = scope.relative_path(&file).map_err(PatchError::Validation)?;
            if index_paths.contains(&path) {
                continue;
            }
            let Some(resolved) = scope.selected_candidate(&file, &selections) else {
                continue;
            };
            let text = fs::read_to_string(&resolved)?;
            changed_paths.insert(path.clone());
            diff.push_str(&format!(
                "--- /dev/null\n+++ b/{path}\n@@ untracked @@\n+{text}"
            ));
            if !diff.ends_with('\n') {
                diff.push('\n');
            }
        }
        // Empty selection is an explicit empty artifact: never git diff([]).
        Ok(ActualDiffArtifactV1 {
            base_ref: "HEAD".into(),
            paths: changed_paths.into_iter().collect(),
            diff_hash: stable_text_hash(&diff),
            diff,
        })
    }

    fn task_scoped_git(&self, args: &[&str], paths: &[String]) -> Result<Vec<u8>, PatchError> {
        let mut command = Command::new("git");
        command
            .args([
                "--no-pager",
                "--no-optional-locks",
                "--literal-pathspecs",
                "-c",
                "core.ignorecase=false",
            ])
            .args(args)
            .args(paths)
            .current_dir(self.workspace_root);
        // Caller environment must not redirect the authoritative task index or
        // turn this closed local read into another Git workspace operation.
        for (name, _) in std::env::vars_os() {
            if name
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("GIT_")
            {
                command.env_remove(name);
            }
        }
        let output = command
            .output()
            .map_err(|error| PatchError::Git(error.to_string()))?;
        if !output.status.success() {
            return Err(PatchError::Git(
                String::from_utf8_lossy(&output.stderr).to_string(),
            ));
        }
        Ok(output.stdout)
    }

    fn validate_proposal(&self, proposal: &PatchProposalV1) -> Result<(), PatchError> {
        if proposal.schema_version != EXECUTION_CONTRACT_SCHEMA_VERSION {
            return Err(PatchError::Validation("unsupported patch schema".into()));
        }
        if proposal.operations.is_empty() || proposal.target_paths.is_empty() {
            return Err(PatchError::Validation("patch has no operations".into()));
        }
        if proposal.target_paths.len() != 1 {
            return Err(PatchError::Validation(
                "T-0023D supports one target file per patch".into(),
            ));
        }
        for path in &proposal.target_paths {
            validate_relative_path(path)?;
            if !self.path_allowed(path) {
                return Err(PatchError::OutOfScope(path.clone()));
            }
        }
        for operation in &proposal.operations {
            validate_relative_path(&operation.path)?;
            if !proposal.target_paths.contains(&operation.path) {
                return Err(PatchError::OutOfScope(operation.path.clone()));
            }
            if operation.old == operation.new {
                return Err(PatchError::Validation(
                    "replace operation old and new text must differ".into(),
                ));
            }
        }
        let create_only = proposal
            .operations
            .iter()
            .any(|operation| operation.old.is_empty());
        if create_only {
            if proposal.operations.len() != 1 || !proposal.expected_preimage_hashes.is_empty() {
                return Err(PatchError::Validation(
                    "create-only patch must contain one operation and no preimage hashes".into(),
                ));
            }
            let target = &proposal.target_paths[0];
            if read_patch_text(self.workspace_root, target)?.is_some() {
                return Err(PatchError::StaleBase(format!(
                    "create target already exists: {target}"
                )));
            }
        } else {
            for expected in &proposal.expected_preimage_hashes {
                let text = read_patch_text(self.workspace_root, &expected.path)?
                    .ok_or_else(|| PatchError::StaleBase(expected.path.clone()))?;
                let actual = stable_text_hash(&text);
                if actual != expected.hash {
                    return Err(PatchError::StaleBase(expected.path.clone()));
                }
            }
        }
        let (current_base_hash, _) =
            capture_patch_preimage(self.workspace_root, &proposal.target_paths)?;
        if proposal.base_snapshot_hash != current_base_hash {
            return Err(PatchError::StaleBase("base_snapshot_hash".into()));
        }
        Ok(())
    }

    fn compute_before_after(
        &self,
        proposal: &PatchProposalV1,
    ) -> Result<Vec<FileBeforeAfter>, PatchError> {
        let mut files = Vec::new();
        for path in &proposal.target_paths {
            let current = read_patch_text(self.workspace_root, path)?;
            let was_absent = current.is_none();
            let mut text = current.unwrap_or_default();
            let before = text.clone();
            for operation in proposal.operations.iter().filter(|op| &op.path == path) {
                if operation.old.is_empty() {
                    if !was_absent || proposal.operations.len() != 1 {
                        return Err(PatchError::Conflict(format!(
                            "create-only operation requires an absent target: {path}"
                        )));
                    }
                    text = operation.new.clone();
                    continue;
                }
                if was_absent {
                    return Err(PatchError::Conflict(format!(
                        "replace operation requires an existing target: {path}"
                    )));
                }
                let count = text.matches(&operation.old).count();
                if count != 1 {
                    return Err(PatchError::Conflict(format!(
                        "{} matched {} times in {}",
                        operation.old, count, path
                    )));
                }
                text = text.replacen(&operation.old, &operation.new, 1);
            }
            files.push(FileBeforeAfter {
                path: path.clone(),
                before,
                after: text,
                was_absent,
            });
        }
        Ok(files)
    }

    fn path_allowed(&self, path: &str) -> bool {
        let normalized = path.replace('\\', "/");
        if self
            .contract
            .forbidden_paths
            .iter()
            .any(|forbidden| path_is_under(&normalized, forbidden))
        {
            return false;
        }
        self.contract
            .allowed_paths
            .iter()
            .any(|allowed| path_is_under(&normalized, allowed))
    }
}

pub fn compare_patches(parent: &PatchProposalV1, candidate: &PatchProposalV1) -> PatchComparisonV1 {
    let parent_files = parent.target_paths.iter().cloned().collect::<BTreeSet<_>>();
    let candidate_files = candidate
        .target_paths
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>();
    let files_added = candidate_files
        .difference(&parent_files)
        .cloned()
        .collect::<Vec<_>>();
    let files_removed = parent_files
        .difference(&candidate_files)
        .cloned()
        .collect::<Vec<_>>();
    let files_modified = candidate_files
        .intersection(&parent_files)
        .cloned()
        .collect::<Vec<_>>();
    let superseded_operations = parent
        .operations
        .iter()
        .filter(|old| {
            candidate
                .operations
                .iter()
                .any(|new| new.path == old.path && new.old == old.old && new.new != old.new)
        })
        .count();
    let scope_warnings = candidate
        .operations
        .iter()
        .filter(|operation| !candidate.target_paths.contains(&operation.path))
        .map(|operation| format!("operation outside target paths: {}", operation.path))
        .collect();
    PatchComparisonV1 {
        parent_patch_id: parent.patch_id.clone(),
        candidate_patch_id: candidate.patch_id.clone(),
        files_added,
        files_removed,
        files_modified,
        superseded_operations,
        net_operation_delta: candidate.operations.len() as isize - parent.operations.len() as isize,
        scope_warnings,
    }
}

pub fn verify_model_completion_claim(
    model_claim: &str,
    tests_passed: bool,
    actual_diff: &ActualDiffArtifactV1,
) -> Result<(), PatchError> {
    if model_claim.trim().is_empty() {
        return Err(PatchError::FalseSuccess("empty completion claim".into()));
    }
    if !tests_passed {
        return Err(PatchError::FalseSuccess(
            "model completion claim rejected because tests did not pass".into(),
        ));
    }
    if actual_diff.diff.trim().is_empty() {
        return Err(PatchError::FalseSuccess(
            "model completion claim rejected because actual diff is empty".into(),
        ));
    }
    Ok(())
}

#[derive(Clone, Debug)]
struct FileBeforeAfter {
    path: String,
    before: String,
    after: String,
    was_absent: bool,
}

fn render_preview_diff(files: &[FileBeforeAfter]) -> String {
    let mut diff = String::new();
    for file in files {
        diff.push_str(&format!("--- a/{}\n+++ b/{}\n", file.path, file.path));
        diff.push_str("@@ structured-replace @@\n");
        diff.push_str(&format!("-{}\n", file.before.trim_end()));
        diff.push_str(&format!("+{}\n", file.after.trim_end()));
    }
    diff
}

fn path_is_under(path: &str, root: &str) -> bool {
    let root = root.replace('\\', "/");
    root == "." || path == root || path.starts_with(&format!("{root}/"))
}

fn validate_relative_path(path: &str) -> Result<(), PatchError> {
    let relative = Path::new(path);
    if path.trim().is_empty()
        || relative.is_absolute()
        || path.contains('\0')
        || path.contains(':')
        || relative
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err(PatchError::OutOfScope(path.into()));
    }
    Ok(())
}

fn contained_path(root: &Path, relative_path: &str) -> Result<PathBuf, PatchError> {
    validate_relative_path(relative_path)?;
    let root = root.canonicalize()?;
    let path = root.join(relative_path);
    let mut existing_parent = path
        .parent()
        .ok_or_else(|| PatchError::OutOfScope(relative_path.into()))?;
    // Resolve the nearest existing parent without creating anything. This
    // helper is also used by preview, preimage capture and read-only recovery.
    loop {
        match fs::symlink_metadata(existing_parent) {
            Ok(_) => break,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                existing_parent = existing_parent
                    .parent()
                    .ok_or_else(|| PatchError::OutOfScope(relative_path.into()))?;
            }
            Err(error) => return Err(error.into()),
        }
    }
    if !existing_parent.canonicalize()?.starts_with(&root) {
        return Err(PatchError::OutOfScope(relative_path.into()));
    }
    reject_link_or_reparse_target(&path)?;
    Ok(path)
}

pub fn capture_patch_preimage(
    root: &Path,
    paths: &[String],
) -> Result<(String, Vec<FileHashV1>), PatchError> {
    let mut snapshot = String::new();
    let mut hashes = Vec::new();
    for path in paths {
        validate_relative_path(path)?;
        snapshot.push_str(path);
        snapshot.push('\0');
        match read_patch_text(root, path)? {
            Some(text) => {
                snapshot.push_str(&text);
                hashes.push(FileHashV1 {
                    path: path.clone(),
                    hash: stable_text_hash(&text),
                });
            }
            None => snapshot.push_str("ABSENT"),
        }
        snapshot.push('\0');
    }
    Ok((stable_text_hash(&snapshot), hashes))
}

fn read_patch_text(root: &Path, relative_path: &str) -> Result<Option<String>, PatchError> {
    let path = contained_path(root, relative_path)?;
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(PatchError::Io(error.to_string())),
    }
}

fn write_new_patch_temporary(path: &Path, text: &str) -> Result<(), PatchError> {
    // A preexisting file, hardlink, symlink or reparse point is never opened
    // for writing, and an unsuccessful exclusive open grants no cleanup right.
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    let result = file
        .write_all(text.as_bytes())
        .and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = result {
        let _ = fs::remove_file(path);
        return Err(error.into());
    }
    Ok(())
}

fn create_patch_temporary(target: &Path, text: &str) -> Result<PathBuf, PatchError> {
    let path = target.with_file_name(format!(
        ".catdesk-patch-{}.tmp",
        uuid::Uuid::new_v4().simple()
    ));
    write_new_patch_temporary(&path, text)?;
    Ok(path)
}

fn atomic_create_contained(root: &Path, relative_path: &str, text: &str) -> Result<(), PatchError> {
    let path = contained_path(root, relative_path)?;
    // Directory creation is a mutation and belongs only to authorized apply.
    fs::create_dir_all(
        path.parent()
            .ok_or_else(|| PatchError::OutOfScope(relative_path.into()))?,
    )?;
    let path = contained_path(root, relative_path)?;
    match fs::symlink_metadata(&path) {
        Ok(_) => {
            return Err(PatchError::StaleBase(format!(
                "create target already exists: {relative_path}"
            )));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(PatchError::Io(error.to_string())),
    }
    let tmp = create_patch_temporary(&path, text)?;
    let link_result = fs::hard_link(&tmp, &path);
    let _ = fs::remove_file(&tmp);
    link_result.map_err(|error| PatchError::StaleBase(error.to_string()))?;
    Ok(())
}

fn atomic_write_contained(root: &Path, relative_path: &str, text: &str) -> Result<(), PatchError> {
    let path = contained_path(root, relative_path)?;
    let tmp = create_patch_temporary(&path, text)?;
    let result = (|| {
        // Recheck the destination after preparing bytes; this is not authority
        // to replay an interrupted apply or to defeat concurrent local writers.
        let path = contained_path(root, relative_path)?;
        fs::rename(&tmp, &path)?;
        Ok(())
    })();
    let _ = fs::remove_file(&tmp);
    result
}

fn reject_link_or_reparse_target(path: &Path) -> Result<(), PatchError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(PatchError::Io(error.to_string())),
    };
    if meta.file_type().is_symlink() {
        return Err(PatchError::OutOfScope(format!(
            "refusing to patch symlink target {}",
            path.display()
        )));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(PatchError::OutOfScope(format!(
                "refusing to patch Windows reparse-point target {}",
                path.display()
            )));
        }
    }
    if !meta.is_file() {
        return Err(PatchError::OutOfScope(format!(
            "refusing to patch non-regular target {}",
            path.display()
        )));
    }
    Ok(())
}

pub fn stable_text_hash(text: &str) -> String {
    format!("sha256:{}", sha256_hex(text.as_bytes()))
}

fn sha256_hex(input: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h = [
        0x6a09e667u32,
        0xbb67ae85,
        0x3c6ef372,
        0xa54ff53a,
        0x510e527f,
        0x9b05688c,
        0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (input.len() as u64) * 8;
    let mut data = input.to_vec();
    data.push(0x80);
    while (data.len() % 64) != 56 {
        data.push(0);
    }
    data.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in data.chunks(64) {
        let mut w = [0u32; 64];
        for (i, word) in w.iter_mut().take(16).enumerate() {
            let start = i * 4;
            *word = u32::from_be_bytes([
                chunk[start],
                chunk[start + 1],
                chunk[start + 2],
                chunk[start + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    h.iter().map(|word| format!("{word:08x}")).collect()
}

impl From<std::io::Error> for PatchError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_workspace(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("catdesk-patch-{name}-{}", std::process::id()));
        if root.exists() {
            fs::remove_dir_all(&root).expect("clear temp workspace");
        }
        fs::create_dir_all(root.join("src")).expect("create src");
        Command::new("git")
            .arg("init")
            .current_dir(&root)
            .output()
            .expect("git init");
        root
    }

    fn commit_all(root: &Path) {
        Command::new("git")
            .arg("add")
            .arg(".")
            .current_dir(root)
            .output()
            .expect("git add");
        let output = Command::new("git")
            .args([
                "-c",
                "user.name=CatDesk Test",
                "-c",
                "user.email=catdesk@example.invalid",
                "commit",
                "-m",
                "baseline",
            ])
            .current_dir(root)
            .output()
            .expect("git commit");
        assert!(
            output.status.success(),
            "git commit failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn contract(root: &Path) -> ExecutionContractV1 {
        let mut contract: ExecutionContractV1 = serde_json::from_str(include_str!(
            "../../tests/fixtures/delegated/execution_contract_v1.json"
        ))
        .expect("fixture parses");
        contract.task_id = "run-t0017".into();
        contract.workspace = root.display().to_string();
        contract.allowed_paths = vec!["src".into()];
        contract.forbidden_paths = vec![".git".into(), "target".into()];
        contract
    }

    fn proposal(
        root: &Path,
        patch_id: &str,
        parent: Option<PatchId>,
        old: &str,
        new: &str,
    ) -> PatchProposalV1 {
        let path = "src/bug.txt";
        let text = fs::read_to_string(root.join(path)).expect("read bug file");
        let base_snapshot_hash = stable_text_hash(&format!("{path}\0{text}\0"));
        PatchProposalV1 {
            schema_version: 1,
            patch_id: PatchId::new(patch_id).expect("patch id"),
            parent_patch_id: parent,
            run_id: RunId::new("run-t0017").expect("run id"),
            turn_id: TurnId::new("turn-1").expect("turn id"),
            base_snapshot_hash,
            target_paths: vec![path.into()],
            expected_preimage_hashes: vec![FileHashV1 {
                path: path.into(),
                hash: stable_text_hash(&text),
            }],
            operations: vec![ReplaceOperationV1 {
                path: path.into(),
                old: old.into(),
                new: new.into(),
            }],
            model_rationale: "fix disposable bug".into(),
            claimed_acceptance_criteria: vec!["test passes".into()],
        }
    }

    fn create_proposal(root: &Path, patch_id: &str, path: &str, new: &str) -> PatchProposalV1 {
        let paths = vec![path.to_string()];
        let (base_snapshot_hash, expected_preimage_hashes) =
            capture_patch_preimage(root, &paths).expect("capture absent preimage");
        PatchProposalV1 {
            schema_version: 1,
            patch_id: PatchId::new(patch_id).expect("patch id"),
            parent_patch_id: None,
            run_id: RunId::new("run-t0017").expect("run id"),
            turn_id: TurnId::new("turn-1").expect("turn id"),
            base_snapshot_hash,
            target_paths: paths,
            expected_preimage_hashes,
            operations: vec![ReplaceOperationV1 {
                path: path.into(),
                old: String::new(),
                new: new.into(),
            }],
            model_rationale: "create bounded artifact".into(),
            claimed_acceptance_criteria: vec!["artifact exists".into()],
        }
    }

    #[test]
    fn create_only_patch_previews_applies_and_records_untracked_diff() {
        let root = temp_workspace("create");
        let contract = contract(&root);
        let engine = PatchEngine::new(&root, &contract).expect("engine");
        let proposal = create_proposal(&root, "patch-create", "src/new.txt", "hello\n");
        assert!(proposal.expected_preimage_hashes.is_empty());
        let preview = engine.preview(&proposal).expect("preview create");
        assert_eq!(preview.status, PatchPreviewStatus::Accepted);
        assert!(preview.preview_diff.contains("hello"));
        let result = engine.apply(&proposal).expect("apply create");
        assert_eq!(result.status, PatchApplyStatus::Applied);
        assert_eq!(
            fs::read_to_string(root.join("src/new.txt")).unwrap(),
            "hello\n"
        );
        assert!(result.actual_diff.contains("+++ b/src/new.txt"));
        assert_eq!(result.actual_paths_changed, vec!["src/new.txt"]);
    }

    #[test]
    fn preview_and_preimage_do_not_create_absent_parent_directories() {
        let root = temp_workspace("preview-nested-read-only");
        let contract = contract(&root);
        let engine = PatchEngine::new(&root, &contract).unwrap();
        let path = "src/missing/nested/artifact.txt";
        let proposal = create_proposal(&root, "patch-read-only", path, "hello\n");
        let created_by_capture = root.join("src/missing").exists();
        let preview = engine.preview(&proposal);
        let created_by_preview = root.join("src/missing").exists();
        let captured_again = capture_patch_preimage(&root, &[path.into()]);
        assert!(root.starts_with(std::env::temp_dir()));
        fs::remove_dir_all(&root).unwrap();
        assert!(preview.is_ok());
        assert!(captured_again.is_ok());
        assert!(
            !created_by_capture,
            "preimage capture created missing directories"
        );
        assert!(!created_by_preview, "preview created missing directories");
    }

    #[test]
    fn patch_apply_does_not_write_legacy_temporary_hardlink() {
        let root = temp_workspace("temporary-hardlink");
        fs::write(root.join("src/bug.txt"), "answer=41\n").unwrap();
        let protected = root.join("outside-scope.txt");
        fs::write(&protected, "preserve fixture outside assigned src\n").unwrap();
        commit_all(&root);
        let linked_temp = root
            .join("src/bug.txt")
            .with_extension(format!("catdesk-tmp-{}", std::process::id()));
        fs::hard_link(&protected, &linked_temp).unwrap();
        let contract = contract(&root);
        let engine = PatchEngine::new(&root, &contract).unwrap();
        let patch = proposal(&root, "patch-temp-hardlink", None, "answer=41", "answer=42");
        let result = engine.apply(&patch);
        let observed_protected = fs::read_to_string(&protected).unwrap();
        let observed_target = fs::read_to_string(root.join("src/bug.txt")).unwrap();
        assert!(root.starts_with(std::env::temp_dir()));
        fs::remove_dir_all(&root).unwrap();
        assert!(result.is_ok());
        assert_eq!(observed_target, "answer=42\n");
        assert_eq!(
            observed_protected,
            "preserve fixture outside assigned src\n"
        );
    }

    #[test]
    fn nested_creation_is_deferred_until_authorized_apply() {
        let root = temp_workspace("nested-apply");
        let contract = contract(&root);
        let engine = PatchEngine::new(&root, &contract).unwrap();
        let patch = create_proposal(&root, "patch-nested", "src/new/nested/file.txt", "hello\n");
        engine.preview(&patch).unwrap();
        assert!(!root.join("src/new").exists());
        let applied = engine.apply(&patch).unwrap();
        assert_eq!(applied.status, PatchApplyStatus::Applied);
        assert_eq!(
            fs::read_to_string(root.join("src/new/nested/file.txt")).unwrap(),
            "hello\n"
        );
        assert!(applied.actual_diff.contains("src/new/nested/file.txt"));
        assert!(
            !fs::read_dir(root.join("src/new/nested"))
                .unwrap()
                .any(|entry| {
                    entry
                        .unwrap()
                        .file_name()
                        .to_string_lossy()
                        .starts_with(".catdesk-patch-")
                })
        );
        assert!(root.starts_with(std::env::temp_dir()));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn exclusive_temporary_creation_preserves_preexisting_link_and_bytes() {
        let root = temp_workspace("exclusive-temp");
        let protected = root.join("outside-scope.txt");
        fs::write(&protected, "retained sentinel\n").unwrap();
        let existing = root.join("src/preexisting.tmp");
        fs::hard_link(&protected, &existing).unwrap();
        assert!(write_new_patch_temporary(&existing, "replacement").is_err());
        assert_eq!(
            fs::read_to_string(&protected).unwrap(),
            "retained sentinel\n"
        );
        assert_eq!(
            fs::read_to_string(&existing).unwrap(),
            "retained sentinel\n"
        );
        let new = root.join("src/owned.tmp");
        write_new_patch_temporary(&new, "owned bytes").unwrap();
        assert_eq!(fs::read_to_string(&new).unwrap(), "owned bytes");
        assert!(root.starts_with(std::env::temp_dir()));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn create_only_patch_rejects_existing_or_raced_target() {
        let root = temp_workspace("create-race");
        let contract = contract(&root);
        let engine = PatchEngine::new(&root, &contract).expect("engine");
        let proposal = create_proposal(&root, "patch-create-race", "src/new.txt", "hello\n");
        engine.preview(&proposal).expect("preview while absent");
        fs::write(root.join("src/new.txt"), "racer\n").expect("create raced target");
        assert!(matches!(
            engine.apply(&proposal),
            Err(PatchError::StaleBase(_))
        ));
        assert_eq!(
            fs::read_to_string(root.join("src/new.txt")).unwrap(),
            "racer\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn create_only_patch_rejects_dangling_symlink_target() {
        use std::os::unix::fs::symlink;

        let root = temp_workspace("create-dangling-link");
        symlink(root.join("missing-target"), root.join("src/new.txt")).expect("symlink");
        let contract = contract(&root);
        let engine = PatchEngine::new(&root, &contract).expect("engine");
        let paths = vec!["src/new.txt".to_string()];
        assert!(matches!(
            capture_patch_preimage(&root, &paths),
            Err(PatchError::OutOfScope(_))
        ));
        let _ = engine;
    }

    #[test]
    fn patch_preview_and_apply_records_actual_diff() {
        let root = temp_workspace("apply");
        fs::write(root.join("src/bug.txt"), "answer=41\n").expect("write bug");
        commit_all(&root);
        let contract = contract(&root);
        let engine = PatchEngine::new(&root, &contract).expect("engine");
        let proposal = proposal(&root, "patch-1", None, "answer=41", "answer=42");
        let preview = engine.preview(&proposal).expect("preview");
        assert_eq!(preview.status, PatchPreviewStatus::Accepted);
        assert!(preview.preview_diff.contains("answer=42"));
        let result = engine.apply(&proposal).expect("apply");
        assert_eq!(result.status, PatchApplyStatus::Applied);
        assert!(result.actual_diff.contains("answer=42"));
        assert_ne!(result.before_hashes[0].hash, result.after_hashes[0].hash);
    }

    #[test]
    fn stale_base_patch_is_rejected() {
        let root = temp_workspace("stale");
        fs::write(root.join("src/bug.txt"), "answer=41\n").expect("write bug");
        commit_all(&root);
        let contract = contract(&root);
        let engine = PatchEngine::new(&root, &contract).expect("engine");
        let mut proposal = proposal(&root, "patch-stale", None, "answer=41", "answer=42");
        proposal.expected_preimage_hashes[0].hash = "fnv1a64:stale".into();
        assert!(matches!(
            engine.preview(&proposal),
            Err(PatchError::StaleBase(path)) if path == "src/bug.txt"
        ));
    }

    #[test]
    fn out_of_scope_patch_is_blocked() {
        let root = temp_workspace("scope");
        fs::write(root.join("src/bug.txt"), "answer=41\n").expect("write bug");
        fs::write(root.join("secret.txt"), "secret\n").expect("write secret");
        commit_all(&root);
        let contract = contract(&root);
        let engine = PatchEngine::new(&root, &contract).expect("engine");
        let mut proposal = proposal(&root, "patch-scope", None, "secret", "public");
        proposal.target_paths = vec!["secret.txt".into()];
        proposal.operations[0].path = "secret.txt".into();
        proposal.expected_preimage_hashes = vec![FileHashV1 {
            path: "secret.txt".into(),
            hash: stable_text_hash("secret\n"),
        }];
        proposal.base_snapshot_hash = stable_text_hash("secret.txt\0secret\n\0");
        assert!(matches!(
            engine.preview(&proposal),
            Err(PatchError::OutOfScope(path)) if path == "secret.txt"
        ));
    }

    #[test]
    fn patch_revision_compares_to_parent() {
        let root = temp_workspace("compare");
        fs::write(root.join("src/bug.txt"), "answer=41\n").expect("write bug");
        commit_all(&root);
        let parent = proposal(&root, "patch-parent", None, "answer=41", "answer=43");
        let candidate = proposal(
            &root,
            "patch-child",
            Some(parent.patch_id.clone()),
            "answer=41",
            "answer=42",
        );
        let comparison = compare_patches(&parent, &candidate);
        assert_eq!(comparison.parent_patch_id, parent.patch_id);
        assert_eq!(comparison.candidate_patch_id, candidate.patch_id);
        assert_eq!(comparison.superseded_operations, 1);
        assert_eq!(comparison.files_modified, vec!["src/bug.txt"]);
    }

    #[test]
    fn model_cannot_self_declare_verified_success() {
        let artifact = ActualDiffArtifactV1 {
            base_ref: "HEAD".into(),
            paths: vec!["src/bug.txt".into()],
            diff_hash: stable_text_hash(""),
            diff: String::new(),
        };
        assert!(matches!(
            verify_model_completion_claim("done", true, &artifact),
            Err(PatchError::FalseSuccess(message)) if message.contains("actual diff")
        ));
        let artifact = ActualDiffArtifactV1 {
            diff: "diff --git a/src/bug.txt b/src/bug.txt".into(),
            diff_hash: stable_text_hash("diff"),
            ..artifact
        };
        assert!(matches!(
            verify_model_completion_claim("done", false, &artifact),
            Err(PatchError::FalseSuccess(message)) if message.contains("tests")
        ));
        assert!(verify_model_completion_claim("done", true, &artifact).is_ok());
    }

    #[test]
    fn disposable_bug_fix_cycle_completes_after_repair() {
        let root = temp_workspace("cycle");
        fs::write(root.join("src/bug.txt"), "answer=41\n").expect("write bug");
        commit_all(&root);
        let contract = contract(&root);
        let engine = PatchEngine::new(&root, &contract).expect("engine");

        let bad = proposal(&root, "patch-bad", None, "answer=41", "answer=43");
        engine.apply(&bad).expect("apply bad patch");
        let test_passed = fs::read_to_string(root.join("src/bug.txt"))
            .expect("read")
            .contains("answer=42");
        assert!(!test_passed);

        let repaired = proposal(
            &root,
            "patch-good",
            Some(bad.patch_id.clone()),
            "answer=43",
            "answer=42",
        );
        let comparison = compare_patches(&bad, &repaired);
        assert_eq!(comparison.files_modified, vec!["src/bug.txt"]);
        let result = engine.apply(&repaired).expect("apply repaired patch");
        let test_passed = fs::read_to_string(root.join("src/bug.txt"))
            .expect("read")
            .contains("answer=42");
        assert!(test_passed);
        let diff = ActualDiffArtifactV1 {
            base_ref: "HEAD".into(),
            paths: result.actual_paths_changed,
            diff_hash: stable_text_hash(&result.actual_diff),
            diff: result.actual_diff,
        };
        verify_model_completion_claim("fixed", test_passed, &diff).expect("verified");
    }
}
