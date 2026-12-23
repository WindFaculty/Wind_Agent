//! MOD-EXEC-001 / MOD-TOOL-001: the agent runtime.
//!
//! This crate is a library: `crates/runtime-host` wires it to JSON-RPC. It
//! contains the session/turn/item model and event log integration (DES-G3-030),
//! the model loop and streaming (DES-G3-030), tools (API-G3-010), policy and
//! approval tokens (SEC-G3-001..003), context accounting and compaction
//! (DES-G3-031), cancellation and resume (DES-G3-004/035) and the sandboxed
//! command runner (DES-G3-032).

pub mod browser_agent;
pub mod bundled_skills;
pub mod checkpoint;
pub mod code_graph;
pub mod company_review;
pub mod context;
mod draft_reminder;
pub mod exec;
pub mod external;
pub mod hooks;
pub mod loop_;
pub mod lsp;
pub mod memory;
pub mod mode_gate;
pub mod orchestration;
pub mod permission;
pub mod plan;
pub mod progress;
pub mod prompt;
pub mod repeat_guard;
pub mod replay;
pub mod review;
pub mod selection;
pub mod session;
pub mod sink;
pub mod skills;
pub mod subagent;
pub mod tools;
pub mod turn;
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
pub use exec::{
    CommandResult, DEFAULT_TIMEOUT, ExecError, MAX_TIMEOUT, OutputPreview, OutputSink, RunSpec,
    RunStatus, Shell, ShellFlavor, run_command,
};
pub use external::{ExternalContext, ExternalLoopback};
pub use hooks::{
    AfterToolEffect, AfterToolHookInput, BeforeToolDecision, BeforeToolHookInput,
    HookLifecycleOutcome, InterruptHookInput, NoopToolHookRunner, SessionEndHookInput,
    SessionStartHookInput, StopHookInput, ToolHookRunner, UserPromptHookInput,
};
pub use loop_::{BACKGROUND_TOKEN_CAP_MARKER, BACKGROUND_TURN_CAP_MARKER};
pub use memory::{
    ExtractionOutcome, ExtractionRunReport, MAX_INJECTED_MEMORY_TOKENS, MAX_MEMORY_FILE_TOKENS,
    ScopeExtractionLocks, USER_INJECT_BASE_TOKENS, WORKSPACE_INJECT_BASE_TOKENS, add_entry,
    build_prompt_memory_segment, build_prompt_memory_segment_from_dirs, delete_entry,
    extract_session_memories, filter_memory_evidence, filter_memory_markdown, filter_memory_text,
    find_entry_scope, has_new_user_messages, list_memories, list_scope_entries,
    render_memory_markdown, scope_dir_from_roots, scope_memory_dir, truncate_to_tokens, undo_batch,
    update_entry,
};
pub use mode_gate::{mode_gate_allows, mode_gate_check};
pub use orchestration::{
    ORCH_COORDINATOR_TOOL_NAMES, ORCH_WORKER_TOOL_NAMES, OrchCaller, OrchWorkerCaller,
    OrchestrationService, OrchestrationWorkerService,
};
pub use permission::{
    BackgroundGuard, BackgroundOptions, BackgroundVerdict, PermissionBroker, SafetyGuard,
    SafetyOutcome, WaitOutcome,
};
pub use plan::ProposedPlanRecord;
pub use session::{
    CompanyContext, DEFAULT_MAX_STEPS, Item, ModelCallOptions, PreparedSummary, RESUME_NOTE,
    ReviewEvent, SNAPSHOT_PAGE_LIMIT, Session, SessionError, SessionLoadParams, SessionParams,
    SnapshotPage,
};
pub use sink::{
    MemorySink, MemoryWorkspaceSink, NoopSink, NoopWorkspaceSink, UpdateSink, WorkspaceSink,
};
pub use subagent::{
    AgentTarget, Isolation, SpawnLimits, SpawnOutcome, SpawnRequest, SubagentService,
};
pub use tools::{DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, ToolRegistry};
pub use turn::{ActiveTurn, TurnOutcome, TurnRecord};
pub use verification::{TurnVerification, VerificationEntry};
