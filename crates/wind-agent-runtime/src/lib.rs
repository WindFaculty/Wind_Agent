//! Compatibility bridge for the `wind-agent` capability (P04).
//!
//! The agent capability now lives in `core/agent/wind-agent` and depends only
//! on ports. This crate supplies:
//!
//! * the concrete adapters (storage transactions/repositories, model gateway,
//!   context engine, event bus) the composition root used to provide;
//! * the legacy public API surface (same type and method names) so existing
//!   callers keep working until P12/P13 remove this crate.
//!
//! The agent capability itself owns turn state authority, completion and
//! termination semantics; the adapters here only guarantee atomicity and
//! transport.

pub mod adapters;
pub mod compat;

pub use adapters::caller_tx::StorageTurnTx;
pub use adapters::context::ContextCorePort;
pub use adapters::events::{from_event_pointer, to_event_pointer, EventBusPublisher};
pub use adapters::model::GatewayModelPort;
pub use adapters::repository::StorageTurnRepository;
pub use adapters::sessions::StorageSessionReader;
pub use compat::{
    gateway_error_summary, AgentRuntime, CodingLoop, NullConsumer, TurnCancellation, TurnCreation,
    VerificationRunner,
};

// Capability surface re-exported explicitly (no glob re-exports).
pub use wind_agent::completion;
pub use wind_agent::domain;
pub use wind_agent::execution;
pub use wind_agent::ports;
pub use wind_agent::verification;
pub use wind_agent::ModelStreamConsumer as GatewayConsumer;
pub use wind_agent::{
    command_plan, AgentConfig, AgentError, AttemptSummary, BuiltContextView, CodingBudget,
    CodingOutcome, CodingReport, ConsumeOutcome, ContextHistoryMessage, ContextLimitsView,
    ContextPort, ContextRequest, ContextStrategy, DispatchModelStepRequest,
    DispatchModelStepResult, EventPointer, EventPublisher, EventSpec, FailResponseRequest,
    FinalizeTurnRequest, FinalizeTurnResult, InterruptReport, InterruptRequestRequest,
    InterruptRequestResult, ModelError, ModelInstanceInfo, ModelOutcome, ModelPort,
    ModelRequestInfo, ModelStreamConsumer, ModelToolCall, NewTurn, PricingInfo, ResolvedModelInfo,
    SessionReader, SessionSnapshot, SetPhaseRequest, SetPhaseResult, StartModelStepRequest,
    StartModelStepResult, ToolDispatch, ToolDispatchOutcome, TransitionIntent, TransitionResult,
    TurnInput, TurnMessage, TurnOutcome, TurnRepository, TurnRunReport, TurnSnapshot,
    TurnStateMachine, TurnTransaction, UsageRecord, VerificationRun, VerifierPort,
    WorkspaceContext, DEFAULT_CODING_INSTRUCTION, DEFAULT_PRODUCT_INSTRUCTION,
    MAX_TURN_INPUT_BYTES,
};
