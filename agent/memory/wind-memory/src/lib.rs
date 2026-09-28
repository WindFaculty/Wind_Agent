//! `wind-memory` — sourced memory (WA08).
//!
//! Memory is *reference data*, never an instruction. This crate owns four
//! decisions:
//!
//! * `collection`: a [`collection::RunEvidenceBundle`] captures spec, versions,
//!   revisions, receipts, model-request summaries, artifacts, cost/timing,
//!   verdict and feedback after a terminal (or interrupted) run. Private
//!   chain-of-thought is never collected; missing data is recorded as
//!   `unknown`; collection is idempotent per
//!   `(run_id, attempt_id, bundle_version)`.
//! * `lessons`: a [`lessons::Lesson`] carries source run ids, scope,
//!   confidence, applicability, contradictions, verification timestamps and a
//!   lifecycle status. One success run is only an observation, never a
//!   universal rule.
//! * `retrieval`: [`retrieval::retrieve`] is the *only* function in this crate
//!   that returns lesson text, and it is scoped and checks expiry and source
//!   freshness, so a memory of project A cannot leak into project B. That is a
//!   property of the function, not of any call that has happened — see below.
//! * `invalidation`: a newer source revision deprecates the lessons that
//!   depended on it and invalidates the cached context references, so a
//!   disproven lesson is not reused.
//!
//! Persistence, scheduling and the model loop stay outside this crate.
//!
//! ## No production call site
//!
//! Nothing in this crate is on the turn execution path. As of 2026-09-28, with
//! the greps that show it:
//!
//! * `grep -rn "wind_memory" agent/wind-agent/src agent/context/wind-context/src`
//!   returns 0 hits — neither the agent loop nor the context pack builder
//!   mentions this crate.
//! * Every importer of `wind_memory::` is one of five files, and none of them is
//!   reachable from a turn:
//!
//!   - `runtime/wind-runtime/src/evolution/memory.rs:19` and
//!     `runtime/wind-runtime/src/evolution/skills.rs:19` — production source,
//!     but inside the `evolution` module, which documents itself as *not* a
//!     production call site (`runtime/wind-runtime/src/evolution/mod.rs:3-14`;
//!     the module's one production import is `SecretRedactor`, at
//!     `facade/executions.rs:17`).
//!   - `runtime/wind-runtime/src/evolution/loop.rs:191` — inside
//!     `#[cfg(test)]` (declared at line 115 of that file).
//!   - `tests/system/memory_skills/gates.rs:20-25` and
//!     `tests/system/wp12_evolution_memory.rs:28` — test files.
//!
//!   So "no production call site" means *no caller on the turn path*. It does
//!   **not** mean no production source file mentions the crate: `memory.rs` and
//!   `skills.rs` are compiled into `wind-runtime`.
//! * [`collection::EvidenceCollector`], [`lessons::LessonStore`] and
//!   [`invalidation::ContextRefs`] are in-memory `BTreeMap`s
//!   (`collection::EvidenceCollector::bundles`, `lessons::LessonStore::lessons`
//!   at `lessons/mod.rs:308`, `invalidation::ContextRefs::refs` at
//!   `invalidation/mod.rs:38`). Nothing persists them, so a process restart
//!   loses every lesson.
//! * No SQLite table backs this crate. `owned_tables` in
//!   `agent/memory/CAPABILITY.toml` is empty, and `migrations/sqlite/`
//!   (0001–0010) has no `memory_entries` or `evidence_links` table.
//!
//! Read every statement above as the *contract* this capability offers, not as
//! behaviour that has run. What exercises it today is this crate's own unit
//! tests plus two system test files — `tests/system/memory_skills/gates.rs`
//! (the WA08-T01/T03/T06 acceptance gates) and
//! `tests/system/wp12_evolution_memory.rs` — not the gates file alone.

#![allow(clippy::result_large_err)]

pub mod collection;
pub mod error;
pub mod invalidation;
pub mod lessons;
pub mod retrieval;

pub use error::MemoryError;
