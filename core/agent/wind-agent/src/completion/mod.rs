//! Completion semantics: what a completed model response actually carried.
//!
//! Model text never marks a task complete; classification feeds the transition
//! decision and the coding loop's bounded feedback.

pub mod classifier;
pub mod completion_output;
pub mod recovery_nudge;

pub use completion_output::CompletionOutput;
