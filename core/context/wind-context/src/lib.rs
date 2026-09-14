//! Context capability (G03-06, P08; P16 evidence foundation; P18 planner).
//!
//! Owns the trusted instruction hierarchy, the durable-history rendering, the
//! budgeted prompt builder, the evidence/provenance vocabulary, the
//! task-scoped working-set contract and — from P18 — the task analyzer, the
//! risk model and the L3 architecture intelligence feeding the retrieval
//! planner. Callers (the agent through its `ContextPort`, the composition root
//! for trusted instruction sources) never see storage or instruction
//! internals:
//!
//! ```text
//! InstructionSet (Product -> Workspace -> Session -> TaskTurn)
//!         +
//! history messages + current input + token budget
//!         +
//! task + agent phase + working set + evidence   (P16.5)
//!         ↓ build_context
//! ChatMessage list (exactly one system message)
//!
//! task text + ArchitectureFacts (adapter-mapped L1/L2)
//!         ↓ analyze + build_plan                (P18)
//! RetrievalPlan { primary, supporting, verification, targets, depth, budget }
//! ```
//!
//! Scope: P16 adds the vocabulary and invariants (evidence authority,
//! mandatory provenance, atomic tool exchanges, task-scoped working set).
//! P18 adds deterministic task analysis, risk dimensions, the L3 architecture
//! model and the retrieval plan. Deterministic compaction, retrieval and
//! rendering of evidence/working-set into the model context arrive in P19; no
//! dummy interfaces are declared.

pub mod agent_phase;
pub mod budget;
pub mod context_builder;
pub mod evidence;
pub mod history;
pub mod instruction;
pub mod planner;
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
pub use planner::{
    analyze_task, build_plan, classify_scope, derive_risk, reconcile_claim, validate_inference,
    ArchitectureFacts, ArchitectureInference, ArchitectureModel, CapabilityMatch, ClaimStatus,
    PlanRequest, PlanTarget, RetrievalPlan, RiskDimension, RiskLevel, RiskProfile, ScopeLevel,
    TaskAnalysis, TaskIntent, TaskRequest,
};
pub use working_set::{
    FileState, Hypothesis, SymbolRef, TaskScope, WorkingSet, WorkingSetError, WorkingSetParts,
};
