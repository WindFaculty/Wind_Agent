//! Pure agent domain vocabulary.
//!
//! Nothing in this folder depends on the execution, completion, termination,
//! verification, recovery or cancellation capabilities. Those layers depend on
//! the domain, never the other way around.

pub mod agent;
pub mod budget;
pub mod loop_policy;
pub mod state;
pub mod turn;
pub mod turn_state;
pub mod verification;
