//! Context capability (G03-06, P08).
//!
//! Owns the trusted instruction hierarchy, the durable-history rendering and
//! the budgeted prompt builder. Callers (the agent through its `ContextPort`,
//! the composition root for trusted instruction sources) never see storage or
//! instruction internals:
//!
//! ```text
//! InstructionSet (Product -> Workspace -> Session -> TaskTurn)
//!         +
//! history messages + current input + token budget
//!         ↓ build_context
//! ChatMessage list (exactly one system message)
//! ```
//!
//! Scope: only the G03 behavior. Semantic compaction, retrieval and memory are
//! explicitly out of scope (P08 plan); no dummy interfaces are declared.

pub mod budget;
pub mod context_builder;
pub mod history;
pub mod instruction;

pub use budget::{estimate_tokens, ContextLimits};
pub use context_builder::{
    build_context, BuiltContext, ContextBuildRequest, ContextError, TruncationStrategy,
};
pub use history::HistoryMessage;
pub use instruction::{InstructionError, InstructionScope, InstructionSet, InstructionSource};
