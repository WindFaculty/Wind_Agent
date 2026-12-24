//! How the host runs the setup and archive scripts of worktrees.

use std::path::Path;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use windagent_exec::SandboxSpec;
use windagent_exec::{RunSpec, RunStatus, Shell, run_command};
use windagent_policy::{CanonicalPath, CommandContext};
use windagent_policy_api::SandboxMode;
use windagent_scm::worktree::{ScriptOutcome, SetupState, WorktreeHost};

use crate::base::Base;

/// Thời hạn mặc định cho script setup/archive (PH16).
const DEFAULT_SCRIPT_TIMEOUT: Duration = Duration::from_secs(600);
const LOG_TAIL_CHARS: usize = 4000;

impl WorktreeHost for Base {
    fn run_script<'a>(
        &'a self,
        worktree_root: &'a Path,
        script: &'a str,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, ScriptOutcome> {
        Box::pin(run_script(self, worktree_root, script, cancel))
    }

    fn log(&self, event: &str, data: Value) {
        self.log.log(event, data);
    }
}

/// Chọn backend sandbox giống host cho lệnh nền/eval (`eval_sandbox_mode`):
/// cấu hình `settings.sandbox` (mặc định restricted), hạ xuống `job_only` khi
/// lệnh được phân loại cài đặt/tải hoặc git remote, trừ khi quyền ghi
/// workspace đã bị thu hồi.
fn script_sandbox_mode(state: &Base, worktree_root: &Path, script: &str) -> SandboxMode {
    let settings = state.settings_snapshot();
    let configured = settings
        .sandbox
        .as_ref()
        .map(|sandbox| sandbox.mode)
        .unwrap_or(SandboxMode::Restricted);
    if configured == SandboxMode::Restricted
        && windagent_platform::sandbox::is_workspace_write_revoked(
            state.profile_root.root(),
            worktree_root,
        )
        .unwrap_or(true)
    {
        return SandboxMode::Restricted;
    }
    let root = worktree_root.to_string_lossy();
    let workspace_root = CanonicalPath::new(&root);
    let secret_dirs: Vec<CanonicalPath> = windagent_workspace::SECRET_DIRS
        .iter()
        .map(|name| CanonicalPath::new(&worktree_root.join(name).to_string_lossy()))
        .collect();
    let context = CommandContext {
        workspace_root: &workspace_root,
        secret_dirs: &secret_dirs,
    };
    let classification = windagent_policy::classify(script, Shell::Pwsh, &context);
    match windagent_policy::sandbox_backend(configured, &classification, false) {
        windagent_policy::SandboxBackend::Restricted => SandboxMode::Restricted,
        windagent_policy::SandboxBackend::JobOnly => SandboxMode::JobOnly,
    }
}

fn tail_excerpt(text: &str) -> String {
    let trimmed = text.trim();
    let count = trimmed.chars().count();
    if count <= LOG_TAIL_CHARS {
        return trimmed.to_string();
    }
    let skip = count - LOG_TAIL_CHARS;
    trimmed.chars().skip(skip).collect()
}

/// Chạy một script worktree qua `windagent_exec::run_command` (Job Object,
/// môi trường đã lọc, sandbox restricted/job_only như lệnh host) trong
/// `worktree_root`, thời hạn [`DEFAULT_SCRIPT_TIMEOUT`].
async fn run_script(
    state: &Base,
    worktree_root: &Path,
    script: &str,
    cancel: CancellationToken,
) -> ScriptOutcome {
    let mode = script_sandbox_mode(state, worktree_root, script);
    let mut spec = RunSpec::new(script.to_string(), Shell::Pwsh, worktree_root.to_path_buf());
    spec.timeout = DEFAULT_SCRIPT_TIMEOUT;
    spec.sandbox = Some(SandboxSpec {
        profile_root: state.profile_root.root().to_path_buf(),
        workspace_root: worktree_root.to_path_buf(),
        mode,
        network: false,
        fail_restricted_for_test: false,
    });
    let result = run_command(spec, None, cancel, |_| {}).await;
    match result {
        Ok(result) => {
            let duration_ms = u64::try_from(result.duration.as_millis()).unwrap_or(u64::MAX);
            let (state, status) = match result.status {
                RunStatus::Exited { code: 0 } => (SetupState::Succeeded, "exited"),
                RunStatus::Exited { .. } => (SetupState::Failed, "exited"),
                RunStatus::TimedOut => (SetupState::Failed, "timed_out"),
                RunStatus::Cancelled => (SetupState::Failed, "cancelled"),
            };
            let raw_tail = if result.tail.trim().is_empty() {
                result.head.as_str()
            } else {
                result.tail.as_str()
            };
            ScriptOutcome {
                state,
                exit_code: result.exit_code,
                status,
                log_tail: tail_excerpt(raw_tail),
                duration_ms,
            }
        }
        Err(error) => ScriptOutcome {
            state: SetupState::Failed,
            exit_code: None,
            status: "spawn_failed",
            log_tail: tail_excerpt(&error.to_string()),
            duration_ms: 0,
        },
    }
}
