//! Session vocabulary owned by the session capability (P07).
//!
//! The lifecycle state definitions are still declared in `wind-domain`; P11
//! classifies their final owner. Until then this module is the single import
//! surface inside the capability, so call sites never reach across
//! capabilities for session state or transition rules.

mod view;

pub use view::{SessionMutation, SessionSummary, SessionView, TurnFixture};
pub use wind_domain::{
    session_transition, SessionCommand, SessionMode, SessionState, SessionTransition,
};
