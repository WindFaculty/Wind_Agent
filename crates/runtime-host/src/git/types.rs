//! Values exchanged by the Git domain layer, without protocol DTOs.

use windagent_scm_api::{
    GitCiRun, GitCommitFailureInfo, GitConflictEntry, GitFileEntry, GitOperationKind, GitPushMode,
};
use windagent_types::{
    ModelRef, OrchDispatchId, OrchRunId, OrchTaskId, SafeU64, SessionId, TurnId, WorkspaceId,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Status {
    pub workspace_id: WorkspaceId,
    pub is_repo: bool,
    pub root: String,
    pub branch: Option<String>,
    pub detached: bool,
    pub head_sha: Option<String>,
    pub upstream: Option<String>,
    pub ahead: SafeU64,
    pub behind: SafeU64,
    pub staged: Vec<GitFileEntry>,
    pub unstaged: Vec<GitFileEntry>,
    pub untracked: Vec<String>,
    pub conflicts: Vec<GitConflictEntry>,
    pub operation: Option<GitOperationKind>,
    pub commit_failure: Option<GitCommitFailureInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Commit {
    pub ok: bool,
    pub commit_sha: Option<String>,
    pub message: String,
    pub output: String,
    pub output_truncated: bool,
    pub hook_failed: bool,
    pub staged_files: Vec<GitFileEntry>,
    pub failure_saved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Push {
    pub ok: bool,
    pub rejected: bool,
    pub mode: GitPushMode,
    pub output: String,
    pub output_truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Continue {
    pub ok: bool,
    pub operation: Option<GitOperationKind>,
    pub completed: bool,
    pub conflicts: Vec<GitConflictEntry>,
    pub output: String,
    pub output_truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GeneratedCommit {
    pub message: String,
    pub prompt: String,
    pub model_ref: ModelRef,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GeneratedPr {
    pub title: String,
    pub body: String,
    pub prompt: String,
    pub model_ref: ModelRef,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AiSession {
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub prompt: String,
    pub model_ref: ModelRef,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CiFailures {
    pub available: bool,
    pub error: Option<String>,
    pub runs: Vec<GitCiRun>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CiLog {
    pub ok: bool,
    pub output: String,
    pub output_truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CiFixTask {
    pub session_id: SessionId,
    pub run_id: OrchRunId,
    pub task_id: OrchTaskId,
    pub dispatch_id: OrchDispatchId,
}
