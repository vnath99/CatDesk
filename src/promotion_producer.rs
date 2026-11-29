//! Reuse the fixed reviewed-build path to locate its original producer.
//! The installation keeps its own canonical pair, rollback and transaction.
//! No review record, grant, snapshot or attestation is copied between roots.
use super::{ReviewedPromotionAuthorizationV1, ReviewedSourceSnapshotExpectedV1};
use crate::reviewed_build::{ReviewedBuildAttestationV2, validate_producer_attestation};
use crate::windows_protected_fs::ProtectedDirectoryGuard;
use std::path::Path;

const INVALID: &str = "REVIEWED_PROMOTION_PRODUCER_BINDING_INVALID";
const LOCAL_ONLY: &str = "REVIEWED_PROMOTION_PRODUCER_WORKSPACE_REQUIRES_LOCAL_PROFILE";

#[derive(Debug, PartialEq, Eq)]
struct Location {
    parents: Vec<String>,
    candidate: String,
    attempt: Option<String>,
}

fn location(relative: &str, local_only: bool) -> Result<Location, String> {
    if relative.is_empty()
        || relative.len() > 4096
        || relative.contains(['\\', ':'])
        || relative.chars().any(char::is_control)
    {
        return Err(INVALID.into());
    }
    let parts = relative.split('/').collect::<Vec<_>>();
    if parts
        .iter()
        .any(|part| part.is_empty() || matches!(*part, "." | ".."))
    {
        return Err(INVALID.into());
    }
    let fixed = parts
        .windows(2)
        .any(|pair| pair == ["target", "reviewed-builds"]);
    if !fixed {
        // Retain existing same-workspace paths; native producer validation is
        // still mandatory. Only the producer's fixed suffix permits descent.
        return Ok(Location {
            parents: vec![],
            candidate: relative.into(),
            attempt: None,
        });
    }
    if parts.len() < 4
        || parts[parts.len() - 4] != "target"
        || parts[parts.len() - 3] != "reviewed-builds"
        || parts[parts.len() - 1] != "catdesk.exe"
    {
        return Err(INVALID.into());
    }
    let id = parts[parts.len() - 2];
    if id.len() != 32
        || !id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(INVALID.into());
    }
    let parents = &parts[..parts.len() - 4];
    if !parents.is_empty() && !local_only {
        return Err(LOCAL_ONLY.into());
    }
    if parents.len() > 8
        || parents.iter().any(|part| {
            part.len() > 128
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                || ["target", "target-verify", "wake"]
                    .iter()
                    .any(|reserved| part.eq_ignore_ascii_case(reserved))
        })
    {
        return Err(INVALID.into());
    }
    Ok(Location {
        parents: parents.iter().map(|part| (*part).into()).collect(),
        candidate: parts[parts.len() - 4..].join("/"),
        attempt: Some(id.into()),
    })
}

/// Keep the entire installation-to-producer directory chain pinned while its
/// review, immutable snapshot, tools and candidate are revalidated.
pub(crate) struct ProducerBinding {
    guard: ProtectedDirectoryGuard,
    location: Location,
}

impl ProducerBinding {
    pub(crate) fn workspace(&self) -> &Path {
        self.guard.path()
    }

    pub(crate) fn is_nested(&self) -> bool {
        !self.location.parents.is_empty()
    }

    pub(crate) fn pin_existing_review_store(&self) -> Result<ProtectedDirectoryGuard, String> {
        self.guard.assert_stable(INVALID)?;
        let mut store = ProtectedDirectoryGuard::acquire(self.workspace(), INVALID)?;
        store.descend_existing(".catdesk", INVALID)?;
        store.descend_existing("autonomy", INVALID)?;
        Ok(store)
    }

    pub(crate) fn validate_attestation(
        &self,
        session: &str,
        record: &str,
        authority: &str,
        snapshot: &ReviewedSourceSnapshotExpectedV1,
        candidate_sha256: &str,
    ) -> Result<ReviewedBuildAttestationV2, String> {
        self.guard.assert_stable(INVALID)?;
        let attestation = validate_producer_attestation(
            self.workspace(),
            session,
            record,
            authority,
            snapshot,
            &self.location.candidate,
            candidate_sha256,
        )?;
        if self
            .location
            .attempt
            .as_deref()
            .is_some_and(|id| id != attestation.build_attempt_id)
        {
            return Err(INVALID.into());
        }
        self.guard.assert_stable(INVALID)?;
        Ok(attestation)
    }
}

pub(crate) fn for_relative(
    installation: &Path,
    relative: &str,
    local_only: bool,
) -> Result<ProducerBinding, String> {
    let location = location(relative, local_only)?;
    let mut guard = ProtectedDirectoryGuard::acquire(installation, INVALID)?;
    for name in &location.parents {
        guard.descend_existing(name, INVALID)?;
    }
    guard.assert_stable(INVALID)?;
    Ok(ProducerBinding { guard, location })
}

pub(crate) fn for_candidate(
    installation: &Path,
    candidate: &Path,
    local_only: bool,
) -> Result<ProducerBinding, String> {
    let root = super::canonical_directory(installation, INVALID)?;
    let full = super::canonical_workspace_file(&root, candidate, INVALID)?;
    let relative = full
        .strip_prefix(&root)
        .map_err(|_| INVALID)?
        .to_str()
        .ok_or(INVALID)?
        .replace('\\', "/");
    let binding = for_relative(&root, &relative, local_only)?;
    // New nested requests use the exact installation-relative fixed path.
    // This excludes alternate absolute/normalized/reparse spellings at the
    // external boundary; saved authorizations already carry this exact path.
    if binding.is_nested()
        && (candidate.is_absolute() || candidate.to_str() != Some(relative.as_str()))
    {
        return Err(INVALID.into());
    }
    Ok(binding)
}

pub(crate) fn for_authorization(
    installation: &Path,
    authorization: &ReviewedPromotionAuthorizationV1,
) -> Result<ProducerBinding, String> {
    let binding = for_relative(
        installation,
        &authorization.candidate_relative_path,
        authorization.local_backend_only,
    )?;
    if binding
        .location
        .attempt
        .as_deref()
        .is_some_and(|id| id != authorization.build_attempt_id)
    {
        return Err(INVALID.into());
    }
    Ok(binding)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn fixture() -> (PathBuf, String) {
        let root =
            std::env::temp_dir().join(format!("catdesk-producer-binding-{}", uuid::Uuid::new_v4()));
        let relative = format!(
            "review/target/reviewed-builds/{}/catdesk.exe",
            "a".repeat(32)
        );
        fs::create_dir_all(root.join(&relative).parent().unwrap()).unwrap();
        fs::write(
            root.join(&relative),
            b"inert candidate, not release authority",
        )
        .unwrap();
        (root.canonicalize().unwrap(), relative)
    }

    #[test]
    fn fixed_candidate_preserves_legacy_and_identifies_only_its_original_producer() {
        let id = "a".repeat(32);
        let same = location(&format!("target/reviewed-builds/{id}/catdesk.exe"), false).unwrap();
        assert!(same.parents.is_empty());
        assert_eq!(same.attempt.as_deref(), Some(id.as_str()));
        let nested = location(
            &format!("review/target/reviewed-builds/{id}/catdesk.exe"),
            true,
        )
        .unwrap();
        assert_eq!(nested.parents, ["review"]);
        assert_eq!(nested.candidate, same.candidate);
        assert!(
            location("build/candidate.exe", false)
                .unwrap()
                .parents
                .is_empty()
        );
        assert!(
            location(
                &format!("review/target/reviewed-builds/{id}/catdesk.exe"),
                false
            )
            .is_err()
        );
    }

    #[test]
    fn producer_path_refuses_traversal_aliases_malformed_suffix_and_unbounded_descent() {
        let suffix = format!("target/reviewed-builds/{}/catdesk.exe", "a".repeat(32));
        for path in [
            format!("../{suffix}"),
            format!("./{suffix}"),
            format!("review//{suffix}"),
            format!("review\\{suffix}"),
            format!(".catdesk/{suffix}"),
            format!("wake/{suffix}"),
            format!("TARGET/{suffix}"),
            format!("{}/{suffix}", ["x"; 9].join("/")),
            format!("review/{suffix}/extra.exe"),
            format!(
                "review/target/reviewed-builds/{}/catdesk.exe",
                "A".repeat(32)
            ),
            format!("review/target/reviewed-builds/{}/other.exe", "a".repeat(32)),
        ] {
            assert!(location(&path, true).is_err(), "{path}");
        }
    }

    #[test]
    fn real_producer_directory_is_pinned_and_no_missing_root_is_created() {
        let (root, relative) = fixture();
        {
            let binding = for_candidate(&root, Path::new(&relative), true).unwrap();
            assert_eq!(
                binding.workspace().canonicalize().unwrap(),
                root.join("review").canonicalize().unwrap()
            );
            assert!(binding.is_nested());
            assert!(binding.pin_existing_review_store().is_err());
            assert!(
                !root.join("review/.catdesk").exists(),
                "inspection cannot create review authority"
            );
            assert!(for_candidate(&root, &root.join(&relative), true).is_err());
            assert!(for_relative(&root, &relative.replace("review/", "missing/"), true).is_err());
            assert!(!root.join("missing").exists());
            binding.guard.assert_stable(INVALID).unwrap();
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn real_windows_producer_pin_prevents_rebinding_until_release() {
        let (root, relative) = fixture();
        let binding = for_candidate(&root, Path::new(&relative), true).unwrap();
        assert!(fs::rename(root.join("review"), root.join("renamed")).is_err());
        binding.guard.assert_stable(INVALID).unwrap();
        drop(binding);
        fs::rename(root.join("review"), root.join("renamed")).unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}
