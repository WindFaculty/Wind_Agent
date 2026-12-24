//! MOD-EXEC-001 / MOD-TOOL-001: the agent runtime.
//!
//! This crate is a library: `crates/runtime-host` wires it to JSON-RPC. It
//! contains the session/turn/item model and event log integration (DES-G3-030),
//! the model loop and streaming (DES-G3-030), tools (API-G3-010), policy and
//! approval tokens (SEC-G3-001..003), context accounting and compaction
//! (DES-G3-031), cancellation and resume (DES-G3-004/035) and the sandboxed
//! command runner (DES-G3-032).

pub mod browser_agent;
pub mod checkpoint;
pub mod code_graph;
pub mod company_review;
pub mod context;
pub mod context_policy;
pub mod error;
pub mod exec;
pub mod external;
pub mod gui_screen;
pub mod hooks;
pub mod item;
pub mod loop_;
pub mod lsp;
pub mod mode_gate;
pub mod orchestration;
pub mod plan;
pub mod plan_record;
mod probe_match;
pub mod progress;
pub mod prompt;
pub mod repeat_guard;
pub mod replay;
pub mod report;
pub mod review;
pub mod review_marker;
pub mod selection;
pub mod session;
pub mod sink;
pub mod submit_gate;
pub mod summary;
pub(crate) mod text_segments;
pub(crate) mod tokens;
pub mod tool_api;
pub mod tool_registry;
pub mod tools;
pub mod turn;
pub(crate) mod untrusted;
pub mod verification;
pub mod vm_exec;
pub mod wire;
pub mod worker_kind;
pub mod workflow;

pub use checkpoint::{CapturedCheckpoint, CheckpointService};
pub use company_review::{CompanyReviewService, ReviewOutcome, SubmittedReview};
pub use context::{
    CompactionRecord, ContextLogEntry, ReplayedContext, SystemExtraSegments, Thresholds,
    apply_rewound, build_messages, build_messages_from_log, build_system_extra, plan_compaction,
    replay_context,
};
pub use error::SessionError;
pub use exec::{
    CommandResult, DEFAULT_TIMEOUT, ExecError, MAX_TIMEOUT, OutputSink, RunSpec, RunStatus, Shell,
    ShellFlavor, run_command,
};
pub use external::{ExternalContext, ExternalLoopback};
pub use hooks::{
    AfterToolEffect, AfterToolHookInput, BeforeToolDecision, BeforeToolHookInput,
    HookLifecycleOutcome, InterruptHookInput, NoopToolHookRunner, SessionEndHookInput,
    SessionStartHookInput, StopHookInput, ToolHookRunner, UserPromptHookInput,
};
pub use item::{Item, PersistedToolCall, ReasoningData};
pub use mode_gate::{mode_gate_allows, mode_gate_check};
pub use orchestration::{
    ORCH_COORDINATOR_TOOL_NAMES, ORCH_WORKER_TOOL_NAMES, OrchCaller, OrchWorkerCaller,
    OrchestrationService, OrchestrationWorkerService,
};
pub use plan_record::ProposedPlanRecord;
pub use session::permission;
pub use session::permission::{
    AutoRoute, BackgroundGuard, BackgroundOptions, BackgroundVerdict, PermissionBroker,
    SafetyGuard, SafetyOutcome, WaitOutcome, auto_route,
};
pub use session::{
    CompanyContext, DEFAULT_MAX_STEPS, ModelCallOptions, PreparedSummary, RESUME_NOTE, ReviewEvent,
    SNAPSHOT_PAGE_LIMIT, Session, SessionLoadParams, SessionParams, SessionServices, SnapshotPage,
};
pub use sink::{
    MemorySink, MemoryWorkspaceSink, NoopSink, NoopWorkspaceSink, UpdateSink, WorkspaceSink,
};
pub use summary::collect_summary;
pub use summary::{BACKGROUND_TOKEN_CAP_MARKER, BACKGROUND_TURN_CAP_MARKER};
pub use tool_api::memory_dirs;
pub use tool_api::subagent::{
    AgentTarget, Isolation, SpawnLimits, SpawnOutcome, SpawnRequest, SubagentService,
};
pub use tool_api::{DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, ToolRegistry};
pub use turn::{ActiveTurn, STOP_REASON_PAUSED, TurnOutcome, TurnRecord};
pub use verification::{TurnVerification, VerificationEntry};
pub use vm_exec::OutputPreview;

/// The rules, skills and memory a real host gives a session.
#[cfg(test)]
pub(crate) fn test_services() -> SessionServices {
    use std::sync::Arc;
    SessionServices {
        policy: Arc::new(windagent_policy::BuiltinPolicy),
        skills: Arc::new(windagent_skill::SkillFiles),
        memories: Arc::new(windagent_memory::MemoryFiles),
        logs: Arc::new(windagent_session_store::LogFiles),
        tools: Arc::new(crate::tool_registry::Builtin),
    }
}
