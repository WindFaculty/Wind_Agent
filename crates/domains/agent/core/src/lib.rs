//! MOD-AGENT-001 · Sessions, turns and the agent loop.
//!
//! [`session::Session`] is one conversation; [`loop_`] drives a turn of it. Tools,
//! rules, skills, memory and the event log come in as traits.

pub mod loop_;
pub mod mode_gate;
pub mod report;
pub mod session;
pub mod submit_gate;
pub mod summary;
pub mod tokens;
pub mod turn;

pub use session::{
    CompanyContext, DEFAULT_MAX_STEPS, ModelCallOptions, PreparedSummary, RESUME_NOTE, ReviewEvent,
    SNAPSHOT_PAGE_LIMIT, Session, SessionLoadParams, SessionParams, SnapshotPage,
};
