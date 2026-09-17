//! Durable event-log port for the session capability (P13).
//!
//! The adapter implements this over `EventStore` (append inside the caller's
//! transaction, per-session monotonic sequence, cursor replay). The capability
//! only sees drafts, pointers and envelopes.

use crate::error::SessionError;
use serde_json::{Map, Value};
use wind_kernel::{CorrelationId, SessionId};
use wind_platform::database::WriteTx;
use wind_platform::messaging::EventPointer;
use wind_protocol::{EventDraft, EventEnvelope};

pub trait SessionEventLog: Send + Sync {
    /// Build a draft stamped with the current time; the kind is validated.
    fn draft(
        &self,
        kind: &str,
        session_id: &SessionId,
        correlation_id: &CorrelationId,
        payload: Map<String, Value>,
    ) -> Result<EventDraft, SessionError>;

    /// Append one durable event, allocating the next session sequence inside
    /// the caller's transaction.
    fn append(&self, tx: &WriteTx<'_>, draft: EventDraft) -> Result<EventPointer, SessionError>;

    /// Read events strictly after `after_sequence`, bounded by `limit`.
    fn read_after(
        &self,
        session_id: &SessionId,
        after_sequence: u64,
        limit: u64,
    ) -> Result<Vec<EventEnvelope>, SessionError>;

    fn last_sequence(&self, session_id: &SessionId) -> Result<u64, SessionError>;

    fn event_count(&self, session_id: &SessionId) -> Result<u64, SessionError>;
}
