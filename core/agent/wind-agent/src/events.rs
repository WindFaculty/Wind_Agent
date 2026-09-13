//! Event vocabulary owned by the agent capability.
//!
//! The agent composes durable event specs (kind + payload) but never touches
//! the event store: the repository port appends them in the same transaction
//! as the state mutation and returns the committed [`EventPointer`].

use serde_json::{Map, Value};
use wind_domain::{EventId, SessionId};

/// A durable event the agent wants appended atomically with its state change.
#[derive(Debug, Clone, PartialEq)]
pub struct EventSpec {
    pub kind: String,
    pub payload: Map<String, Value>,
}

impl EventSpec {
    pub fn new(kind: impl Into<String>, payload: Map<String, Value>) -> Self {
        Self {
            kind: kind.into(),
            payload,
        }
    }
}

/// Lightweight reference to a committed event returned by the event port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventPointer {
    pub event_id: EventId,
    pub session_id: SessionId,
    pub sequence: u64,
}

/// Event payload map built from ordered key/value pairs.
pub(crate) fn payload<const N: usize>(entries: [(&str, Value); N]) -> Map<String, Value> {
    let mut map = Map::new();
    for (key, value) in entries {
        map.insert(key.to_string(), value);
    }
    map
}
