//! Session vocabulary owned by the session capability (P07/P13).
//!
//! `SessionState`/`SessionMode`/`SessionCommand`/`session_transition` are
//! declared here (moved from `wind-domain` at P13); turn/task/agent lifecycle
//! vocabulary comes from the agent capability, which owns it. This module is
//! the single import surface inside the capability.

pub mod rows;
pub mod state;
mod view;

pub use state::{session_transition, SessionCommand, SessionMode, SessionState, SessionTransition};
pub use view::{SessionMutation, SessionSummary, SessionView, TurnFixture};
