//! Host-assisted Git operations (TASK-ORCH-019, PH19).
//!
//! All methods live under the `workspace` capability and address a repository
//! through an open `workspace_id`. Host mutations serialize per repository
//! root; commit runs hooks normally and returns their complete output so the
//! UI can offer "Fix with AI". Push is normal by default; the separate
//! force-with-lease mode requires `confirm: true` and never emits plain
//! `--force`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::v3::common::*;
use crate::v3::orch::{OrchDispatchId, OrchRunId, OrchTaskId};

pub const GIT_STATUS: &str = "git/status";
pub const GIT_COMMIT: &str = "git/commit";
pub const GIT_PUSH: &str = "git/push";
pub const GIT_CONTINUE: &str = "git/continue";
pub const GIT_GENERATE_COMMIT: &str = "git/generate_commit";
pub const GIT_GENERATE_PR: &str = "git/generate_pr";
pub const GIT_FIX_COMMIT_FAILURE: &str = "git/fix_commit_failure";
pub const GIT_RESOLVE_CONFLICTS: &str = "git/resolve_conflicts";
pub const GIT_CI_FAILURES: &str = "git/ci_failures";
pub const GIT_CI_LOG: &str = "git/ci_log";
pub const GIT_CI_FIX_TASK: &str = "git/ci_fix_task";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GitOperationKind {
    Merge,
    Rebase,
    CherryPick,
    Revert,
    Am,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GitPushMode {
    #[default]
    Normal,
    ForceWithLease,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitStatusParams {
    pub workspace_id: WorkspaceId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitFileEntry {
    pub path: String,
    /// Short status: `M`, `A`, `D`, `R`, `C`, `U`, `?` or `!`.
    pub status: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub orig_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitConflictEntry {
    pub path: String,
    pub kind: GitConflictKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitCommitFailureInfo {
    pub message: String,
    pub staged_files: SafeU64,
    pub created_ms: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitStatusResult {
    pub workspace_id: WorkspaceId,
    pub is_repo: bool,
    pub root: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub branch: Option<String>,
    pub detached: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub head_sha: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub upstream: Option<String>,
    pub ahead: SafeU64,
    pub behind: SafeU64,
    pub staged: Vec<GitFileEntry>,
    pub unstaged: Vec<GitFileEntry>,
    pub untracked: Vec<String>,
    pub conflicts: Vec<GitConflictEntry>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub operation: Option<GitOperationKind>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub commit_failure: Option<GitCommitFailureInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitCommitParams {
    pub workspace_id: WorkspaceId,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitCommitResult {
    pub ok: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub commit_sha: Option<String>,
    pub message: String,
    pub output: String,
    pub output_truncated: bool,
    pub hook_failed: bool,
    pub staged_files: Vec<GitFileEntry>,
    pub failure_saved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitPushParams {
    pub workspace_id: WorkspaceId,
    #[serde(default)]
    pub mode: GitPushMode,
    /// Required to be `true` when `mode` is `force_with_lease`.
    #[serde(default)]
    pub confirm: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitPushResult {
    pub ok: bool,
    pub rejected: bool,
    pub mode: GitPushMode,
    pub output: String,
    pub output_truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitContinueParams {
    pub workspace_id: WorkspaceId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitContinueResult {
    pub ok: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub operation: Option<GitOperationKind>,
    pub completed: bool,
    pub conflicts: Vec<GitConflictEntry>,
    pub output: String,
    pub output_truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitGenerateCommitParams {
    pub workspace_id: WorkspaceId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub template: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub model_ref: Option<ModelRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitGenerateCommitResult {
    pub message: String,
    pub prompt: String,
    pub model_ref: ModelRef,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitGeneratePrParams {
    pub workspace_id: WorkspaceId,
    pub base: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub current_title: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub current_body: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub template: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub model_ref: Option<ModelRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitGeneratePrResult {
    pub title: String,
    pub body: String,
    pub prompt: String,
    pub model_ref: ModelRef,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitFixCommitFailureParams {
    pub workspace_id: WorkspaceId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub model_ref: Option<ModelRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitResolveConflictsParams {
    pub workspace_id: WorkspaceId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub model_ref: Option<ModelRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitAiSessionResult {
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub prompt: String,
    pub model_ref: ModelRef,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitCiFailuresParams {
    pub workspace_id: WorkspaceId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub limit: Option<SafeU64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitCiRun {
    pub run_id: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub workflow_name: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub display_title: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub head_branch: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub status: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub conclusion: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub url: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitCiFailuresResult {
    pub available: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub error: Option<String>,
    pub runs: Vec<GitCiRun>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitCiLogParams {
    pub workspace_id: WorkspaceId,
    pub run_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitCiLogResult {
    pub ok: bool,
    pub output: String,
    pub output_truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitCiFixTaskParams {
    pub workspace_id: WorkspaceId,
    pub run_id: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub model_ref: Option<ModelRef>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitCiFixResult {
    pub session_id: SessionId,
    pub run_id: OrchRunId,
    pub task_id: OrchTaskId,
    pub dispatch_id: OrchDispatchId,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn git_push_params_default_to_normal_and_require_explicit_mode() {
        let params: GitPushParams =
            serde_json::from_value(json!({ "workspace_id": "ws_1" })).expect("defaults");
        assert_eq!(params.mode, GitPushMode::Normal);
        assert!(!params.confirm);

        let lease: GitPushParams = serde_json::from_value(json!({
            "workspace_id": "ws_1",
            "mode": "force_with_lease",
            "confirm": true
        }))
        .expect("lease");
        assert_eq!(lease.mode, GitPushMode::ForceWithLease);
        assert!(lease.confirm);

        assert!(
            serde_json::from_value::<GitPushParams>(json!({
                "workspace_id": "ws_1",
                "mode": "force"
            }))
            .is_err()
        );
        assert!(
            serde_json::from_value::<GitPushParams>(json!({
                "workspace_id": "ws_1",
                "extra": 1
            }))
            .is_err()
        );
    }

    #[test]
    fn git_status_result_round_trips_and_rejects_unknown_fields() {
        let status = GitStatusResult {
            workspace_id: WorkspaceId::from("ws_1"),
            is_repo: true,
            root: "D:/repo".to_string(),
            branch: Some("main".to_string()),
            detached: false,
            head_sha: Some("abc123".to_string()),
            upstream: Some("origin/main".to_string()),
            ahead: SafeU64::new(1),
            behind: SafeU64::new(0),
            staged: vec![GitFileEntry {
                path: "a.txt".to_string(),
                status: "M".to_string(),
                orig_path: None,
            }],
            unstaged: Vec::new(),
            untracked: vec!["b.txt".to_string()],
            conflicts: vec![GitConflictEntry {
                path: "c.txt".to_string(),
                kind: GitConflictKind::BothModified,
            }],
            operation: Some(GitOperationKind::Merge),
            commit_failure: Some(GitCommitFailureInfo {
                message: "msg".to_string(),
                staged_files: SafeU64::new(1),
                created_ms: SafeU64::new(5),
            }),
        };
        let value = serde_json::to_value(&status).expect("encode");
        let decoded: GitStatusResult = serde_json::from_value(value.clone()).expect("decode");
        assert_eq!(decoded, status);
        let mut extra = value;
        extra["unknown"] = json!(true);
        assert!(serde_json::from_value::<GitStatusResult>(extra).is_err());
    }

    #[test]
    fn git_action_params_round_trip() {
        let commit = GitCommitParams {
            workspace_id: WorkspaceId::from("ws_1"),
            message: "feat: x".to_string(),
        };
        let value = serde_json::to_value(&commit).expect("encode");
        assert_eq!(
            serde_json::from_value::<GitCommitParams>(value).expect("decode"),
            commit
        );
        let generate = GitGeneratePrParams {
            workspace_id: WorkspaceId::from("ws_1"),
            base: "main".to_string(),
            current_title: Some("t".to_string()),
            current_body: None,
            template: None,
            model_ref: Some(ModelRef {
                provider_id: ProviderId::from("p"),
                model_id: ModelId::from("m"),
            }),
        };
        let value = serde_json::to_value(&generate).expect("encode");
        assert_eq!(
            serde_json::from_value::<GitGeneratePrParams>(value).expect("decode"),
            generate
        );
    }
}
