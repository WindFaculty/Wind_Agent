//! `wind-evolution` — controlled self-evolution in a beta zone (WA09).
//!
//! The evolution capability owns four decisions and nothing that enforces them:
//!
//! * [`candidates`]: an immutable, digest-addressed [`candidates::CandidateBundle`]
//!   and its lifecycle `Draft -> Built -> ContractPassed -> Evaluating ->
//!   BetaReady -> BetaActive -> UserAccepted -> Stable` (or `Rejected`). A
//!   digest change invalidates prior evidence;
//! * [`experiments`]: a hypothesis measured against a baseline under identical
//!   task set/model/config/budget/environment, with a budget that settles once;
//! * [`activation`]: health-checked beta activation with crash-loop detection
//!   and automatic rollback to the last-good release; running work keeps its
//!   pinned release (no hot patch);
//! * [`proposals`]: capability gaps, runtime fixes and integration candidates
//!   raised as structured evidence rather than fabricated workarounds.
//!
//! The OS boundary, credential broker and promotion authority are *not* here:
//! isolation lives in `wind-platform`, promotion in `wind-supervisor` and the
//! independent verdict in `wind-evaluation`. A candidate can write none of them.

#![allow(clippy::result_large_err)]

pub mod activation;
pub mod candidates;
pub mod digest;
pub mod error;
pub mod experiments;
pub mod proposals;

pub use candidates::{
    BuildOutcome, CandidateBundle, CandidateEvent, CandidateManifest, CandidateState,
    ContractReport, EvaluationPass, EvidenceRef,
};
pub use error::EvolutionError;
