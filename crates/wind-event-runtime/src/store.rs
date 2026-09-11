//! Append-only durable event store with per-session monotonic sequence.

use crate::error::EventRuntimeError;
use serde_json::{Map, Value};
use std::sync::Arc;
use std::time::Instant;
use wind_contracts::{Clock, Durability, EventEnvelope, EventKind, IdKind, IdSource};
use wind_domain::{CorrelationId, EventId, SchemaVersion, SessionId, Timestamp};
use wind_storage::{EventRepository, EventRow, Storage, WriteTx};

/// Draft event built by application services before the transaction commits.
#[derive(Debug, Clone, PartialEq)]
pub struct EventDraft {
    pub kind: EventKind,
    pub session_id: SessionId,
    pub correlation_id: CorrelationId,
    pub causation_id: Option<String>,
    pub occurred_at: Timestamp,
    pub payload: Map<String, Value>,
}

impl EventDraft {
    pub fn new(kind: EventKind, session_id: SessionId, correlation_id: CorrelationId) -> Self {
        Self {
            kind,
            session_id,
            correlation_id,
            causation_id: None,
            occurred_at: Timestamp::now_utc(),
            payload: Map::new(),
        }
    }

    pub fn with_payload(mut self, payload: Map<String, Value>) -> Self {
        self.payload = payload;
        self
    }

    pub fn with_causation(mut self, causation_id: impl Into<String>) -> Self {
        self.causation_id = Some(causation_id.into());
        self
    }
}

/// Lightweight reference to a committed event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventPointer {
    pub event_id: EventId,
    pub session_id: SessionId,
    pub sequence: u64,
}

/// Durable event service. Must be used inside the caller's unit of work.
#[derive(Clone)]
pub struct EventStore {
    storage: Arc<Storage>,
    ids: Arc<dyn IdSource>,
    clock: Arc<dyn Clock>,
}

impl EventStore {
    pub fn new(storage: Arc<Storage>, ids: Arc<dyn IdSource>, clock: Arc<dyn Clock>) -> Self {
        Self {
            storage,
            ids,
            clock,
        }
    }

    /// Build a draft stamped with the current time.
    pub fn draft(
        &self,
        kind: &str,
        session_id: &SessionId,
        correlation_id: &CorrelationId,
        payload: Map<String, Value>,
    ) -> Result<EventDraft, EventRuntimeError> {
        let kind = EventKind::new(kind).map_err(|error| {
            EventRuntimeError::InvalidEvent(format!("event kind {kind:?}: {error}"))
        })?;
        Ok(EventDraft {
            kind,
            session_id: session_id.clone(),
            correlation_id: correlation_id.clone(),
            causation_id: None,
            occurred_at: self.clock.now(),
            payload,
        })
    }

    /// Append one durable event, allocating the next session sequence inside
    /// the same transaction as the caller's state mutation (ADR-003).
    pub fn append(
        &self,
        tx: &WriteTx<'_>,
        draft: EventDraft,
    ) -> Result<EventPointer, EventRuntimeError> {
        let started = Instant::now();
        let sequence = EventRepository.last_sequence(tx, &draft.session_id)? + 1;
        let event_id = EventId::new(self.ids.next_id(IdKind::Event))
            .map_err(|error| EventRuntimeError::InvalidEvent(error.to_string()))?;
        let row = EventRow {
            event_id: event_id.clone(),
            session_id: draft.session_id.clone(),
            sequence,
            kind: draft.kind.as_str().to_string(),
            schema_version: SchemaVersion::CURRENT.get(),
            correlation_id: draft.correlation_id.clone(),
            causation_id: draft.causation_id.clone(),
            occurred_at: draft.occurred_at,
            durability: "durable".to_string(),
            payload: wind_storage::canonical_json(&Value::Object(draft.payload)),
        };
        EventRepository.insert(tx, &row)?;
        wind_storage::crash_if(wind_storage::FaultPoint::AfterEvent);
        tracing::debug!(
            component = "wind-event-runtime",
            event = "event.appended",
            session_id = %draft.session_id,
            event_sequence = sequence,
            kind = %draft.kind,
            event_append_latency_us = started.elapsed().as_micros() as u64
        );
        Ok(EventPointer {
            event_id,
            session_id: draft.session_id,
            sequence,
        })
    }

    /// Read events strictly after `after_sequence`, bounded by `limit`.
    pub fn read_after(
        &self,
        session_id: &SessionId,
        after_sequence: u64,
        limit: u64,
    ) -> Result<Vec<EventEnvelope>, EventRuntimeError> {
        let limit = limit.clamp(1, 10_000);
        let session = session_id.clone();
        let rows = self
            .storage
            .read(move |conn| EventRepository.read_after(conn, &session, after_sequence, limit))?;
        let count = rows.len() as u64;
        if count > 0 {
            tracing::debug!(
                component = "wind-event-runtime",
                event = "event.replayed",
                session_id = %session_id,
                event_replay_count = count
            );
        }
        rows.into_iter().map(envelope_from_row).collect()
    }

    pub fn last_sequence(&self, session_id: &SessionId) -> Result<u64, EventRuntimeError> {
        let session = session_id.clone();
        self.storage
            .read(move |conn| EventRepository.last_sequence_read(conn, &session))
            .map_err(EventRuntimeError::from)
    }

    pub fn event_count(&self, session_id: &SessionId) -> Result<u64, EventRuntimeError> {
        let session = session_id.clone();
        self.storage
            .read(move |conn| EventRepository.count(conn, &session))
            .map_err(EventRuntimeError::from)
    }
}

fn envelope_from_row(row: EventRow) -> Result<EventEnvelope, EventRuntimeError> {
    let payload: Map<String, Value> = serde_json::from_str(&row.payload).map_err(|error| {
        EventRuntimeError::InvalidEvent(format!("event {} payload: {error}", row.event_id))
    })?;
    let kind = EventKind::new(row.kind.clone())
        .map_err(|error| EventRuntimeError::InvalidEvent(error.to_string()))?;
    let schema_version = SchemaVersion::new(row.schema_version)
        .map_err(|error| EventRuntimeError::InvalidEvent(error.to_string()))?;
    Ok(EventEnvelope {
        event_id: row.event_id,
        kind,
        schema_version,
        session_id: Some(row.session_id),
        sequence: Some(row.sequence),
        occurred_at: row.occurred_at,
        correlation_id: row.correlation_id,
        causation_id: row.causation_id,
        durability: Some(Durability::Durable),
        payload,
    })
}
