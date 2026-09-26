//! `EventEnvelope` v1 (protocol-v1 §5). Append-only; `sequence` is monotonic
//! per session and events never contain secrets.

use crate::error::ContractError;
use crate::version::SchemaVersion;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};
use wind_kernel::{CommandId, CorrelationId, EventId, SessionId, Timestamp};

/// Dotted lowercase event kind, e.g. `tool.call.completed`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EventKind(String);

impl EventKind {
    pub fn new(value: impl Into<String>) -> Result<Self, ContractError> {
        let value = value.into();
        if !is_valid_event_kind(&value) {
            return Err(ContractError::InvalidEventKind(value));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn is_valid_event_kind(value: &str) -> bool {
    let mut segments = value.split('.');
    let Some(first) = segments.next() else {
        return false;
    };
    if !is_valid_segment(first) {
        return false;
    }
    let mut count = 1;
    for segment in segments {
        count += 1;
        if !is_valid_segment(segment) {
            return false;
        }
    }
    count >= 2
}

fn is_valid_segment(segment: &str) -> bool {
    let mut chars = segment.chars();
    match chars.next() {
        Some(c) if c.is_ascii_lowercase() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

impl Serialize for EventKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for EventKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::new(raw).map_err(serde::de::Error::custom)
    }
}

impl std::fmt::Display for EventKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Durability {
    Durable,
    Transient,
}

/// Canonical durable/transient event envelope (schema: `event-envelope.schema.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventEnvelope {
    pub event_id: EventId,
    pub kind: EventKind,
    pub schema_version: SchemaVersion,
    pub session_id: Option<SessionId>,
    pub sequence: Option<u64>,
    pub occurred_at: Timestamp,
    pub correlation_id: CorrelationId,
    /// Typed, nên `Deserialize` tự chạy `validate_id` — `Option<String>` trước đây
    /// cho phép mọi chuỗi tùy ý lọt qua envelope. Là `CommandId` vì causation
    /// trỏ về command đã sinh ra event.
    pub causation_id: Option<CommandId>,
    #[serde(default)]
    pub durability: Option<Durability>,
    pub payload: Map<String, Value>,
}

impl EventEnvelope {
    pub fn from_json_str(raw: &str) -> Result<Self, ContractError> {
        let envelope: EventEnvelope = serde_json::from_str(raw)?;
        envelope.validate()?;
        Ok(envelope)
    }

    pub fn to_json_string(&self) -> Result<String, ContractError> {
        Ok(serde_json::to_string(self)?)
    }

    pub fn to_json_string_pretty(&self) -> Result<String, ContractError> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    pub fn validate(&self) -> Result<(), ContractError> {
        if !self.schema_version.is_current() {
            return Err(ContractError::UnsupportedSchemaVersion {
                found: self.schema_version.get(),
                supported: crate::version::CURRENT_SCHEMA_VERSION,
            });
        }
        if let Some(sequence) = self.sequence {
            if sequence < 1 {
                return Err(ContractError::field(
                    "sequence",
                    "must be >= 1 when present",
                ));
            }
        }
        Ok(())
    }
}

/// Pre-commit event draft (P13).
///
/// Built by a capability inside the caller's unit of work and appended through
/// an event-log port. Moved from `wind-event-runtime` so the wire vocabulary
/// (envelope + validity rules) stays in one owner.
#[derive(Debug, Clone, PartialEq)]
pub struct EventDraft {
    pub kind: EventKind,
    pub session_id: SessionId,
    pub correlation_id: CorrelationId,
    pub causation_id: Option<CommandId>,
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

    /// `causation_id` là typed ID nên caller không thể vô tình gán chuỗi bừa —
    /// `CommandId::new` chỉ nhận giá trị đã qua `validate_id`.
    pub fn with_causation(mut self, causation_id: CommandId) -> Self {
        self.causation_id = Some(causation_id);
        self
    }
}
