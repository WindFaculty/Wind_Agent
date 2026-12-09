//! MOD-EXEC-001 / MOD-TOOL-001: the agent runtime.
//!
//! This crate is a library: `crates/runtime-host` wires it to JSON-RPC. It
//! contains the session/turn/item model and event log integration (DES-G3-030),
//! the model loop and streaming (DES-G3-030), tools (API-G3-010), policy and
//! approval tokens (SEC-G3-001..003), context accounting and compaction
//! (DES-G3-031), cancellation and resume (DES-G3-004/035) and the sandboxed
//! command runner (DES-G3-032).

pub mod browser_agent;
pub mod context;
pub mod exec;
pub mod external;
pub mod hooks;
pub mod loop_;
pub mod mode_gate;
pub mod permission;
pub mod plan;
pub mod prompt;
pub mod session;
pub mod sink;
pub mod subagent;
pub mod tools;
pub mod turn;

pub use context::{
    CompactionRecord, SystemExtraSegments, Thresholds, build_system_extra, plan_compaction,
};
pub use exec::{
    CommandResult, DEFAULT_TIMEOUT, ExecError, MAX_TIMEOUT, OutputPreview, OutputSink, RunSpec,
    RunStatus, Shell, ShellFlavor, run_command,
};
pub use external::{ExternalContext, ExternalLoopback};
pub use hooks::{
    AfterToolEffect, AfterToolHookInput, BeforeToolDecision, BeforeToolHookInput,
    NoopToolHookRunner, ToolHookRunner,
};
pub use mode_gate::{mode_gate_allows, mode_gate_check};
pub use permission::{PermissionBroker, WaitOutcome};
pub use plan::ProposedPlanRecord;
pub use session::{
    DEFAULT_MAX_STEPS, Item, PreparedSummary, RESUME_NOTE, ReviewEvent, SNAPSHOT_PAGE_LIMIT,
    Session, SessionError, SessionLoadParams, SessionParams, SnapshotPage,
};
pub use sink::{
    MemorySink, MemoryWorkspaceSink, NoopSink, NoopWorkspaceSink, UpdateSink, WorkspaceSink,
};
pub use subagent::{AgentTarget, Isolation, SpawnOutcome, SpawnRequest, SubagentService};
pub use tools::{DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, ToolRegistry};
pub use turn::{ActiveTurn, TurnOutcome, TurnRecord};
