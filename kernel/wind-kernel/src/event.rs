//! Capability-neutral metadata shared by event definitions.

use serde::{Deserialize, Serialize};

use crate::identity::{CorrelationId, EventId};
use crate::time::Timestamp;

/// Metadata common to capability-owned events.
///
/// Payload, kind, durability and sequence remain outside the kernel because
/// their semantics belong to the capability or transport that owns the event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventMetadata {
    pub event_id: EventId,
    pub correlation_id: CorrelationId,
    pub occurred_at: Timestamp,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_roundtrips_without_business_payload() {
        let metadata = EventMetadata {
            event_id: EventId::new("evt_kernel").unwrap(),
            correlation_id: CorrelationId::new("corr_kernel").unwrap(),
            occurred_at: Timestamp::from_unix_seconds(1_800_000_000).unwrap(),
        };
        let raw = serde_json::to_string(&metadata).unwrap();
        assert_eq!(
            serde_json::from_str::<EventMetadata>(&raw).unwrap(),
            metadata
        );
    }
}
