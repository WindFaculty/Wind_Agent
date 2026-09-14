//! P18 Context Planner: task analysis, risk, L3 architecture and the
//! retrieval plan.
//!
//! ```text
//! task text ──► Task Analyzer ──► intent + scope + risk + capability matches
//!                                       │
//!                                       ▼
//!                          RetrievalPlan { primary, supporting,
//!                                          verification, targets,
//!                                          depth, budget }
//! ```
//!
//! Levels stay abstract here: the planner returns *what to retrieve* (L1/L2/L3
//! needs and concrete targets), never raw facts. The adapter maps the code
//! index into [`ArchitectureFacts`]; nothing in this module reads the
//! filesystem or calls a model.
//!
//! * [`architecture`] — L3 entities derived deterministically from L1/L2
//!   facts and the deterministic routing vocabulary (P18.4).
//! * [`intent`] — deterministic intent classification (P18.1).
//! * [`scope`] — S0..S4 reach (P18.1).
//! * [`risk`] — structured risk dimensions (P18.2).
//! * [`task`] — the analyzer tying the above together (P18.1).
//! * [`plan`] — need scoring, phase mix and the retrieval plan (P18.3/P18.7).
//! * [`inference`] — LLM interpretation gate and conflict resolution
//!   (P18.5/P18.6).

pub mod architecture;
pub mod inference;
pub mod intent;
pub mod plan;
pub mod risk;
pub mod scope;
pub mod task;

pub use architecture::{
    tokens, ArchitectureFacts, ArchitectureModel, Boundary, Capability, CapabilityFacts,
    CapabilityMatch, CapabilitySymbol, EntryPoint, FactDocument, FactFile, FactResponsibility,
    FactSymbol, Flow, FlowKind, Invariant, Responsibility, RouteHit, RouteSource, Subsystem,
};
pub use inference::{
    reconcile_claim, validate_inference, AcceptedInference, ArchitectureInference, ClaimError,
    ClaimResolution, ClaimStatus, InferenceRejection,
};
pub use intent::TaskIntent;
pub use plan::{
    build_plan, PlanRequest, PlanTarget, PlannerBudget, RetrievalNeed, RetrievalPlan, TargetKind,
    VerificationNeed,
};
pub use risk::{derive_risk, RiskDimension, RiskLevel, RiskProfile, RiskSignals};
pub use scope::{classify_scope, ScopeLevel, ScopeSignals};
pub use task::{analyze as analyze_task, TaskAnalysis, TaskRequest};
