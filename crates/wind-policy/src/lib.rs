//! P09 compatibility bridge for `wind-policy`.
//!
//! The deterministic policy engine moved to `core/security/wind-security`
//! (`wind_security::policy`). This crate only re-exports the old surface so
//! existing callers keep compiling; it is removed at P13.

/// Compatibility module path (`wind_policy::config`).
pub mod config {
    pub use wind_security::policy::{tool_pattern_matches, PolicyConfig, PolicyRule};
}

/// Compatibility module path (`wind_policy::engine`).
pub mod engine {
    pub use wind_security::policy::PolicyEngine;
}

/// Compatibility module path (`wind_policy::error`).
pub mod error {
    pub use wind_security::policy::PolicyError;
}

pub use wind_security::policy::{PolicyConfig, PolicyEngine, PolicyError, PolicyRule};

pub use wind_security::{MatchedRule, PolicyDecision, PolicyInput, PolicyOutcome, POLICY_VERSION};
