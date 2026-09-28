//! Memory, skill and beta self-improvement loop (WP12, Milestone M5).
//!
//! ## Not wired to the turn path
//!
//! This module is the *composition point* for the WA08/WA09 capabilities — it
//! is where those four policies meet. It is **not** a production call site:
//! outside this module's own `#[cfg(test)]` unit tests, the only caller of
//! [`EvolutionLoop`], [`MemoryLearningLoop`], [`IndependentEvaluator`] and
//! [`RollbackManager`] is `tests/system/wp12_evolution_memory.rs`. The single
//! production import out of this module is [`SecretRedactor`], at
//! `facade/executions.rs:17`.
//!
//! So read the four items below as the rule a future caller must implement,
//! not as behaviour that has run. Nothing here promotes to stable: that is a
//! separate, authenticated user authority.
//!
//! It wires four decisions into one controlled loop and exposes nothing else.
//! The four are the ones [`EvolutionLoop`] holds a field of — [`memory`],
//! [`skills`], [`grader`], [`rollback`]. The fifth bullet below is not a fifth
//! policy: it is the filter [`memory`] applies on their behalf.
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

pub mod grader;
pub mod memory;
pub mod redaction;
pub mod rollback;
pub mod skills;

// The file is `loop.rs` but the module is `evolution_loop`, and this `#[path]`
// attribute is what reconciles the two. `loop` is a strict Rust keyword, so
// `mod loop;` does not parse and `r#loop` is rejected too — raw identifiers are
// only allowed for non-keyword names. A file called `loop.rs` therefore cannot
// declare a module called `loop`.
//
// The file name is a leftover from before the module was renamed. Renaming the
// file to `evolution_loop.rs` would let this attribute go, but that would also
// invalidate doc references to `evolution/loop.rs` in other capabilities
// (`agent/memory/wind-memory/src/lib.rs`, `agent/memory/ARCHITECTURE.md`),
// which this crate does not own. The attribute stays; the reason is recorded
// here so the mismatch does not read as a mistake.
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
