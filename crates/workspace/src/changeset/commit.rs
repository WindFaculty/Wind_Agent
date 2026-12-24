//! Atomic multi-file commit with a write-ahead journal (DES-G3-041).
//!
//! Order: per-workspace lock -> validate everything -> write `.<name>.wa-tmp-<id>`
//! temps and fsync -> put pre-images into CAS -> write+fsync the journal header
//! -> apply each step -> append progress lines -> record `committed` -> audit
//! -> events. Every failure (including Win32 error 32) rolls back by comparing
//! each target's current hash with its pre/post image.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use windagent_types::{ChangeSetId, WorkspaceId};
use windagent_workspace_api::{ChangeSource, VersionToken};

use crate::changeset::journal::StepKind;
use crate::changeset::{ChangeSet, ChangeSetHunk, OpKind};
use crate::error::WorkspaceError;
use crate::paths::path_string;

/// Stages of a commit, exposed so tests can crash the process at each one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitStage {
    TempsWritten,
    JournalWritten,
    StepApplied(usize),
    AllApplied,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommittedFile {
    pub path: String,
    pub op: OpKind,
    pub pre_hash: Option<String>,
    pub post_hash: Option<String>,
    pub added: u64,
    pub removed: u64,
    pub hunks: Vec<ChangeSetHunk>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommittedChangeSet {
    pub id: ChangeSetId,
    pub workspace_id: WorkspaceId,
    pub source: ChangeSource,
    pub files: Vec<CommittedFile>,
}

pub(crate) struct PreparedStep {
    pub(crate) kind: StepKind,
    pub(crate) path: PathBuf,
    pub(crate) to: Option<PathBuf>,
    pub(crate) temp: Option<PathBuf>,
    pub(crate) temp_abs: Option<PathBuf>,
    pub(crate) pre_hash: Option<String>,
    pub(crate) post_hash: Option<String>,
    pub(crate) pre_bytes: Option<Vec<u8>>,
    pub(crate) new_bytes: Option<Vec<u8>>,
}

pub(crate) fn collect_files(changeset: &ChangeSet) -> Vec<CommittedFile> {
    changeset
        .ops
        .iter()
        .map(|op| CommittedFile {
            path: path_string(&op.path),
            op: op.kind,
            pre_hash: op.pre_hash.clone(),
            post_hash: op.post_hash.clone(),
            added: op.added,
            removed: op.removed,
            hunks: op.hunks.clone(),
        })
        .collect()
}

/// Rejects a ChangeSet whose recorded hash does not match its content.
pub(crate) fn check_hash(
    path: &Path,
    expected: Option<&str>,
    actual: &str,
) -> Result<(), WorkspaceError> {
    match expected {
        Some(expected) if !expected.eq_ignore_ascii_case(actual) => {
            Err(WorkspaceError::InvalidParams(format!(
                "hash mismatch for {}: expected {expected}, actual {actual}",
                path.display()
            )))
        }
        _ => Ok(()),
    }
}

pub(crate) fn check_base(
    path: &Path,
    expected: Option<&VersionToken>,
    actual: &VersionToken,
) -> Result<(), WorkspaceError> {
    let Some(expected) = expected else {
        return Ok(());
    };
    if expected.sha256.eq_ignore_ascii_case(&actual.sha256) {
        Ok(())
    } else {
        Err(WorkspaceError::Conflict {
            path: path.to_path_buf(),
            expected: expected.clone(),
            actual: actual.clone(),
        })
    }
}

pub(crate) fn temp_path(target: &Path, id: &str) -> PathBuf {
    let name = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    target
        .parent()
        .map(|parent| parent.join(format!(".{name}.wa-tmp-{id}")))
        .unwrap_or_else(|| PathBuf::from(format!(".{name}.wa-tmp-{id}")))
}

pub(crate) fn write_temp(path: &Path, bytes: &[u8]) -> Result<(), WorkspaceError> {
    let _ = fs::remove_file(path);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| WorkspaceError::io("create temp", path.to_path_buf(), error))?;
    file.write_all(bytes)
        .map_err(|error| WorkspaceError::io("write temp", path.to_path_buf(), error))?;
    file.sync_all()
        .map_err(|error| WorkspaceError::io("sync temp", path.to_path_buf(), error))
}

/// Retries operations transiently blocked by virus scanners, indexers or the
/// debouncer's file-id cache (Win32 32/1175) before giving up.
pub(crate) fn with_retry(
    mut op: impl FnMut() -> Result<(), windagent_platform::PlatformError>,
) -> Result<(), windagent_platform::PlatformError> {
    let mut last = None;
    for attempt in 0..5 {
        match op() {
            Ok(()) => return Ok(()),
            Err(error) if matches!(error.win32_code(), Some(32 | 1175)) && attempt < 4 => {
                last = Some(error);
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(error) => return Err(error),
        }
    }
    match last {
        Some(error) => Err(error),
        None => Err(windagent_platform::PlatformError::invalid_argument(
            "retry",
            "no attempt was made",
        )),
    }
}

pub(crate) fn remove_temps(steps: &[PreparedStep]) {
    for step in steps {
        if let Some(temp) = &step.temp_abs {
            let _ = fs::remove_file(temp);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;

    use tempfile::TempDir;
    use windagent_store::paths::ProfileRoot;

    use crate::WorkspaceError;
    use crate::changeset::ChangeSetDraft;
    use crate::registry::{Workspace, WorkspaceRegistry};

    /// Builds a temp workspace the same way `tests/common` does.
    fn fixture() -> (TempDir, Arc<Workspace>) {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("ws");
        fs::create_dir_all(&root).expect("workspace root");
        let profile = ProfileRoot::new(dir.path().join("profile"));
        let registry = WorkspaceRegistry::new(profile);
        let workspace = registry.open(&root).expect("open workspace");
        (dir, workspace)
    }

    #[tokio::test]
    async fn create_in_missing_parent_dirs_creates_file_at_commit() {
        let (_dir, workspace) = fixture();
        let target = workspace.root().join("nested/deep/types.ts");
        assert!(
            !target.parent().unwrap().exists(),
            "parent dirs must not exist before the op"
        );

        let changeset = ChangeSetDraft::new(workspace.clone())
            .create("nested/deep/types.ts", "export {};\n")
            .expect("compile accepts a missing parent chain")
            .build()
            .expect("build changeset");
        assert!(
            !target.parent().unwrap().exists(),
            "compiling alone must not create directories"
        );

        workspace.commit(changeset).await.expect("commit");
        assert_eq!(
            fs::read_to_string(&target).expect("created file exists"),
            "export {};\n"
        );
    }

    #[test]
    fn create_with_file_as_parent_component_is_an_error() {
        let (_dir, workspace) = fixture();
        fs::write(workspace.root().join("blocker"), "not a directory").expect("write blocker");

        let result = ChangeSetDraft::new(workspace.clone()).create("blocker/types.ts", "x\n");
        let error = result.expect_err("a file as parent component must be refused");
        assert!(
            matches!(error, WorkspaceError::InvalidParams(_)),
            "{error:?}"
        );
        assert!(error.to_string().contains("not a directory"), "{error}");
        assert!(!workspace.root().join("blocker/types.ts").exists());
    }

    #[test]
    fn create_with_escaping_path_is_rejected() {
        let (dir, workspace) = fixture();

        let result = ChangeSetDraft::new(workspace.clone()).create("../evil/types.ts", "x\n");
        let error = result.expect_err("an escaping path must be rejected");
        assert!(
            matches!(error, WorkspaceError::OutsideWorkspace { .. }),
            "{error:?}"
        );
        assert!(!dir.path().join("evil/types.ts").exists());
    }
}
