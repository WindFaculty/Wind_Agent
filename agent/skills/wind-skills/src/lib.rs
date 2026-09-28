//! `wind-skills` — versioned skill packages (WA08).
//!
//! A skill is a *package*, not an authority.
//!
//! **Read the "Wiring status" section at the bottom before assuming any of the
//! below runs.** None of it is on the turn execution path: no skill is loaded
//! into a turn's model context, and the whole crate has no production call
//! site. The list here is the *contract*, not observed behaviour.
//!
//! This crate owns four decisions:
//!
//! * `manifest`: the [`manifest::SkillManifest`] contract — id/version,
//!   triggers, input/output schemas, required tools, permissions, supported app
//!   versions, dependency hashes, verification, failure modes and resource
//!   limits;
//! * `resolver`: [`resolver::resolve`] rejects a missing tool, an incompatible
//!   version, a hash mismatch, a dependency cycle or an exclusive-tool conflict
//!   and returns an error that carries the dependency path; success yields an
//!   immutable [`resolver::ResolvedSet`];
//! * `registry`: [`registry::SkillRegistry`] installs, disables, rolls back and
//!   revokes atomically with an event, and
//!   [`registry::SkillRegistry::effective_pins`] drops a revoked pin while
//!   keeping the rest. A revoke is terminal: no other transition undoes it;
//! * `generation`: [`generation::generate`] drafts a skill from an intent,
//!   checks tool availability, runs positive/negative fixtures and stages the
//!   package. A package that needs generated executable code is staged as
//!   [`generation::StagingStatus::AwaitingIsolatedExecution`] (wire value
//!   `"AWAITING_ISOLATED_EXECUTION"`); it is never run on the host here.
//!
//! A skill never widens an effective grant: new permissions are denied or sent
//! for a user grant, never auto-approved. The registry enforces this at the
//! install boundary — [`registry::SkillRegistry::install`] carries no grant
//! evidence and therefore refuses any manifest that declares a permission;
//! [`registry::SkillRegistry::install_granted`] takes the caller's grant set
//! and checks every declared permission against it.
//!
//! # Wiring status — read before assuming any of this runs
//!
//! This crate has **no production call site**. It is a contract exercised by
//! tests, not a stage of the running system. Verified by grep on 2026-09-28:
//!
//! * `grep -ri skill agent/wind-agent/src/ agent/context/wind-context/src/`
//!   returns 0 hits across 117 `.rs` files. The turn execution path never loads,
//!   resolves or advertises a skill.
//! * The only non-test consumer in the workspace is
//!   `wind-runtime/src/evolution/skills.rs`, which uses only
//!   `wind_skills::manifest::*` to *derive a candidate manifest* from a
//!   successful trajectory. It never constructs a [`registry::SkillRegistry`]
//!   and never calls [`resolver::resolve`].
//! * Nothing pins a [`resolver::ResolvedSet`]. `TaskView`
//!   (`runtime/wind-runtime/src/control/contract.rs:58`) and `ReleaseManifest`
//!   (`apps/supervisor/src/releases.rs:27`) have no skill field at all. The
//!   only carrier is `CandidateManifest.skill_pins: Vec<String>`
//!   (`agent/evolution/wind-evolution/src/candidates.rs:147`), and it is
//!   validated for emptiness only (`candidates.rs:197-204`) — the
//!   `id@version#digest` string is never parsed or checked against a
//!   [`resolver::ResolvedSet`]. It is empty outside tests.
//! * The registry is in-memory. No `migrations/sqlite/*.sql` creates a skill
//!   table, so every install/rollback/revoke is lost when the process exits.
//! * [`manifest::SkillManifest`] has no instruction or prompt field, so
//!   "putting a skill into the model context" is not currently expressible.
//!
//! Reading this module tells you the *intended* design. It does not tell you
//! what the product does today.

#![allow(clippy::result_large_err)]

pub mod error;
pub mod generation;
pub mod manifest;
pub mod registry;
pub mod resolver;

pub use error::SkillError;
