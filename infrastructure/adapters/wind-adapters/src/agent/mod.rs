//! Concrete adapters implementing the `wind-agent` ports over storage,
//! gateway, context and event infrastructure (moved from `wind-agent-runtime`
//! at P13).

pub mod caller_tx;
pub mod context;
pub mod context_measurement;
pub mod events;
pub mod model;
pub mod planner;
pub mod repository;
pub mod sessions;
pub mod verification_targets;
pub mod working_set;

use wind_agent::SessionRunState;
use wind_session::SessionState;

/// Map the durable session state onto the agent-facing gate (P13).
pub(crate) fn session_run_state(state: SessionState) -> SessionRunState {
    match state {
        SessionState::Created => SessionRunState::Created,
        SessionState::Active => SessionRunState::Active,
        SessionState::Paused => SessionRunState::Paused,
        SessionState::Completed => SessionRunState::Completed,
        SessionState::Cancelled => SessionRunState::Cancelled,
        SessionState::Failed => SessionRunState::Failed,
    }
}
