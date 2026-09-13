//! Tool lifecycle: durable states and the transition contract.
//!
//! Terminal events are only published when a transition actually changed the
//! row ([`TransitionResult::changed`]); the atomic compare-and-set itself is a
//! persistence concern guaranteed by the repository port.

pub mod tool_state;
pub mod transition;

pub use tool_state::{attempt_state_for, ToolAttemptState, ToolOperationState};
pub use transition::TransitionResult;
