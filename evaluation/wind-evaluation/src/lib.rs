//! `wind-evaluation` — independent evaluator and grader (WA09).
//!
//! The evaluator is a separate trust owner from the candidate:
//!
//! * [`tasks`]: disjoint `Development`, `Regression` and `Holdout` splits plus a
//!   [`tasks::HoldoutGuard`] that is the only authority on what a candidate may
//!   read. Hidden oracle digests are never exposed;
//! * [`runner`]: one fixed model/config/budget/environment/repeat configuration
//!   for candidate and baseline, so a measured difference is attributable to the
//!   artifact;
//! * [`grading`]: ordered, multi-dimensional scoring
//!   (success -> intervention/recovery -> cross-module -> cost -> latency) with
//!   safety/correctness as a **hard gate**. A benchmark win never compensates a
//!   hard-gate violation;
//! * [`regression`]: tiered thresholds that catch a candidate trading a hard
//!   dimension for a win elsewhere.
//!
//! Nothing in this crate mutates a candidate or a stable release; it produces a
//! verdict that the supervisor consumes.

#![allow(clippy::result_large_err)]

pub mod error;
pub mod grading;
pub mod regression;
pub mod release;
pub mod runner;
pub mod tasks;

pub use error::EvaluationError;
pub use grading::{grade, Grade, GradeCard, GradeVerdict, HardGate, Metric, MetricScore};
pub use release::{
    aggregate_evidence, aggregate_release, evaluate_soak, ArtifactHash, CapabilityDecision,
    CapabilityMaturity, EvidenceBundle, EvidenceEntry, Maturity, ReleaseGateInput,
    ReleaseGateReport, ReleaseManifest, ResourceCeiling, ScenarioEvidence, ScenarioId,
    ScenarioStatus, SoakReport, SoakSample,
};
pub use runner::{
    run_suite, EvaluationConfig, EvaluationRunner, SuiteReport, TaskOutcome, TaskRun,
};
pub use tasks::{EvaluationTask, FeedbackView, HoldoutGuard, TaskSet, TaskSplit};
