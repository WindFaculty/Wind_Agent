//! Context capability (G03-06, P08; P16 evidence foundation).
//!
//! Owns the trusted instruction hierarchy, the durable-history rendering, the
//! budgeted prompt builder and — from P16 — the evidence/provenance vocabulary
//! and the task-scoped working-set contract. Callers (the agent through its
//! `ContextPort`, the composition root for trusted instruction sources) never
//! see storage or instruction internals:
//!
//! ```text
//! InstructionSet (Product -> Workspace -> Session -> TaskTurn)
//!         +
//! history messages + current input + token budget
//!         +
//! task + agent phase + working set + evidence   (P16.5)
//!         ↓ build_context
//! ChatMessage list (exactly one system message)
//! ```
//!
//! Scope: P16 adds the vocabulary and invariants (evidence authority,
//! mandatory provenance, atomic tool exchanges, task-scoped working set).
//! Deterministic compaction, retrieval and rendering of evidence/working-set
//! into the model context arrive in P19; no dummy interfaces are declared.

pub mod agent_phase;
pub mod budget;
pub mod context_builder;
pub mod evidence;
pub mod history;
pub mod instruction;
pub mod working_set;

pub use agent_phase::AgentPhase;
pub use budget::{estimate_tokens, ContextLimits};
pub use context_builder::{
    build_context, BuiltContext, ContextBuildRequest, ContextError, TruncationStrategy,
};
pub use evidence::{
    Authority, CodeRange, ContentHash, Evidence, EvidenceKind, EvidenceOutcome, EvidenceResolution,
    EvidenceSet, EvidenceSource, EvidenceSubject, Freshness, Provenance, ProvenanceError,
};
pub use history::{
    drop_oldest_units, units_from_history, ContextUnit, HistoryMessage, RuntimeObservation,
    ToolCallUnit, ToolExchange, ToolResultUnit, UnitError, VerificationObservation,
};
pub use instruction::{InstructionError, InstructionScope, InstructionSet, InstructionSource};
pub use working_set::{
    FileState, Hypothesis, SymbolRef, TaskScope, WorkingSet, WorkingSetError, WorkingSetParts,
};
