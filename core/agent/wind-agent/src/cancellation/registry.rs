//! In-process cancellation registry: one live token per running turn.

use crate::facade::AgentRuntime;
use wind_contracts::model::CancelToken;
use wind_domain::TurnId;

/// A turn whose model request is currently in flight in this process.
pub(crate) struct ActiveTurn {
    pub(crate) token: CancelToken,
}

/// Marker guard that removes a cancellation token when a run ends.
pub(crate) struct CancelRegistration<'a> {
    pub(crate) runtime: &'a AgentRuntime,
    pub(crate) key: String,
}

impl Drop for CancelRegistration<'_> {
    fn drop(&mut self) {
        if let Ok(mut registry) = self.runtime.cancellations.lock() {
            registry.remove(&self.key);
        }
    }
}

impl AgentRuntime {
    /// Request cancellation of an in-flight turn. Returns `false` when no
    /// runner owns the turn in this process (use the durable command path).
    pub fn signal_cancel(&self, turn_id: &TurnId) -> bool {
        if let Ok(registry) = self.cancellations.lock() {
            if let Some(active) = registry.get(turn_id.as_str()) {
                active.token.cancel();
                return true;
            }
        }
        false
    }

    pub fn is_running(&self, turn_id: &TurnId) -> bool {
        self.cancellations
            .lock()
            .map(|registry| registry.contains_key(turn_id.as_str()))
            .unwrap_or(false)
    }
}
