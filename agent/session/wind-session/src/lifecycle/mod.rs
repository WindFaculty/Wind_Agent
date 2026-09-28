//! Session lifecycle orchestration (G02-04/G02-05, P07/P13).
//!
//! Every mutation is executed inside the caller's unit of work together with
//! its durable event. The service decides transitions; the [`SessionStore`]
//! port persists them and [`SessionEventLog`] appends the events.

mod command;
mod create;
mod fixture;
mod fork;
mod hold;
mod query;
#[cfg(test)]
mod tests;

use crate::domain::{SessionMutation, SessionState};
use crate::error::SessionError;
use crate::ports::{SessionEventLog, SessionStore};
use serde_json::{Map, Value};
use std::sync::Arc;
use wind_kernel::{Clock, CorrelationId, IdSource, SessionId, Timestamp};
use wind_platform::database::{crash_if, FaultPoint, Storage, WriteTx};

/// Session lifecycle service.
#[derive(Clone)]
pub struct SessionService {
    pub(crate) storage: Arc<Storage>,
    pub(crate) ids: Arc<dyn IdSource>,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) events: Arc<dyn SessionEventLog>,
    pub(crate) store: Arc<dyn SessionStore>,
}

impl SessionService {
    pub fn new(
        storage: Arc<Storage>,
        ids: Arc<dyn IdSource>,
        clock: Arc<dyn Clock>,
        events: Arc<dyn SessionEventLog>,
        store: Arc<dyn SessionStore>,
    ) -> Self {
        Self {
            storage,
            ids,
            clock,
            events,
            store,
        }
    }

    /// The ONE place a session mutation becomes durable.
    ///
    /// Every lifecycle entry point — `create_session`, `fork_session`,
    /// `apply_command` — writes its authoritative row first, then calls this to
    /// cross the crash boundary and append exactly one event inside the caller's
    /// unit of work. The ordering is the invariant: row written, then
    /// `crash_if`, then the event, all before the caller's COMMIT.
    ///
    /// A crash between the row write and the event append therefore leaves a row
    /// with no event, never an event with no row. The row is authority and
    /// survives; the log-derived projection is one event behind it, which is what
    /// `SessionRecoveryReport::projection_state_mismatches` reports.
    ///
    /// `outcome` carries values already read back from the store, never
    /// arithmetic guesses at what the store did.
    pub(crate) fn commit_mutation(
        &self,
        tx: &WriteTx<'_>,
        outcome: MutationOutcome,
        event_kind: &str,
        payload: Map<String, Value>,
        correlation_id: &CorrelationId,
    ) -> Result<SessionMutation, SessionError> {
        crash_if(FaultPoint::AfterMutation);
        let event = self.events.append(
            tx,
            self.events
                .draft(event_kind, &outcome.session_id, correlation_id, payload)?,
        )?;
        Ok(SessionMutation {
            session_id: outcome.session_id,
            state: outcome.state,
            revision: outcome.revision,
            archived_at: outcome.archived_at,
            event,
        })
    }
}

/// Post-write state of a session row, as the store reported it.
pub(crate) struct MutationOutcome {
    pub session_id: SessionId,
    pub state: SessionState,
    pub revision: u64,
    pub archived_at: Option<Timestamp>,
}

/// Build an event payload map from ordered entries.
pub(crate) fn payload<const N: usize>(entries: [(&str, Value); N]) -> Map<String, Value> {
    let mut map = Map::new();
    for (key, value) in entries {
        map.insert(key.to_string(), value);
    }
    map
}
