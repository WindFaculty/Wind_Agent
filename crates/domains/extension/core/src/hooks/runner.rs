//! Runs the hooks of an event for one session.

use std::path::PathBuf;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use windagent_extension_api::{HookOutcome, HookSource};
use windagent_platform::supervisor::{ManagedEnv, ShortLivedSpec};
use windagent_types::{SessionId, TurnId, WorkspaceId};

use super::answer::{Finished, HookAnswer};
use super::command::prepare_windows_hook_command;
use super::hook::{HookEvent, NormalizedHook};
use super::load::load_merged_hooks;
use super::scripts::{analyze_command_scripts, compute_approval_hash, lock_and_rehash_scripts};
use super::view::is_hook_disabled;
use crate::{Extension, ExtensionAudit};

/// One event of a session that hooks may answer to.
pub struct HookCall<'a> {
    pub event: HookEvent,
    pub session_id: &'a SessionId,
    pub turn_id: Option<&'a TurnId>,
    pub tool: Option<&'a str>,
    /// What the hook reads on stdin.
    pub payload: Value,
}

/// A hook that ran, or was passed over because nobody approved it.
#[derive(Debug, Clone)]
pub struct HookRan {
    pub event: HookEvent,
    pub hook_id: String,
    pub tool: Option<String>,
    pub outcome: HookOutcome,
    pub exit_code: Option<u64>,
    pub duration_ms: u64,
    pub summary: Option<String>,
    pub turn_id: Option<TurnId>,
}

/// The session the hooks run for.
pub trait HookListener: Send + Sync {
    fn hook_ran(&self, ran: HookRan) -> BoxFuture<'_, ()>;
}

/// The hooks of one session.
pub struct HookRunner {
    extension: Arc<Extension>,
    listener: Arc<dyn HookListener>,
    workspace_id: WorkspaceId,
    workspace_root: PathBuf,
}

impl HookRunner {
    #[must_use]
    pub fn new(
        extension: Arc<Extension>,
        listener: Arc<dyn HookListener>,
        workspace_id: WorkspaceId,
        workspace_root: PathBuf,
    ) -> Self {
        Self {
            extension,
            listener,
            workspace_id,
            workspace_root,
        }
    }

    /// Runs every hook that listens to the event, in order, until one ends it.
    pub async fn run(&self, call: HookCall<'_>, cancel: &CancellationToken) -> HookAnswer {
        let settings = self.extension.host.hooks_settings();
        let loaded = load_merged_hooks(settings.as_ref(), Some(&self.workspace_root));
        let stdin = serde_json::to_vec(&call.payload).unwrap_or_else(|_| b"{}".to_vec());
        let mut answer = HookAnswer::default();

        for hook in loaded.hooks {
            if hook.event != call.event || !matches!(hook.matches_tool(call.tool), Ok(true)) {
                continue;
            }
            let hook_id = hook.hook_id();
            let workspace = Some(&self.workspace_id);
            if is_hook_disabled(settings.as_ref(), hook.source, workspace, &hook_id) {
                continue;
            }
            let Some(scripts) = self.approved_scripts(&hook, &hook_id) else {
                let skipped = Finished {
                    outcome: HookOutcome::SkippedUnapproved,
                    exit_code: None,
                    duration_ms: 0,
                    summary: Some(
                        "Hook workspace chưa được duyệt hoặc nội dung đã thay đổi.".to_string(),
                    ),
                    last: false,
                };
                self.report(&call, &hook, hook_id, skipped).await;
                continue;
            };

            let timeout = call.event.timeout(hook.timeout_secs);
            let (program, args, raw_args) =
                prepare_windows_hook_command(hook.effective_command(), &self.workspace_root);
            let run_id = format!("{}-{}", call.event.as_str(), uuid::Uuid::new_v4());
            let mut spec =
                ShortLivedSpec::hook(call.session_id.as_str(), run_id, program, args, timeout)
                    .with_cwd(self.workspace_root.clone())
                    .with_env(ManagedEnv::new())
                    .with_stdin(stdin.clone())
                    .with_cancel(cancel.child_token());
            if let Some(raw) = raw_args {
                spec = spec.with_raw_args(raw);
            }
            let run = self.extension.supervisor.run_short_lived(spec).await;
            // The supervisor does not say when the child has started, so the
            // files stay locked for the whole run.
            drop(scripts);

            let finished = answer.take(call.event, &hook, run, timeout.as_secs());
            let last = finished.last;
            self.report(&call, &hook, hook_id, finished).await;
            if last {
                break;
            }
        }
        answer
    }

    /// The scripts of a hook that may run, locked against changes; `None` when
    /// a workspace hook is not approved as it is now. The content is hashed
    /// again from the locked files, so that it cannot change in between.
    fn approved_scripts(&self, hook: &NormalizedHook, hook_id: &str) -> Option<Vec<std::fs::File>> {
        if hook.source != HookSource::Workspace {
            return Some(Vec::new());
        }
        let analysis = analyze_command_scripts(hook.effective_command(), &self.workspace_root);
        let current = compute_approval_hash(hook_id, &analysis.scripts);
        let approved = self
            .extension
            .hook_approvals
            .get(&self.workspace_id, hook_id);
        if analysis.oversized || approved.as_deref() != Some(current.as_str()) {
            return None;
        }
        lock_and_rehash_scripts(&analysis.scripts, &self.workspace_root).ok()
    }

    async fn report(
        &self,
        call: &HookCall<'_>,
        hook: &NormalizedHook,
        hook_id: String,
        finished: Finished,
    ) {
        let audit = json!({
            "action": "run",
            "workspace_id": self.workspace_id.as_str(),
            "event": call.event.as_str(),
            "hook_id": hook_id,
            "source": match hook.source {
                HookSource::Workspace => "workspace",
                HookSource::Profile => "profile",
            },
            "tool": call.tool,
            "outcome": finished.outcome,
            "exit_code": finished.exit_code,
            "duration_ms": finished.duration_ms,
            "summary": finished.summary,
        });
        self.listener
            .hook_ran(HookRan {
                event: call.event,
                hook_id,
                tool: call.tool.map(str::to_string),
                outcome: finished.outcome,
                exit_code: finished.exit_code,
                duration_ms: finished.duration_ms,
                summary: finished.summary,
                turn_id: call.turn_id.cloned(),
            })
            .await;
        self.extension.host.audit(ExtensionAudit::Hook, audit);
    }
}
