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
pub use windagent_scm_api::{
    GitAiSessionResult, GitCiFailuresResult, GitCiFixResult, GitCiFixTaskParams, GitCiLogResult,
    GitCiRun, GitCommitFailureInfo, GitCommitResult, GitConflictEntry, GitConflictKind,
    GitContinueResult, GitFileEntry, GitGenerateCommitParams, GitGenerateCommitResult,
    GitGeneratePrParams, GitGeneratePrResult, GitOperationKind, GitPushMode, GitPushResult,
    GitStatusResult,
};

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitStatusParams {
    pub workspace_id: WorkspaceId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GitCommitParams {
    pub workspace_id: WorkspaceId,
    pub message: String,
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
pub struct GitContinueParams {
    pub workspace_id: WorkspaceId,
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
pub struct GitCiLogParams {
    pub workspace_id: WorkspaceId,
    pub run_id: String,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::v3::*;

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
