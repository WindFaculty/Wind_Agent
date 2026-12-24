//! What the model gets to read, and what a session has proved so far.
//!
//! - [`window`] builds the messages of a call, projects old results and compacts.
//! - [`prompt`] composes the system prompt.
//! - [`workflow`], [`verification`] and [`review`] derive the checklist, the
//!   evidence and the verdicts from the items of a session.
//! - [`progress`] and [`repeat_guard`] notice a turn that goes nowhere.
//!
//! Everything here is computed from items; nothing keeps state of its own.

pub mod plan;
pub mod probe_match;
pub mod progress;
pub mod prompt;
pub mod repeat_guard;
pub mod review;
pub mod review_marker;
pub mod text_segments;
pub mod untrusted;
pub mod verification;
pub mod window;
pub mod workflow;
