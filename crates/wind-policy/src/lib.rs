//! Deterministic tool policy engine (G04-08).
//!
//! The engine decides ALLOW / ASK / DENY *before* any executor sees the
//! operation. It depends on nothing but contracts and domain vocabulary: it
//! cannot execute, cannot import the executor and cannot grant authority.

pub mod config;
pub mod engine;
pub mod error;

pub use config::{PolicyConfig, PolicyRule};
pub use engine::PolicyEngine;
pub use error::PolicyError;

pub use wind_contracts::policy::{
    MatchedRule, PolicyDecision, PolicyInput, PolicyOutcome, POLICY_VERSION,
};
