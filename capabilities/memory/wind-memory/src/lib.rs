//! `wind-memory` — sourced memory (WA08).
//!
//! Memory is *reference data*, never an instruction. This crate owns four
//! decisions:
//!
//! * `collection`: a [`collection::RunEvidenceBundle`] captures spec, versions,
//!   revisions, receipts, model-request summaries, artifacts, cost/timing,
//!   verdict and feedback after a terminal (or interrupted) run. Private
//!   chain-of-thought is never collected; missing data is recorded as
//!   `unknown`; collection is idempotent per `(run_id, bundle_version)`.
//! * `lessons`: a [`lessons::Lesson`] carries source run ids, scope,
//!   confidence, applicability, contradictions, verification timestamps and a
//!   lifecycle status. One success run is only an observation, never a
//!   universal rule.
//! * `retrieval`: [`retrieval::retrieve`] is scoped and checks expiry and
//!   source freshness before a lesson may enter context, so a memory of project
//!   A cannot leak into project B.
//! * `invalidation`: a newer source revision deprecates the lessons that
//!   depended on it and invalidates the cached context references, so a
//!   disproven lesson is not reused.
//!
//! Persistence, scheduling and the model loop stay outside this crate.

#![allow(clippy::result_large_err)]

pub mod collection;
pub mod error;
pub mod invalidation;
pub mod lessons;
pub mod retrieval;

pub use error::MemoryError;
