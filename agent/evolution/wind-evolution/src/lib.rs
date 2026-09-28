//! `wind-evolution` — the evolution **domain model** (WA09).
//!
//! Read this before assuming anything runs. This crate is pure data and pure
//! policy: it has four real dependencies (`wind-kernel`, `serde`, `serde_json`,
//! `sha2`), opens no file, starts no process, has no network, no clock and no
//! async runtime. Nothing here *is* a running beta zone.
//!
//! (`Cargo.toml` also lists `thiserror`, which nothing in `src/` uses —
//! `error.rs` hand-writes `Display` with `std::fmt`. The list above is what
//! the code depends on, not what the manifest declares.)
//!
//! ## Who actually calls this, module by module
//!
//! **No module of this crate has a production caller.** Measured by grepping
//! `wind_evolution::` across the workspace, then following each call chain to
//! its end — the `use` sites below are real, but every chain that reaches them
//! terminates in a test.
//!
//! | module | `use` sites | where the chain ends |
//! |---|---|---|
//! | [`candidates`] | `apps/supervisor/src/releases.rs:9` (top-level), `releases.rs:134,180` (in `#[cfg(test)]`), `runtime/wind-runtime/src/evolution/grader.rs:23` (top-level), `tests/system/promotion/gates.rs:16`, `tests/system/wp12_evolution_memory.rs:24` | the supervisor's only non-test consumer is `ReleaseManifest::from_candidate` (`releases.rs:41`), and its one call site is `releases.rs:207` — inside the `#[cfg(test)] mod tests` that opens at `releases.rs:131`. The `wind-runtime` grader has no production caller of its own (see below) |
//! | [`digest`] | `runtime/wind-runtime/src/evolution/skills.rs:13` (top-level) | `sha256_hex` is called only by `generate_skill_candidate` (`skills.rs:190`), whose only non-test caller is `EvolutionLoop` (`loop.rs:78`) — which itself has none |
//! | [`activation`] | `tests/system/promotion/gates.rs:12` | a test file, and the only consumer anywhere |
//! | [`experiments`] | none outside this crate | its own `#[cfg(test)]` at `experiments.rs:343` |
//! | [`proposals`] | none outside this crate | its own `#[cfg(test)]` at `proposals.rs:150` |
//! | [`error`] | none outside this crate | re-exported at `lib.rs`; used by the sibling modules here |
//!
//! Two traps worth naming, because both read as "production" and are not:
//!
//! 1. **A top-level `use` is not a caller.** `releases.rs:9`, `grader.rs:23`
//!    and `skills.rs:13` sit outside any `#[cfg(test)]`, so these types *are*
//!    compiled into release binaries. That makes the code reachable by a human
//!    with a debugger; it does not make any production path execute.
//! 2. **`runtime/wind-runtime/src/evolution/` has exactly one production
//!    import**, and it is not in this crate: `SecretRedactor`, at
//!    `facade/executions.rs:17`. Its chain does reach production, end to end:
//!    `safe_excerpt` (`executions.rs:466`) -> `verification_evidence_json`
//!    (`:429`) -> `verification_evidence` (`:305`) on the facade. That type
//!    lives in the runtime crate's own `redaction` module, not here. The
//!    grader, the skill staging, the memory loop and the rollback manager sit
//!    in the same directory and are compiled in, but
//!    `tests/system/wp12_evolution_memory.rs` is the only thing that drives
//!    them.
//!
//! So [`experiments`], [`proposals`] and [`activation`] are a **specified but
//! unwired** model: read them as the decision rule that a future caller must
//! implement, not as behaviour that has ever run. That also covers the
//! `wind-runtime` rows above. The crash-loop detector that guards a live
//! process is the supervisor's, not the one here (see
//! [`activation::CrashLoopDetector`] for the exact divergence).
//!
//! Where the policy is *implemented* is
//! `runtime/wind-runtime/src/evolution/`, and beta rollback is
//! `wind-supervisor`'s. Neither is driven by a production path either, per the
//! trace above — so this crate and its two implementors are all specified
//! rather than running. This directory is the domain vocabulary those
//! implementors share — `agent/evolution/` and
//! `runtime/wind-runtime/src/evolution/` are two different things with similar
//! names.
//!
//! ## What the model does enforce
//!
//! * [`candidates`]: a digest-addressed [`candidates::CandidateBundle`] whose
//!   lifecycle `Draft -> Built -> ContractPassed -> Evaluating -> BetaReady ->
//!   BetaActive -> UserAccepted -> Stable` (or `Rejected`). Every
//!   forward-progress edge that needs proof — an isolated [`BuildOutcome`], a
//!   passing [`ContractReport`], a digest-matched [`EvaluationPass`] — is
//!   reachable only through the method that checks that proof, never through
//!   [`candidates::CandidateBundle::transition`]. A digest change invalidates
//!   prior evidence.
//! * [`experiments`]: a hypothesis measured against a baseline, with the
//!   budget reservation enforced and the reported cost unable to contradict the
//!   verdict. An `Inconclusive` verdict always reports zero confidence, so the
//!   two fields can never read as contradicting each other.
//! * [`proposals`]: capability gaps and integration needs raised as structured
//!   evidence rather than a fabricated workaround. A proposal carries no
//!   authority.
//!
//! The OS boundary, credential broker and promotion authority are *not* here:
//! isolation is `wind-platform`, promotion is `wind-supervisor`, the
//! independent verdict is `wind-evaluation`. A candidate can write none of them.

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
