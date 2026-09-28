//! Turn persistence port — the agent's durable turn state authority boundary.
//!
//! The agent decides *what* transition is valid (see
//! [`crate::domain::turn_state`]); this port guarantees the atomic
//! compare-and-set and durable recording. Every method that mutates state
//! takes the fully-composed request the agent built and either applies all of
//! it or none of it.
//!
//! Three files, one question each:
//!
//! | File | Question it answers |
//! |---|---|
//! | [`port`] | What must the composition root implement? ([`TurnRepository`], [`TurnTransaction`]) |
//! | [`commits`] | What does one atomic unit of work carry in and out? |
//! | [`records`] | What does one persisted row look like? |
//!
//! Every name is re-exported here, so `ports::turn_repository::TurnRepository`
//! and `ports::turn_repository::TurnMessage` keep working unchanged.

mod commits;
mod port;
mod records;

pub use commits::{
    ClearHoldRequest, ClearHoldResult, CommitResult, CompleteResponseRequest,
    DispatchModelStepRequest, DispatchModelStepResult, FailOutcome, FailResponseRequest,
    FinalizeTurnRequest, FinalizeTurnResult, InterruptRequestRequest, InterruptRequestResult,
    SetPhaseRequest, SetPhaseResult, StartModelStepRequest, StartModelStepResult,
};
pub use port::{TurnRepository, TurnTransaction};
pub use records::{
    ModelRequestInfo, ModelToolCall, NewModelRequest, NewTurn, RequestRoute, TurnMessage,
    UsageRecord, VerificationRun,
};
