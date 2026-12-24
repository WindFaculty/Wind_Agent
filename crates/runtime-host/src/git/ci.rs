//! GitHub Actions CI failures via `gh` and CI-fix orchestration tasks
//! (TASK-ORCH-019).
#![allow(clippy::result_large_err)]

use std::path::Path;

use windagent_protocol::v3::{GitCiFailuresResult, GitCiLogResult, GitCiRun};

use super::exec;
use super::{GitError, value_string};

/// CI run ids are decimal digits (prevents flag injection into `gh`).
#[must_use]
pub fn valid_ci_run_id(run_id: &str) -> bool {
    !run_id.is_empty() && run_id.len() <= 32 && run_id.chars().all(|ch| ch.is_ascii_digit())
}

pub(crate) fn require_run_id(run_id: &str) -> Result<(), GitError> {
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
