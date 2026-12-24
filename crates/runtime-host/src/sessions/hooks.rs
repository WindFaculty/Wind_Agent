//! The hooks of the user at the points where the agent asks for them.

use std::path::PathBuf;
use std::sync::{Arc, Weak};

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use windagent_agent::session::Session;
use windagent_agent_api::hooks::{
    AfterToolEffect, AfterToolHookInput, BeforeToolDecision, BeforeToolHookInput,
    HookLifecycleOutcome, InterruptHookInput, SessionEndHookInput, SessionStartHookInput,
    StopHookInput, ToolHookRunner, UserPromptHookInput,
};
use windagent_extension::Extension;
use windagent_extension::hooks::{
    HookAnswer, HookCall, HookEvent, HookListener, HookRan, HookRunner,
};
use windagent_redaction::redact_secrets;
use windagent_types::{SafeU64, SessionId, TurnId, WorkspaceId};

/// Maximum bytes of `tool_response.text` forwarded on stdin for `PostToolUse`.
const POST_TOOL_RESPONSE_MAX_BYTES: usize = 32 * 1024;

/// Records in the session what its hooks did.
struct SessionListener(Weak<Session>);

impl HookListener for SessionListener {
    fn hook_ran(&self, ran: HookRan) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let Some(session) = self.0.upgrade() else {
                return;
            };
            let _ = session
                .emit_hook_ran(
                    ran.event.as_str().to_string(),
                    ran.hook_id,
                    ran.tool,
                    ran.outcome,
                    ran.exit_code.map(SafeU64::saturating),
                    SafeU64::saturating(ran.duration_ms),
                    ran.summary,
                    ran.turn_id.as_ref(),
                )
                .await;
        })
    }
}

/// The hooks of one session. The session owns this, so the way back is weak.
pub(crate) struct SessionHookRunner {
    runner: HookRunner,
    session: Weak<Session>,
    cwd: String,
}

impl SessionHookRunner {
    pub(crate) fn new(
        extension: Arc<Extension>,
        workspace_id: WorkspaceId,
        workspace_root: PathBuf,
        session: &Arc<Session>,
    ) -> Self {
        let cwd = workspace_root.to_string_lossy().into_owned();
        let listener = Arc::new(SessionListener(Arc::downgrade(session)));
        Self {
            runner: HookRunner::new(extension, listener, workspace_id, workspace_root),
            session: Arc::downgrade(session),
            cwd,
        }
    }

    async fn run_event(
        &self,
        event: HookEvent,
        session_id: &SessionId,
        turn_id: Option<&TurnId>,
        tool: Option<&str>,
        payload: Value,
        cancel: &CancellationToken,
    ) -> HookAnswer {
        let call = HookCall {
            event,
            session_id,
            turn_id,
            tool,
            payload,
        };
        self.runner.run(call, cancel).await
    }
}

impl ToolHookRunner for SessionHookRunner {
    fn before_tool<'a>(
        &'a self,
        input: BeforeToolHookInput<'a>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, BeforeToolDecision> {
        Box::pin(async move {
            let payload = json!({
                "session_id": input.session_id.as_str(),
                "turn_id": input.turn_id.as_str(),
                "cwd": self.cwd,
                "hook_event_name": HookEvent::PreToolUse.as_str(),
                "tool_name": input.tool_name,
                "tool_input": input.args,
                "tool_use_id": input.tool_call_id.as_str(),
            });
            let outcome = self
                .run_event(
                    HookEvent::PreToolUse,
                    input.session_id,
                    Some(input.turn_id),
                    Some(input.tool_name),
                    payload,
                    cancel,
                )
                .await;
            if let Some(ctx) = outcome.additional_context
                && let Some(session) = self.session.upgrade()
            {
                let _ = session.record_hook_context(input.turn_id, ctx).await;
            }
            if let Some(stop_reason) = outcome.stop_reason {
                if let Some(session) = self.session.upgrade() {
                    session.request_hook_stop(input.turn_id, stop_reason.clone());
                }
                let reason = outcome.blocked.unwrap_or(stop_reason);
                return BeforeToolDecision::Block { reason };
            }
            match outcome.blocked {
                Some(reason) => BeforeToolDecision::Block { reason },
                None => BeforeToolDecision::Continue,
            }
        })
    }

    fn after_tool<'a>(
        &'a self,
        input: AfterToolHookInput<'a>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, AfterToolEffect> {
        Box::pin(async move {
            let (redacted_text, _) = redact_secrets(&input.outcome.text);
            let truncated_text = if redacted_text.len() > POST_TOOL_RESPONSE_MAX_BYTES {
                let mut cut = POST_TOOL_RESPONSE_MAX_BYTES;
                while cut > 0 && !redacted_text.is_char_boundary(cut) {
                    cut -= 1;
                }
                &redacted_text[..cut]
            } else {
                &redacted_text
            };
            let payload = json!({
                "session_id": input.session_id.as_str(),
                "turn_id": input.turn_id.as_str(),
                "cwd": self.cwd,
                "hook_event_name": HookEvent::PostToolUse.as_str(),
                "tool_name": input.tool_name,
                "tool_input": input.args,
                "tool_use_id": input.tool_call_id.as_str(),
                "tool_response": {
                    "text": truncated_text,
                    "is_error": input.outcome.is_error,
                },
            });
            let outcome = self
                .run_event(
                    HookEvent::PostToolUse,
                    input.session_id,
                    Some(input.turn_id),
                    Some(input.tool_name),
                    payload,
                    cancel,
                )
                .await;
            if let Some(stop_reason) = outcome.stop_reason
                && let Some(session) = self.session.upgrade()
            {
                session.request_hook_stop(input.turn_id, stop_reason);
            }
            AfterToolEffect {
                additional_context: outcome.additional_context,
            }
        })
    }

    fn on_session_start<'a>(
        &'a self,
        input: SessionStartHookInput<'a>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookLifecycleOutcome> {
        Box::pin(async move {
            let payload = json!({
                "session_id": input.session_id.as_str(),
                "turn_id": input.turn_id.as_str(),
                "cwd": self.cwd,
                "hook_event_name": HookEvent::SessionStart.as_str(),
            });
            let outcome = self
                .run_event(
                    HookEvent::SessionStart,
                    input.session_id,
                    Some(input.turn_id),
                    None,
                    payload,
                    cancel,
                )
                .await;
            HookLifecycleOutcome {
                blocked: None, // SessionStart does not block the started turn (DES-G5-109).
                additional_context: outcome.additional_context,
                stop_reason: None,
            }
        })
    }

    fn on_user_prompt_submit<'a>(
        &'a self,
        input: UserPromptHookInput<'a>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookLifecycleOutcome> {
        Box::pin(async move {
            let payload = json!({
                "session_id": input.session_id.as_str(),
                "turn_id": input.turn_id.as_str(),
                "cwd": self.cwd,
                "hook_event_name": HookEvent::UserPromptSubmit.as_str(),
                "prompt": input.prompt,
            });
            let outcome = self
                .run_event(
                    HookEvent::UserPromptSubmit,
                    input.session_id,
                    Some(input.turn_id),
                    None,
                    payload,
                    cancel,
                )
                .await;
            HookLifecycleOutcome {
                blocked: outcome.blocked,
                additional_context: outcome.additional_context,
                stop_reason: outcome.stop_reason,
            }
        })
    }

    fn on_stop<'a>(
        &'a self,
        input: StopHookInput<'a>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookLifecycleOutcome> {
        Box::pin(async move {
            let payload = json!({
                "session_id": input.session_id.as_str(),
                "turn_id": input.turn_id.as_str(),
                "cwd": self.cwd,
                "hook_event_name": HookEvent::Stop.as_str(),
                "turn_state": input.turn_state,
                "stop_reason": input.stop_reason,
            });
            let _ = self
                .run_event(
                    HookEvent::Stop,
                    input.session_id,
                    Some(input.turn_id),
                    None,
                    payload,
                    cancel,
                )
                .await;
            HookLifecycleOutcome::default()
        })
    }

    fn on_interrupt<'a>(
        &'a self,
        input: InterruptHookInput<'a>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookLifecycleOutcome> {
        Box::pin(async move {
            let payload = json!({
                "session_id": input.session_id.as_str(),
                "turn_id": input.turn_id.as_str(),
                "cwd": self.cwd,
                "hook_event_name": HookEvent::Interrupt.as_str(),
            });
            let _ = self
                .run_event(
                    HookEvent::Interrupt,
                    input.session_id,
                    Some(input.turn_id),
                    None,
                    payload,
                    cancel,
                )
                .await;
            HookLifecycleOutcome::default()
        })
    }

    fn on_session_end<'a>(
        &'a self,
        input: SessionEndHookInput<'a>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookLifecycleOutcome> {
        Box::pin(async move {
            let payload = json!({
                "session_id": input.session_id.as_str(),
                "cwd": self.cwd,
                "hook_event_name": HookEvent::SessionEnd.as_str(),
            });
            let _ = self
                .run_event(
                    HookEvent::SessionEnd,
                    input.session_id,
                    None,
                    None,
                    payload,
                    cancel,
                )
                .await;
            HookLifecycleOutcome::default()
        })
    }
}
