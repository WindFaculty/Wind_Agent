//! Public capability facades of the runtime composition root (P12).
//!
//! Each facade is a thin, typed view over [`crate::composition::RuntimeCore`]:
//! callers invoke operations, never handles. The transitional legacy delegate
//! (`composition::legacy`) is the only other consumer of the core.

pub mod agents;
pub mod artifacts;
pub mod delegation;
pub mod executions;
pub mod models;
pub mod sessions;
pub mod tools;

pub use agents::{
    AcceptedCodingExecution, AgentFacade, CancelTurnOutcome, ChatOutcome, CodingExecutionClaim,
    CodingExecutionOutcome, CodingExecutionView, CodingTaskOutcome, RouterProgressView,
};
pub use artifacts::ArtifactFacade;
pub use delegation::{
    DelegatedTask, DelegationBudgetView, DelegationOutcome, DelegationTaskView, DelegationView,
};
pub use executions::{CodingExecutionCancelAck, CodingExecutionReconcileView};
pub use models::ModelFacade;
pub use sessions::SessionFacade;
pub use tools::{ToolFacade, ToolLedgerSummary};
