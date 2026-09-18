//! `wind-skills` — versioned skill packages (WA08).
//!
//! A skill is a *package*, not an authority. This crate owns four decisions:
//!
//! * `manifest`: the [`manifest::SkillManifest`] contract — id/version,
//!   triggers, input/output schemas, required tools, permissions, supported app
//!   versions, dependency hashes, verification, failure modes and resource
//!   limits;
//! * `resolver`: [`resolver::resolve`] rejects a missing tool, an incompatible
//!   version, a hash mismatch, a dependency cycle or an exclusive-tool conflict
//!   and returns an error that carries the dependency path; success yields an
//!   immutable [`resolver::ResolvedSet`] that is pinned in a task/release;
//! * `registry`: [`registry::SkillRegistry`] installs, disables, rolls back and
//!   revokes atomically with an event, and an already-running task keeps its
//!   pinned set unless there is an emergency revoke;
//! * `generation`: [`generation::generate`] drafts a skill from an intent,
//!   checks tool availability, runs positive/negative fixtures and stages the
//!   package. A package that needs generated executable code is staged as
//!   `awaiting-isolated-execution`; it is never run on the host here.
//!
//! A skill never widens an effective grant: new permissions are denied or sent
//! for a user grant, never auto-approved.

#![allow(clippy::result_large_err)]

pub mod error;
pub mod generation;
pub mod manifest;
pub mod registry;
pub mod resolver;

pub use error::SkillError;
