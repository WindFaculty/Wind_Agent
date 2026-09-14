//! Compatibility re-export (P11): policy contracts are owned by
//! `wind-security::policy`.

pub use wind_security::policy::{
    decision_binds, MatchedRule, PolicyDecision, PolicyInput, PolicyOutcome, PolicyRuleSummary,
    POLICY_VERSION,
};
