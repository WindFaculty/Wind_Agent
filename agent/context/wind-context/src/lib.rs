//! Context capability (G03-06, P08; P16 evidence foundation; P18 planner;
//! P19 context pack + durable working set).
//!
//! Owns the trusted instruction hierarchy, the durable-history rendering, the
//! budgeted prompt builder, the evidence/provenance vocabulary, the
//! task-scoped working-set contract and — from P18 — the task analyzer, the
//! risk model and the L3 architecture intelligence feeding the retrieval
//! planner. P19 adds the gathered Context Pack the model really sees and the
//! durable working-set snapshot. Callers (the agent through its `ContextPort`,
//! the composition root for trusted instruction sources) never see storage or
//! instruction internals:
//!
//! ```text
//! InstructionSet (Product -> Workspace -> Session -> TaskTurn)
//!         +
//! history messages + current input + token budget
//!         +
//! task + agent phase + working set + evidence   (P16.5)
//!         +
//! ContextPack (task/architecture/flow/source/working set)  (P19.1)
//!         ↓ build_context
//! ChatMessage list (exactly one system message)
//!
//! task text + ArchitectureFacts (adapter-mapped L1/L2)
//!         ↓ analyze + build_plan                (P18)
//! RetrievalPlan { primary, supporting, verification, targets, depth, budget }
//!         ↓ build_pack / compact / render       (P19)
//! ContextPack -> deterministic model-facing rendering
//! ```
//!
//! Scope: P19 packs minimum sufficient context under a fixed section budget,
//! renders it deterministically and snapshots the task-scoped working set for
//! restart. Closed-loop wiring of the planner and the pack into the agent loop
//! is P21; the P19 pack carries what the runtime already holds.
//!
//! `measurement` (P5) adds read-only instrumentation on top of those models:
//! duplicate reads with an explicit denominator, refresh after mutation,
//! working-set/pack churn and stale-vs-fresh evidence coverage. It observes
//! and never decides — no build, mutation or selection path calls it.

pub mod agent_phase;
pub mod budget;
pub mod context_builder;
pub mod evidence;
pub mod history;
pub mod instruction;
pub mod measurement;
pub mod pack;
pub mod planner;
pub mod planning;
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
    drop_oldest_units, units_from_history, units_from_windowed_history, ContextUnit,
    HistoryMessage, RuntimeObservation, ToolCallUnit, ToolExchange, ToolResultUnit, UnitError,
    VerificationObservation, WindowedUnits,
};
pub use instruction::{InstructionError, InstructionScope, InstructionSet, InstructionSource};
pub use measurement::{
    AttributionUnavailable, ContextMeasurement, DuplicateReads, FreshnessCoverage, MutationRefresh,
    PackChurn, Rate, UsefulContextRatio, WorkingSetChurn,
};
pub use pack::{
    build_pack, compact_candidates, compact_units, render_pack, CandidateSubject, ContextPack,
    PackBudget, PackCandidate, PackEntry, PackRef, PackRequest, PackScoreInput, PackSection,
    PackSectionKind,
};
pub use planner::{
    analyze_task, build_plan, classify_scope, derive_risk, reconcile_claim, validate_inference,
    ArchitectureFacts, ArchitectureInference, ArchitectureModel, CapabilityMatch, ClaimStatus,
    PlanRequest, PlanTarget, RetrievalPlan, RiskDimension, RiskLevel, RiskProfile, ScopeLevel,
    TaskAnalysis, TaskIntent, TaskRequest,
};
pub use planning::{CompactionContract, InstructionItem, PlanProposal, ProposedEdge, ProposedTask};
pub use working_set::{
    FileState, Hypothesis, SymbolRef, TaskScope, WorkingSet, WorkingSetError,
    WorkingSetInvalidation, WorkingSetParts, WorkingSetSnapshot, WORKING_SET_SCHEMA_VERSION,
};
