//! How the automatic model (`model.auto.get/set`) chooses: pure decisions, no
//! I/O.
//!
//! Check a [`Config`] with [`validate`] before saving it. For each turn, give
//! [`decide`] the [`TurnFacts`] and a test for whether a model can be used now;
//! it returns the models to try, in order, and why.

mod decide;
mod validate;

pub use decide::{Decision, TurnFacts, decide};
pub use validate::{MAX_RULES, MAX_TIER_MODELS, Problem, validate};
pub use windagent_gateway_api::{CallerKind, Cause, Strength};

pub use windagent_gateway_api::auto_config::*;
