//! Derived projections for a session (G02-07/G02-09).
//!
//! The projection is a *read model*: it accelerates restoration but never
//! replaces the authoritative tables. Applying the same event twice is a no-op,
//! which makes consumers tolerant of at-least-once delivery.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use wind_contracts::EventEnvelope;
use wind_domain::{SessionId, SessionState};

/// Snapshot payload version understood by this runtime.
pub const SNAPSHOT_VERSION: u32 = 1;

/// Serializable derived state stored in a snapshot file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotPayload {
    pub snapshot_version: u32,
    pub schema_version: u32,
    pub session_id: SessionId,
    pub event_cursor: u64,
    pub state: SessionState,
    pub revision: u64,
    pub events_applied: u64,
    pub kinds: BTreeMap<String, u64>,
}

/// In-memory projection rebuilt from authority + events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionProjection {
    pub session_id: SessionId,
    pub state: SessionState,
    pub revision: u64,
    pub last_sequence: u64,
    pub events_applied: u64,
    pub kinds: BTreeMap<String, u64>,
    seen: BTreeSet<u64>,
}

impl SessionProjection {
    pub fn new(session_id: SessionId, state: SessionState, revision: u64) -> Self {
        Self {
            session_id,
            state,
            revision,
            last_sequence: 0,
            events_applied: 0,
            kinds: BTreeMap::new(),
            seen: BTreeSet::new(),
        }
    }

    pub fn from_payload(payload: &SnapshotPayload) -> Self {
        Self {
            session_id: payload.session_id.clone(),
            state: payload.state,
            revision: payload.revision,
            last_sequence: payload.event_cursor,
            events_applied: payload.events_applied,
            kinds: payload.kinds.clone(),
            seen: BTreeSet::new(),
        }
    }

    /// Apply one durable event. Returns `false` when the event was already
    /// applied (duplicate delivery), which callers must treat as a no-op.
    pub fn apply(&mut self, event: &EventEnvelope) -> bool {
        let Some(sequence) = event.sequence else {
            return false;
        };
        if sequence <= self.last_sequence || self.seen.contains(&sequence) {
            return false;
        }
        if let Some(state) = session_state_from_event(event) {
            self.state = state;
        }
        self.seen.insert(sequence);
        self.last_sequence = sequence;
        self.events_applied += 1;
        *self
            .kinds
            .entry(event.kind.as_str().to_string())
            .or_insert(0) += 1;
        true
    }

    pub fn to_payload(&self) -> SnapshotPayload {
        SnapshotPayload {
            snapshot_version: SNAPSHOT_VERSION,
            schema_version: wind_contracts::SCHEMA_VERSION,
            session_id: self.session_id.clone(),
            event_cursor: self.last_sequence,
            state: self.state,
            revision: self.revision,
            events_applied: self.events_applied,
            kinds: self.kinds.clone(),
        }
    }
}

fn session_state_from_event(event: &EventEnvelope) -> Option<SessionState> {
    match event.kind.as_str() {
        "session.created" | "session.forked" => Some(SessionState::Created),
        "session.started" | "session.resumed" => Some(SessionState::Active),
        "session.paused" => Some(SessionState::Paused),
        "session.completed" => Some(SessionState::Completed),
        "session.cancelled" => Some(SessionState::Cancelled),
        "session.failed" => Some(SessionState::Failed),
        _ => None,
    }
}
