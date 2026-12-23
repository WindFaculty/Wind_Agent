//! Git operations run by the host, CI helpers and the worktree registry.

use windagent_api_macros::dto;

use crate::value::{
    BlobId, ChangeId, CiRunId, ModelRef, OrchestrationRunId, RunId, SafeU64, SessionId, TaskId,
    TurnId, Watermark, WorkerId, WorktreeId, WorkspaceId,
};

crate::methods! {
    group B;
    /// Reads the Git state of the workspace: branch, staged and unstaged files, conflicts and any paused operation.
    query "git.status" GitStatus(GitStatusParams) -> GitStatusResult, v3 ["git/status"];
    /// Commits the staged files with the given message and returns the hooks' output.
    command "git.commit.create" GitCommitCreate(GitCommitCreateParams) -> GitCommitResult, v3 ["git/commit"];
    /// Pushes the current branch; `force_with_lease` needs `confirm` set by the user.
    command "git.push" GitPush(GitPushParams) -> GitPushResult, v3 ["git/push"];
    /// Continues a paused merge, rebase, cherry-pick, revert or am.
    command "git.continue" GitContinue(GitContinueParams) -> GitContinueResult, v3 ["git/continue"];
    /// Drafts a commit message from the staged changes with a model; nothing is committed.
    command "git.commit.draft" GitCommitDraft(GitCommitDraftParams) -> GitCommitDraftResult, v3 ["git/generate_commit"];
    /// Drafts a pull request title and body from the branch changes with a model.
    command "git.pr.draft" GitPrDraft(GitPrDraftParams) -> GitPrDraftResult, v3 ["git/generate_pr"];
    /// Opens a session that fixes the last failed commit; the session carries the hook output.
    command "git.fix.commit" GitFixCommit(GitFixParams) -> GitAiSessionResult, v3 ["git/fix_commit_failure"];
    /// Opens a session that resolves the conflicts of a paused merge or rebase.
    command "git.fix.conflict" GitFixConflict(GitFixParams) -> GitAiSessionResult, v3 ["git/resolve_conflicts"];
    /// Lists recent GitHub Actions runs of the current branch that failed.
    query "git.ci.list" GitCiList(GitCiListParams) -> GitCiListResult, v3 ["git/ci_failures"];
    /// Reads the failed-step log of one CI run.
    query "git.ci.log" GitCiLog(GitCiLogParams) -> GitCiLogResult, v3 ["git/ci_log"];
    /// Starts an orchestration worker that fixes a failed CI run.
    command "git.ci.fix" GitCiFix(GitCiFixParams) -> GitCiFixResult, v3 ["git/ci_fix_task"];
    /// Lists the registered worktrees with age, size, Git state and who uses them.
    query "worktree.list" WorktreeList(WorktreeListParams) -> WorktreeListResult, v3 ["worktree/list"];
    /// Applies cleanup rules and lists which worktrees may be deleted; nothing is deleted.
    query "worktree.cleanup.preview" WorktreeCleanupPreview(WorktreeCleanupPreviewParams) -> WorktreeCleanupPreviewResult, v3 ["worktree/cleanup_preview"];
    /// Deletes the given worktrees after checking again that each one is safe to delete.
    command "worktree.cleanup.apply" WorktreeCleanupApply(WorktreeCleanupApplyParams) -> WorktreeCleanupApplyResult, v3 ["worktree/cleanup_apply"];
}

#[dto]
pub struct GitStatusParams {
    pub workspace_id: WorkspaceId,
}

#[dto]
pub enum GitFileStatus {
    Modified,
    Added,
    Deleted,
    Renamed,
    Copied,
    Unmerged,
    /// File type changed, such as a symlink becoming a file.
    TypeChanged,
}

#[dto]
pub struct GitFileEntry {
    pub path: String,
    pub status: GitFileStatus,
    /// Previous path of a renamed or copied file.
    pub old_path: Option<String>,
}

#[dto]
pub enum GitConflictKind {
    BothModified,
    BothAdded,
    DeletedByUs,
    DeletedByThem,
    AddedByUs,
    AddedByThem,
    BothDeleted,
    Other,
}

#[dto]
pub struct GitConflictEntry {
    pub path: String,
    pub kind: GitConflictKind,
}

#[dto]
pub enum GitOperationKind {
    Merge,
    Rebase,
    CherryPick,
    Revert,
    Am,
}

#[dto]
pub struct GitCommitFailure {
    /// Message of the commit that failed.
    pub message: String,
    pub staged_files: u32,
    pub created_ms: SafeU64,
}

#[dto]
pub struct GitStatusResult {
    pub workspace_id: WorkspaceId,
    /// `false` when the workspace folder is not a Git repository.
    pub is_repo: bool,
    /// Top folder of the repository.
    pub root: String,
    pub branch: Option<String>,
    /// `true` when HEAD is not on a branch.
    pub detached: bool,
    pub head_sha: Option<String>,
    /// Upstream branch, such as `origin/main`.
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub staged: Vec<GitFileEntry>,
    pub unstaged: Vec<GitFileEntry>,
    /// Paths of untracked files.
    pub untracked: Vec<String>,
    pub conflicts: Vec<GitConflictEntry>,
    /// Paused operation, such as a merge stopped at conflicts.
    pub operation: Option<GitOperationKind>,
    /// Last failed commit kept for `git.fix.commit`.
    pub commit_failure: Option<GitCommitFailure>,
    /// Position in topic `workspace:<id>`.
    pub watermark: Watermark,
}

#[dto]
pub struct GitCommitCreateParams {
    pub workspace_id: WorkspaceId,
    pub message: String,
}

#[dto]
pub struct GitCommitResult {
    pub ok: bool,
    /// New commit; omitted when the commit failed.
    pub commit_sha: Option<String>,
    /// Git and hook output.
    pub output: BlobId,
    /// `true` when the host cut the output at its capture limit.
    pub output_truncated: bool,
    /// `true` when hooks rejected the commit.
    pub hook_failed: bool,
    /// Files staged when the commit ran.
    pub staged_files: Vec<GitFileEntry>,
    /// `true` when the failure was kept for `git.fix.commit`.
    pub failure_saved: bool,
}

#[dto]
pub enum GitPushMode {
    Normal,
    ForceWithLease,
}

#[dto]
pub struct GitPushParams {
    pub workspace_id: WorkspaceId,
    /// Push mode; normal when omitted.
    pub mode: Option<GitPushMode>,
    /// Must be `true` for `force_with_lease`: the user agreed to rewrite remote history.
    pub confirm: Option<bool>,
}

#[dto]
pub struct GitPushResult {
    pub ok: bool,
    /// `true` when the remote refused the push, such as a non-fast-forward branch.
    pub rejected: bool,
    pub mode: GitPushMode,
    pub output: BlobId,
    pub output_truncated: bool,
}

#[dto]
pub struct GitContinueParams {
    pub workspace_id: WorkspaceId,
}

#[dto]
pub struct GitContinueResult {
    pub ok: bool,
    /// Operation still paused after this step; omitted when none.
    pub operation: Option<GitOperationKind>,
    /// `true` when no operation is paused any more.
    pub completed: bool,
    pub conflicts: Vec<GitConflictEntry>,
    pub output: BlobId,
    pub output_truncated: bool,
}

#[dto]
pub struct GitCommitDraftParams {
    pub workspace_id: WorkspaceId,
    /// Extra instructions for the draft.
    pub template: Option<String>,
    /// Model for the draft; the Git AI model from settings when omitted.
    pub model_ref: Option<ModelRef>,
}

#[dto]
pub struct GitCommitDraftResult {
    pub message: String,
    /// Prompt sent to the model.
    pub prompt: String,
    pub model_ref: ModelRef,
    /// Things the model was not shown, in Vietnamese.
    pub warnings: Vec<String>,
}

#[dto]
pub struct GitPrDraftParams {
    pub workspace_id: WorkspaceId,
    /// Branch the pull request merges into.
    pub base: String,
    pub current_title: Option<String>,
    pub current_body: Option<String>,
    /// Extra instructions for the draft.
    pub template: Option<String>,
    /// Model for the draft; the Git AI model from settings when omitted.
    pub model_ref: Option<ModelRef>,
}

#[dto]
pub struct GitPrDraftResult {
    pub title: String,
    pub body: String,
    pub prompt: String,
    pub model_ref: ModelRef,
    pub warnings: Vec<String>,
}

#[dto]
pub struct GitFixParams {
    pub workspace_id: WorkspaceId,
    /// Model for the session; the Git AI model from settings when omitted.
    pub model_ref: Option<ModelRef>,
}

#[dto]
pub struct GitAiSessionResult {
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub prompt: String,
    pub model_ref: ModelRef,
    pub warnings: Vec<String>,
}

#[dto]
pub struct GitCiListParams {
    pub workspace_id: WorkspaceId,
    /// How many recent runs to fetch; 10 when omitted.
    pub limit: Option<u32>,
}

#[dto]
pub enum GitCiStatus {
    Queued,
    InProgress,
    Completed,
    Other,
}

#[dto]
pub enum GitCiConclusion {
    Success,
    Failure,
    Cancelled,
    Skipped,
    TimedOut,
    ActionRequired,
    Neutral,
    Stale,
    Other,
}

#[dto]
pub struct GitCiRun {
    pub run_id: CiRunId,
    pub workflow_name: Option<String>,
    pub display_title: Option<String>,
    pub head_branch: Option<String>,
    pub status: Option<GitCiStatus>,
    pub conclusion: Option<GitCiConclusion>,
    pub url: Option<String>,
    /// Epoch milliseconds when the run was created.
    pub created_ms: Option<SafeU64>,
}

#[dto]
pub struct GitCiListResult {
    /// `false` when `gh` is missing or not signed in; `items` is empty then.
    pub available: bool,
    /// Why the list could not be fetched, in Vietnamese.
    pub error: Option<String>,
    pub items: Vec<GitCiRun>,
}

#[dto]
pub struct GitCiLogParams {
    pub workspace_id: WorkspaceId,
    pub run_id: CiRunId,
}

#[dto]
pub struct GitCiLogResult {
    pub ok: bool,
    /// Log of the failed steps.
    pub output: BlobId,
    pub output_truncated: bool,
}

#[dto]
pub struct GitCiFixParams {
    pub workspace_id: WorkspaceId,
    pub run_id: CiRunId,
    pub model_ref: Option<ModelRef>,
    /// Task title; a Vietnamese default when omitted.
    pub title: Option<String>,
}

#[dto]
pub struct GitCiFixResult {
    pub session_id: SessionId,
    /// Orchestration run that tracks the fix; read it with `orchestration.run.get`.
    pub run_id: OrchestrationRunId,
    pub task_id: TaskId,
    /// Worker that carries out the fix.
    pub worker_id: WorkerId,
}

#[dto]
pub enum WorktreeState {
    Creating,
    Ready,
    Merging,
    Discarded,
    Leftover,
}

#[dto]
pub struct WorktreeGitState {
    pub head_sha: String,
    /// Current branch; omitted when HEAD is detached.
    pub branch: Option<String>,
    pub dirty: bool,
    pub changed_files: u32,
    pub untracked_files: u32,
    /// Commits reachable from the worktree HEAD but not from the main checkout.
    pub unmerged_commits: u32,
    pub unmerged_subjects: Vec<String>,
}

#[dto]
pub struct WorktreeEntry {
    pub worktree_id: WorktreeId,
    pub path: String,
    pub state: WorktreeState,
    pub workspace_id: Option<WorkspaceId>,
    /// Background run that owns the worktree.
    pub run_id: Option<RunId>,
    /// Latest orchestration run whose worker used this worktree.
    pub orchestration_run_id: Option<OrchestrationRunId>,
    /// Orchestration task the worker was doing.
    pub task_id: Option<TaskId>,
    /// Orchestration worker that used this worktree.
    pub worker_id: Option<WorkerId>,
    /// Change set made in the worktree.
    pub change_id: Option<ChangeId>,
    pub created_ms: SafeU64,
    pub finished_ms: Option<SafeU64>,
    pub age_ms: SafeU64,
    pub exists: bool,
    pub size_bytes: SafeU64,
    /// `true` when the size walk hit its entry or time cap.
    pub size_partial: bool,
    /// `true` when a top-level `target/` folder was left out of the size.
    pub target_skipped: bool,
    /// A background run or orchestration worker still uses the worktree.
    pub in_use: bool,
    pub git: Option<WorktreeGitState>,
}

#[dto]
pub struct WorktreeListParams {
    pub workspace_id: Option<WorkspaceId>,
}

#[dto]
pub struct WorktreeListResult {
    pub items: Vec<WorktreeEntry>,
    /// Epoch milliseconds when the list was read.
    pub generated_ms: SafeU64,
}

#[dto]
pub struct WorktreeCleanupPreviewParams {
    /// Only worktrees older than this many days; 0 or omitted means no age limit.
    pub older_than_days: Option<u32>,
    /// Registry states to consider; `leftover` and `discarded` when omitted.
    pub states: Option<Vec<WorktreeState>>,
    pub workspace_id: Option<WorkspaceId>,
    /// Also treat dirty worktrees as eligible; omitted keeps them.
    pub include_dirty: Option<bool>,
}

#[dto]
pub struct WorktreeCleanupRules {
    pub older_than_days: u32,
    pub states: Vec<WorktreeState>,
    pub workspace_id: Option<WorkspaceId>,
    pub include_dirty: bool,
}

#[dto]
pub enum WorktreeKeepReason {
    /// A background run or orchestration worker still uses the worktree.
    InUse,
    /// The registry state is still active.
    ActiveState,
    /// The worktree has commits not merged into the main checkout.
    UnmergedCommits,
    /// The worktree has uncommitted changes.
    Dirty,
    /// The Git state could not be read.
    GitUnknown,
}

#[dto]
pub struct WorktreeCleanupEntry {
    pub worktree_id: WorktreeId,
    pub path: String,
    pub state: WorktreeState,
    pub age_ms: SafeU64,
    pub size_bytes: SafeU64,
    pub size_partial: bool,
    pub target_skipped: bool,
    pub exists: bool,
    pub in_use: bool,
    pub workspace_id: Option<WorkspaceId>,
    pub run_id: Option<RunId>,
    pub orchestration_run_id: Option<OrchestrationRunId>,
    pub task_id: Option<TaskId>,
    pub worker_id: Option<WorkerId>,
    pub git: Option<WorktreeGitState>,
    /// `true` when the worktree may be deleted.
    pub eligible: bool,
    /// Why a rule-matched worktree is kept.
    pub keep_reason: Option<WorktreeKeepReason>,
}

#[dto]
pub struct WorktreeCleanupPreviewResult {
    pub generated_ms: SafeU64,
    pub rules: WorktreeCleanupRules,
    pub items: Vec<WorktreeCleanupEntry>,
    /// Ids of the entries that may be deleted.
    pub eligible_ids: Vec<WorktreeId>,
    pub total_eligible_bytes: SafeU64,
}

#[dto]
pub struct WorktreeCleanupApplyParams {
    pub worktree_ids: Vec<WorktreeId>,
}

#[dto]
pub struct WorktreeKept {
    pub worktree_id: WorktreeId,
    pub reason: WorktreeKeepReason,
    /// Extra facts, in Vietnamese, such as the number of unmerged commits.
    pub detail: Option<String>,
    pub branch: Option<String>,
    pub head_sha: Option<String>,
    pub unmerged_commits: Option<u32>,
    pub unmerged_subjects: Vec<String>,
}

#[dto]
pub struct WorktreeFailed {
    pub worktree_id: WorktreeId,
    /// Why the deletion failed, in Vietnamese.
    pub error: String,
}

#[dto]
pub struct WorktreeCleanupApplyResult {
    pub deleted: Vec<WorktreeId>,
    pub kept: Vec<WorktreeKept>,
    pub failed: Vec<WorktreeFailed>,
}
