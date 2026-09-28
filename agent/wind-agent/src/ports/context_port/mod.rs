//! Context assembly port.
//!
//! The agent supplies trusted instructions, durable history, the current input
//! and — from P16 — the task scope, its phase, the task-scoped working set and
//! curated evidence units; the port returns the canonical model-facing message
//! list and its budget accounting. Instruction sources and storage stay behind
//! this port.
//!
//! Two files, one question each:
//!
//! | File | Question it answers |
//! |---|---|
//! | `mod.rs` (here) | What must the composition root implement? ([`ContextPort`]) |
//! | [`vocabulary`] | What does one context exchange carry in and out? |
//!
//! Every name is re-exported here, so `ports::context_port::ContextRequest` and
//! friends keep working unchanged.

mod vocabulary;

pub use vocabulary::{
    BuiltContextView, ContextAgentState, ContextEvidence, ContextEvidenceKind, ContextFileState,
    ContextHistoryMessage, ContextHypothesis, ContextLimitsView, ContextObservation,
    ContextProvenance, ContextRequest, ContextStepState, ContextTask, ContextVerification,
    ContextWorkingSet,
};
// Owned by `crate::domain::evidence` (the `L1 > L2 > L3` trust rule is domain
// vocabulary, not a transport detail). Re-exported here only so the existing
// `ports::context_port::ContextAuthority` path keeps working.
pub use vocabulary::{ContextAuthority, ContextEvidenceSource};

use wind_kernel::RuntimeError;

/// Port implemented by the composition root.
pub trait ContextPort: Send + Sync {
    fn build(&self, request: ContextRequest) -> Result<BuiltContextView, RuntimeError>;
}
