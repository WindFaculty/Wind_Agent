//! GitHub Actions CI failures via `gh` and CI-fix orchestration tasks
//! (TASK-ORCH-019).
#![allow(clippy::result_large_err)]

use std::path::Path;
use std::sync::Arc;

use windagent_protocol::v3::{
    ErrorCode, GitCiFailuresResult, GitCiFixResult, GitCiFixTaskParams, GitCiLogResult, GitCiRun,
    OrchIsolation, OrchRun, SessionMode,
};

use super::ai::{git_guard_paths, resolve_git_ai_model};
use super::exec;
use super::prompt::build_ci_fix_task_spec;
use super::{GitError, current_branch, git_timeout_s, now_safe, value_string};
use crate::actors::{SessionActor, WorkspaceActor};
use crate::orchestration::commands::{self, WorkerSpec};
use crate::orchestration::events::flush_orch_updates;
use crate::orchestration::lifecycle::{self, NewOrchTask};
use crate::orchestration::store::new_orch_run_id;
use crate::orchestration::workers;
use crate::state::HostState;

/// CI run ids are decimal digits (prevents flag injection into `gh`).
#[must_use]
pub fn valid_ci_run_id(run_id: &str) -> bool {
    !run_id.is_empty() && run_id.len() <= 32 && run_id.chars().all(|ch| ch.is_ascii_digit())
}

fn require_run_id(run_id: &str) -> Result<(), GitError> {
    if valid_ci_run_id(run_id) {
        Ok(())
    } else {
        Err(GitError::invalid(
            "run_id chỉ được gồm chữ số (1..32 ký tự).",
        ))
    }
}

fn is_failed_conclusion(conclusion: Option<&str>) -> bool {
    conclusion.is_some_and(|value| {
        matches!(
            value.to_ascii_lowercase().as_str(),
            "failure" | "cancelled" | "timed_out" | "startup_failure"
        )
    })
}

/// Parses `gh run list --json ...` output into failed runs.
pub(crate) fn parse_ci_runs(raw: &str) -> Result<Vec<GitCiRun>, String> {
    let value: serde_json::Value = serde_json::from_str(raw.trim())
        .map_err(|error| format!("JSON của gh không hợp lệ: {error}"))?;
    let Some(items) = value.as_array() else {
        return Err("gh run list không trả về mảng JSON.".to_string());
    };
    let mut runs = Vec::new();
    for item in items {
        let conclusion = value_string(item, "conclusion");
        if !is_failed_conclusion(conclusion.as_deref()) {
            continue;
        }
        let Some(run_id) = value_string(item, "databaseId") else {
            continue;
        };
        runs.push(GitCiRun {
            run_id,
            workflow_name: value_string(item, "workflowName"),
            display_title: value_string(item, "displayTitle"),
            head_branch: value_string(item, "headBranch"),
            status: value_string(item, "status"),
            conclusion,
            url: value_string(item, "url"),
            created_at: value_string(item, "createdAt"),
        });
    }
    Ok(runs)
}

/// Lists failed runs of the current branch through `gh`.
pub(crate) async fn ci_failures(
    root: &Path,
    branch: Option<&str>,
    limit: u32,
    timeout_s: u64,
) -> GitCiFailuresResult {
    let limit_string = limit.clamp(1, 30).to_string();
    let mut args: Vec<String> = vec![
        "run".to_string(),
        "list".to_string(),
        "--limit".to_string(),
        limit_string,
        "--json".to_string(),
        "databaseId,workflowName,displayTitle,headBranch,status,conclusion,url,createdAt"
            .to_string(),
    ];
    if let Some(branch) = branch.filter(|branch| !branch.trim().is_empty()) {
        args.push("--branch".to_string());
        args.push(branch.to_string());
    }
    let args_ref: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = match exec::run_gh(root, &args_ref, timeout_s).await {
        Ok(output) => output,
        Err(error) => {
            return GitCiFailuresResult {
                available: false,
                error: Some(error),
                runs: Vec::new(),
            };
        }
    };
    if !output.ok {
        return GitCiFailuresResult {
            available: true,
            error: Some(output.output),
            runs: Vec::new(),
        };
    }
    match parse_ci_runs(&output.output) {
        Ok(runs) => GitCiFailuresResult {
            available: true,
            error: None,
            runs,
        },
        Err(error) => GitCiFailuresResult {
            available: true,
            error: Some(error),
            runs: Vec::new(),
        },
    }
}

/// Fetches `gh run view <run_id> --log-failed`.
pub(crate) async fn ci_log(
    root: &Path,
    run_id: &str,
    timeout_s: u64,
) -> Result<GitCiLogResult, GitError> {
    require_run_id(run_id)?;
    let output = exec::run_gh(root, &["run", "view", run_id, "--log-failed"], timeout_s)
        .await
        .map_err(|error| GitError::internal(format!("Không chạy được gh: {error}")))?;
    Ok(GitCiLogResult {
        ok: output.ok,
        output: output.output,
        output_truncated: output.truncated,
    })
}

/// Creates an orchestration Run + Task + Dispatch and launches an internal
/// worker in a worktree of the branch, with the failed CI log in its spec.
pub(crate) async fn create_ci_fix_task(
    state: &Arc<HostState>,
    workspace: &Arc<WorkspaceActor>,
    params: GitCiFixTaskParams,
) -> Result<GitCiFixResult, GitError> {
    let settings = state.settings_snapshot();
    if !settings.effective_orchestration_enabled() {
        return Err(GitError::new(
            ErrorCode::PolicyDenied,
            "orchestration đang tắt (orchestration.enabled=false)",
        ));
    }
    require_run_id(&params.run_id)?;
    let root = workspace.workspace.display_root().to_path_buf();
    let timeout_s = git_timeout_s(state);
    let log = ci_log(&root, &params.run_id, timeout_s).await?;
    if !log.ok {
        return Err(GitError::internal(format!(
            "gh run view {} --log-failed thất bại: {}",
            params.run_id, log.output
        )));
    }
    let model = resolve_git_ai_model(state, &settings, params.model_ref.as_ref()).await?;
    let branch = current_branch(&root, timeout_s)
        .await
        .unwrap_or_else(|| "HEAD".to_string());
    let title = params
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("Sửa CI run {}", params.run_id));
    let spec = build_ci_fix_task_spec(&params.run_id, &branch, &log.output);
    let coordinator = SessionActor::create(
        Arc::clone(state),
        Arc::clone(workspace),
        model.clone(),
        Some(format!("Sửa CI run {}", params.run_id)),
        Some(SessionMode::Normal),
    )
    .await
    .map_err(|code| GitError::new(code, "Không tạo được phiên coordinator cho task CI."))?;
    let guard_paths = git_guard_paths(&root, timeout_s).await;
    if let Ok(mut rules) = coordinator.session.rules() {
        rules.git_guard = windagent_policy::GitGuard::HookFix;
        rules.git_guard_paths = guard_paths;
        for prefix in ["git commit", "git push"] {
            if !rules
                .deny_command_prefixes
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(prefix))
            {
                rules.deny_command_prefixes.push(prefix.to_string());
            }
        }
        let _ = coordinator.session.set_rules(rules);
    }
    let session_id = coordinator.session.id().clone();
    state.register_session(Arc::clone(&coordinator));
    coordinator.index_now().await;

    let now = now_safe();
    let store = state.scheduler.store();
    let run = OrchRun {
        id: new_orch_run_id(),
        objective: format!("Sửa CI lỗi cho run {}", params.run_id),
        coordinator_session_id: session_id.clone(),
        created_ms: now,
        updated_ms: now,
    };
    store
        .insert_orch_run(&run)
        .map_err(|error| GitError::internal(error.to_string()))?;
    let tasks = lifecycle::create_orch_tasks(
        store,
        &run.id,
        &[NewOrchTask {
            key: "ci-fix".to_string(),
            title: title.clone(),
            spec,
            deps: Vec::new(),
            parent_key: None,
        }],
        now,
    )
    .map_err(|error| GitError::new(error.code().clone(), error.message))?;
    let task = tasks
        .into_iter()
        .next()
        .ok_or_else(|| GitError::internal("Không tạo được task CI."))?;
    let dispatch = commands::start_dispatch(
        store,
        &task.id,
        WorkerSpec {
            agent: "internal".to_string(),
            model_ref: Some(model),
            effort: None,
            isolation: OrchIsolation::Worktree,
            worktree_id: None,
        },
        1,
        None,
        now,
    )
    .map_err(|error| GitError::new(error.code().clone(), error.message))?;
    workers::launch(state, dispatch.id.clone(), None).await;
    flush_orch_updates(state).await;
    Ok(GitCiFixResult {
        session_id,
        run_id: run.id,
        task_id: task.id,
        dispatch_id: dispatch.id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_id_validation_rejects_flags_and_empty() {
        assert!(valid_ci_run_id("123456"));
        assert!(!valid_ci_run_id(""));
        assert!(!valid_ci_run_id("--help"));
        assert!(!valid_ci_run_id("12a"));
        assert!(!valid_ci_run_id(&"9".repeat(33)));
    }

    #[test]
    fn parse_ci_runs_filters_failed_conclusions_and_maps_fields() {
        let raw = r#"[
            {"databaseId": 111, "workflowName": "CI", "displayTitle": "Fix", "headBranch": "main", "status": "completed", "conclusion": "failure", "url": "https://example/111", "createdAt": "2026-01-01T00:00:00Z"},
            {"databaseId": "222", "workflowName": "CI", "conclusion": "success"},
            {"databaseId": 333, "workflowName": "Lint", "conclusion": "timed_out"}
        ]"#;
        let runs = parse_ci_runs(raw).unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].run_id, "111");
        assert_eq!(runs[0].workflow_name.as_deref(), Some("CI"));
        assert_eq!(runs[0].conclusion.as_deref(), Some("failure"));
        assert_eq!(runs[1].run_id, "333");
    }
}
