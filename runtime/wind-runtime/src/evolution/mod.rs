//! Memory, skill and beta self-improvement loop (WP12, Milestone M5).
//!
//! This module is the production call site for the WA08/WA09 capabilities. It
//! wires four decisions into one controlled loop and exposes nothing else:
//!
//! * [`redaction`]: every secret is removed before a lesson is persisted;
//! * [`memory`]: a failure, repair, tool pattern or reviewer note becomes a
//!   scoped, redacted, sourced [`memory::LessonExtraction`], later deduped and
//!   expired by consolidation;
//! * [`skills`]: a successful trajectory becomes a [`skills::SkillCandidate`]
//!   staged in `AwaitingVerification`, never activated on the host;
//! * [`grader`]: an independent evaluator scores the candidate on a fixed
//!   regression + holdout set, and the AC22 boundary refuses any patch that
//!   touches the stable channel, the grader, ground truth or the harness;
//! * [`rollback`]: a promoted beta release that fails activation is rolled back
//!   to the last-good release with a durable [`rollback::RollbackEvent`] (AC23).
//!
//! Nothing here promotes to stable: that is a separate, authenticated user
//! authority.

pub mod grader;
pub mod memory;
pub mod redaction;
pub mod rollback;
pub mod skills;

#[path = "loop.rs"]
pub mod evolution_loop;

pub use evolution_loop::EvolutionLoop;
pub use grader::{
    CandidatePatch, EvaluationOutcome, GraderBoundary, GraderError, IndependentEvaluator,
    PatchFile, ProtectedArea, ProtectedArtifact, TamperAttempt,
};
pub use memory::{
    ConsolidationReport, LearningTrigger, LessonExtraction, MemoryLearningLoop, OutcomeEvidence,
};
pub use redaction::{Redaction, SecretRedactor, REDACTED};
pub use rollback::{
    ActivationFailure, ActivationResult, PromotionError, PromotionReceipt, ReleaseVersion,
    RollbackEvent, RollbackManager,
};
pub use skills::{
    generate_skill_candidate, SkillCandidate, SkillCandidateError, SkillStagingArea,
    SkillStagingState, Trajectory, TrajectoryOutcome, TrajectoryStep, VerificationCases,
};
