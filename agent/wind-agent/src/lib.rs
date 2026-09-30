//! Wind agent capability (Core V2, P04).
//!
//! The crate owns turn execution, the turn state authority, completion and
//! termination semantics, cancellation registration and deterministic
//! verification. It depends only on the domain vocabulary, the model/tooling
//! capability vocabularies and its own ports; persistence, model transport,
//! context assembly and event transport are supplied by the composition root
//! through [`ports`].
//!
//! Layout (capability folders):
//!
//! ```text
//! facade        AgentRuntime handle + durable turn/transcript operations
//! domain        pure vocabulary (config, turn inputs, state machine, budget)
//! execution     context, model step, tool step, coding loop, commits
//! completion    what a response carried + unusable-output nudges
//! termination   finalization policy, budget stop conditions, timeout
//! verification  deterministic verification runner + plans
//! recovery      startup reconciliation
//! cancellation  in-process registry, durable cancel path, in-flight watcher
//! ports         interfaces implemented by the composition root
//! ```

// Agent errors carry structured provenance (turn/request context).
#![allow(clippy::result_large_err)]

pub(crate) mod events;

pub mod budget;
pub mod cancellation;
pub mod completion;
pub mod domain;
pub mod error;
pub mod execution;
pub mod facade;
pub mod join;
pub mod ports;
pub mod recovery;
pub mod scheduler;
pub mod tasks;
pub mod termination;
pub mod verification;
pub mod workers;

pub use domain::agent::{
    AgentConfig, ContextStrategy, DEFAULT_CODING_INSTRUCTION, DEFAULT_PRODUCT_INSTRUCTION,
    MAX_TURN_INPUT_BYTES,
};
pub use domain::budget::CodingBudget;
pub use domain::delegation_state::{AgentState, AgentStrategy, TaskState};
pub use domain::evidence::{ContextAuthority, ContextEvidenceSource};
pub use domain::loop_policy::LoopPolicy;
pub use domain::state::{TurnPhase, TurnState, VerificationState};
pub use domain::turn::{message_id, InterruptReport, TurnCancellation, TurnCreation, TurnInput};
pub use domain::turn_state::{TransitionIntent, TransitionResult, TurnSnapshot, TurnStateMachine};
pub use domain::verification::{
    VerificationCheckResult, VerificationCriterion, VerificationMode, VerificationRequest,
    VerificationResult,
};
pub use error::AgentError;
pub use events::{EventPointer, EventSpec};
pub use execution::duplicate_calls::{
    DuplicatePolicy, DuplicateVerdict, RecentToolCallWindow, ToolCallFingerprint,
};
pub use execution::execute_turn::{TurnOutcome, TurnRunReport};
pub use execution::execution_loop::{CodingLoop, CodingOutcome, CodingReport};
pub use execution::working_set_tracker::WorkingSetTracker;
pub use facade::{AgentRuntime, NullConsumer};
pub use join::{
    arbitrate, parse_verdict, Aggregation, Arbitration, ChildPrompt, ChildRecord, ChildSlot, Claim,
    ClaimGrounding, FailureClass, FailureRecord, InFlight, JoinClock, JoinError, JoinPhase,
    JoinSpec, JoinStep, JoinTimeouts, KillReason, MissingContract, MissingReason, ParentJoin,
    SpecError, StallCounter, StallSignal, StallTurn, Verdict, VerdictParseError, VerifierInput,
    VerifyOutcome,
};
pub use ports::context_port::{
    BuiltContextView, ContextAgentState, ContextEvidence, ContextEvidenceKind, ContextFileState,
    ContextHistoryMessage, ContextHypothesis, ContextLimitsView, ContextObservation, ContextPort,
    ContextProvenance, ContextRequest, ContextStepState, ContextTask, ContextVerification,
    ContextWorkingSet,
};
pub use ports::event_publisher::EventPublisher;
pub use ports::model_port::{
    AttemptSummary, ConsumeOutcome, ModelError, ModelInstanceInfo, ModelOutcome, ModelPort,
    ModelStreamConsumer, PricingInfo, ResolvedModelInfo,
};
pub use ports::mutation_gate::{
    GateRequirement, MutationGatePort, MutationGateRequest, MutationVerdict,
};
pub use ports::session_reader::{SessionReader, SessionRunState, SessionSnapshot};
pub use ports::tool_port::{ToolDispatch, ToolDispatchOutcome, WorkspaceContext};
pub use ports::turn_repository::{
    ClearHoldRequest, ClearHoldResult, CommitResult, CompleteResponseRequest,
    DispatchModelStepRequest, DispatchModelStepResult, FailOutcome, FailResponseRequest,
    FinalizeTurnRequest, FinalizeTurnResult, InterruptRequestRequest, InterruptRequestResult,
    ModelRequestInfo, ModelToolCall, NewModelRequest, NewTurn, RequestRoute, SetPhaseRequest,
    SetPhaseResult, StartModelStepRequest, StartModelStepResult, TurnMessage, TurnRepository,
    TurnTransaction, UsageRecord, VerificationRun,
};
pub use ports::verification_targets::{VerificationTarget, VerificationTargetPort};
pub use ports::verifier_port::VerifierPort;
pub use ports::working_set_store::WorkingSetStore;
pub use termination::loop_detector::{LoopDetector, LoopPattern, LoopSignal, StepSignature};
pub use verification::{
    command_plan, request_from_targets, resolve_verification, VerificationRunner,
};

// WA04 — delegation: task DAG, scheduler/worker lifecycle, budget and recovery.
pub use budget::{BudgetAmount, BudgetError, BudgetLedger, ReservationId, ReservationState};
pub use recovery::delegation::DelegationRecovery;
pub use scheduler::{
    reconcile as reconcile_restart, AssignmentLease, AttemptReceipt, ChildObservation,
    Completion as SchedulerCompletion, FenceError, LeaseError, LeaseTable, RestartAction,
    RestartPlan, Scheduler, SchedulerConfig, SchedulerError,
};
pub use tasks::{
    can_transition, transition, validate, Assignment, AssignmentId, DagError, DagLimits,
    EvidenceRef, InMemoryTaskGraphStore, InputRef, OutputContract, RecoveryAction, RecoveryPolicy,
    ResourceMode, ResourceRequirement, StoreError, TaskEdge, TaskGraphStore, TaskNode, TaskSpec,
    TransitionError, ValidatedDag, VersionPin, WorkerOutput, WorkerResult, WorkerRole,
    WorkerStatus,
};
pub use workers::{WorkerError, WorkerId, WorkerRegistry, WorkerState};
