//! Tool hook integration points in `execute_one` (TASK-G5-004 / DES-G5-110).
//!
//! F3 owns the before-tool and after-tool call sites placed after the mode gate
//! in `crates/agent/src/loop_.rs`. By default sessions use [`NoopToolHookRunner`];
//! F6 implements [`ToolHookRunner`] and installs it via
//! [`windagent_agent::session::Session::set_tool_hook_runner`].

use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use windagent_session_api::{ToolKind, TurnState};
use windagent_types::{SessionId, ToolCallId, TurnId};

use crate::tool::ToolOutcome;

/// Context handed to the before-tool (`PreToolUse`) hook call site.
#[derive(Debug, Clone)]
pub struct BeforeToolHookInput<'a> {
    pub session_id: &'a SessionId,
    pub turn_id: &'a TurnId,
    pub tool_call_id: &'a ToolCallId,
    pub tool_name: &'a str,
    pub tool_kind: ToolKind,
    pub args: &'a Value,
}

/// Decision returned by [`ToolHookRunner::before_tool`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BeforeToolDecision {
    /// Proceed to policy evaluation and tool execution.
    Continue,
    /// Block the tool call before policy evaluation (no permission prompt).
    Block { reason: String },
}

/// Context handed to the after-tool (`PostToolUse`) hook call site.
#[derive(Debug, Clone)]
pub struct AfterToolHookInput<'a> {
    pub session_id: &'a SessionId,
    pub turn_id: &'a TurnId,
    pub tool_call_id: &'a ToolCallId,
    pub tool_name: &'a str,
    pub tool_kind: ToolKind,
    pub args: &'a Value,
    pub outcome: &'a ToolOutcome,
}

/// Optional effect returned by [`ToolHookRunner::after_tool`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AfterToolEffect {
    /// Additional context text to append to the tool result (DES-G5-110).
    pub additional_context: Option<String>,
}

/// Context handed to the `SessionStart` hook call site.
#[derive(Debug, Clone)]
pub struct SessionStartHookInput<'a> {
    pub session_id: &'a SessionId,
    pub turn_id: &'a TurnId,
}

/// Context handed to the `UserPromptSubmit` hook call site.
#[derive(Debug, Clone)]
pub struct UserPromptHookInput<'a> {
    pub session_id: &'a SessionId,
    pub turn_id: &'a TurnId,
    pub prompt: &'a str,
}

/// Context handed to the `Stop` hook call site.
#[derive(Debug, Clone)]
pub struct StopHookInput<'a> {
    pub session_id: &'a SessionId,
    pub turn_id: &'a TurnId,
    pub turn_state: TurnState,
    pub stop_reason: &'a str,
}

/// Context handed to the `Interrupt` hook call site.
#[derive(Debug, Clone)]
pub struct InterruptHookInput<'a> {
    pub session_id: &'a SessionId,
    pub turn_id: &'a TurnId,
}

/// Context handed to the `SessionEnd` hook call site.
#[derive(Debug, Clone)]
pub struct SessionEndHookInput<'a> {
    pub session_id: &'a SessionId,
}

/// Outcome returned by lifecycle hook events (`SessionStart`,
/// `UserPromptSubmit`, `Stop`, `Interrupt`, `SessionEnd`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HookLifecycleOutcome {
    /// Blocking reason (honored on `UserPromptSubmit`, ignored on non-blocking events).
    pub blocked: Option<String>,
    /// Additional context injected into the session before the model call.
    pub additional_context: Option<String>,
    /// Stop reason when a hook outputs `{"continue": false}`.
    pub stop_reason: Option<String>,
}

/// Hook runner plugged into `execute_one` after the mode gate and into session
/// lifecycle points (DES-G5-109, DES-G5-110).
pub trait ToolHookRunner: Send + Sync {
    /// Runs after the mode gate and before policy evaluation (DES-G5-110).
    fn before_tool<'a>(
        &'a self,
        input: BeforeToolHookInput<'a>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, BeforeToolDecision>;

    /// Runs after `tool.execute()` completes (when not cancelled) and before
    /// `append_tool_result` records the outcome.
    fn after_tool<'a>(
        &'a self,
        input: AfterToolHookInput<'a>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, AfterToolEffect>;

    /// Runs once on the first turn of a created or loaded session (`SessionStart`).
    fn on_session_start<'a>(
        &'a self,
        _input: SessionStartHookInput<'a>,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookLifecycleOutcome> {
        Box::pin(async { HookLifecycleOutcome::default() })
    }

    /// Runs before the first model call of a prompted turn (`UserPromptSubmit`).
    fn on_user_prompt_submit<'a>(
        &'a self,
        _input: UserPromptHookInput<'a>,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookLifecycleOutcome> {
        Box::pin(async { HookLifecycleOutcome::default() })
    }

    /// Runs when a turn finishes normally or with an error (`Stop`).
    fn on_stop<'a>(
        &'a self,
        _input: StopHookInput<'a>,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookLifecycleOutcome> {
        Box::pin(async { HookLifecycleOutcome::default() })
    }

    /// Runs when an active turn is cancelled (`Interrupt`).
    fn on_interrupt<'a>(
        &'a self,
        _input: InterruptHookInput<'a>,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookLifecycleOutcome> {
        Box::pin(async { HookLifecycleOutcome::default() })
    }

    /// Runs when a session closes (`SessionEnd`).
    fn on_session_end<'a>(
        &'a self,
        _input: SessionEndHookInput<'a>,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookLifecycleOutcome> {
        Box::pin(async { HookLifecycleOutcome::default() })
    }
}

/// Default no-op hook runner used until F6 wires command hooks.
#[derive(Debug, Default)]
pub struct NoopToolHookRunner;

impl ToolHookRunner for NoopToolHookRunner {
    fn before_tool<'a>(
        &'a self,
        _input: BeforeToolHookInput<'a>,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, BeforeToolDecision> {
        Box::pin(async { BeforeToolDecision::Continue })
    }

    fn after_tool<'a>(
        &'a self,
        _input: AfterToolHookInput<'a>,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, AfterToolEffect> {
        Box::pin(async { AfterToolEffect::default() })
    }
}
