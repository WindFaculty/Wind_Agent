//! Announces what changed in the orchestration tables.
//!
//! After an orchestration mutation commits, the caller runs
//! [`flush_orch_updates`], which empties the [`Outbox`] into events.

use std::sync::Arc;

use windagent_orchestration::outbox::Outbox;

use crate::orchestration::Orchestrator;
use windagent_host_base::work::{StoreResult, WorkStore};

/// The outbox, and a lock so that notifications leave in order.
#[derive(Default)]
pub struct OrchestrationEvents {
    outbox: Outbox,
    flush_lock: tokio::sync::Mutex<()>,
}

impl OrchestrationEvents {
    pub fn startup(store: &WorkStore) -> StoreResult<Self> {
        Ok(Self {
            outbox: Outbox::startup(store)?,
            flush_lock: tokio::sync::Mutex::default(),
        })
    }
}

/// Emits what changed since the last call. Does nothing while nobody listens:
/// the changes wait for the next flush. Best effort: store errors are logged.
pub async fn flush_orch_updates(state: &Arc<Orchestrator>) {
    if !state.events.has_listener() {
        return;
    }
    let events = &state.orchestration_events;
    let _guard = events.flush_lock.lock().await;
    match events.outbox.changes(&state.work) {
        Ok(changes) => {
            for change in changes {
                state.events.emit(change).await;
            }
        }
        Err(error) => eprintln!("windagent-runtime-host: drain orch/update failed: {error}"),
    }
    match events.outbox.logs(&state.work) {
        Ok(lines) => {
            for line in lines {
                state.events.emit(line).await;
            }
        }
        Err(error) => eprintln!("windagent-runtime-host: drain worker logs failed: {error}"),
    }
}
