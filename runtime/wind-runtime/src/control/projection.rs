//! Snapshot watermark + event-tail projection (WA03.P1.T4/P3.T2).
//!
//! A client reads a snapshot at a [`SnapshotWatermark`] and then applies
//! [`EventTail`] batches starting exactly at that sequence. The projection:
//!
//! * rejects events for another task or another host generation (a restart
//!   forces a resnapshot);
//! * rejects `cursor_expired` tails instead of silently skipping transitions;
//! * deduplicates by `(generation, sequence)`, so an at-least-once tail never
//!   double-applies a transition;
//! * detects a gap and demands a resnapshot rather than pretending it replayed
//!   everything.

use crate::control::contract::TaskView;
use std::collections::BTreeSet;
use wind_kernel::SessionId;
use wind_protocol::control::{EventTail, SnapshotWatermark};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProjectionError {
    #[error("tail is for task {found} but the projection is for {expected}")]
    TaskMismatch { expected: String, found: String },
    #[error("host generation changed from {expected} to {found}; resnapshot required")]
    GenerationChanged { expected: u64, found: u64 },
    #[error("event cursor expired; resnapshot required")]
    CursorExpired,
    #[error("event sequence gap: expected {expected}, next available is {found}")]
    Gap { expected: u64, found: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedBatch {
    pub accepted: u64,
    pub duplicates: u64,
    pub watermark: u64,
}

/// Deterministic view of one task built from a snapshot + tail batches.
#[derive(Debug, Clone)]
pub struct ControlProjection {
    task_id: SessionId,
    generation: u64,
    watermark: u64,
    task: Option<TaskView>,
    applied: BTreeSet<u64>,
}

impl ControlProjection {
    /// Start from a snapshot watermark; `task` is the snapshot's authoritative
    /// view when the client already received it.
    pub fn from_snapshot(watermark: &SnapshotWatermark, task: Option<TaskView>) -> Self {
        Self {
            task_id: watermark.task_id.clone(),
            generation: watermark.generation,
            watermark: watermark.sequence,
            task,
            applied: BTreeSet::new(),
        }
    }

    pub fn task_id(&self) -> &SessionId {
        &self.task_id
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn watermark(&self) -> u64 {
        self.watermark
    }

    pub fn task(&self) -> Option<&TaskView> {
        self.task.as_ref()
    }

    /// Apply one bounded tail batch. On a gap/generation change/cursor expiry
    /// the caller must resnapshot; the projection is not advanced.
    pub fn apply(&mut self, tail: &EventTail) -> Result<AppliedBatch, ProjectionError> {
        if tail.watermark.task_id != self.task_id {
            return Err(ProjectionError::TaskMismatch {
                expected: self.task_id.to_string(),
                found: tail.watermark.task_id.to_string(),
            });
        }
        if tail.watermark.generation != self.generation {
            return Err(ProjectionError::GenerationChanged {
                expected: self.generation,
                found: tail.watermark.generation,
            });
        }
        if tail.cursor_expired {
            return Err(ProjectionError::CursorExpired);
        }

        let mut accepted = 0u64;
        let mut duplicates = 0u64;
        for event in &tail.events {
            if event.sequence <= self.watermark || self.applied.contains(&event.sequence) {
                duplicates += 1;
                continue;
            }
            self.applied.insert(event.sequence);
            accepted += 1;
        }

        // Advance only across the contiguous prefix; anything left is a gap.
        while self.applied.contains(&(self.watermark + 1)) {
            self.applied.remove(&(self.watermark + 1));
            self.watermark += 1;
        }
        if let Some(gap) = self.applied.iter().next().copied() {
            return Err(ProjectionError::Gap {
                expected: self.watermark + 1,
                found: gap,
            });
        }
        Ok(AppliedBatch {
            accepted,
            duplicates,
            watermark: self.watermark,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Map;
    use wind_kernel::{CorrelationId, EventId, Timestamp};
    use wind_protocol::control::ControlEvent;
    use wind_protocol::{Durability, EventEnvelope, EventKind, SchemaVersion};

    fn session() -> SessionId {
        SessionId::new("ses_projection").unwrap()
    }

    fn event(sequence: u64) -> ControlEvent {
        ControlEvent {
            task_id: session(),
            sequence,
            event: EventEnvelope {
                event_id: EventId::new(format!("evt_{sequence:026}")).unwrap(),
                kind: EventKind::new("session.started").unwrap(),
                schema_version: SchemaVersion::CURRENT,
                session_id: Some(session()),
                sequence: Some(sequence),
                occurred_at: Timestamp::now_utc(),
                correlation_id: CorrelationId::new("corr_projection").unwrap(),
                causation_id: None,
                durability: Some(Durability::Durable),
                payload: Map::new(),
            },
        }
    }

    fn tail(generation: u64, sequence: u64, events: &[u64]) -> EventTail {
        EventTail {
            watermark: SnapshotWatermark {
                task_id: session(),
                sequence,
                generation,
            },
            events: events.iter().copied().map(event).collect(),
            has_more: false,
            cursor_expired: false,
        }
    }

    #[test]
    fn applies_new_events_without_loss_or_duplication() {
        let watermark = SnapshotWatermark {
            task_id: session(),
            sequence: 5,
            generation: 1,
        };
        let mut projection = ControlProjection::from_snapshot(&watermark, None);
        let applied = projection.apply(&tail(1, 8, &[6, 7, 8])).unwrap();
        assert_eq!(applied.accepted, 3);
        assert_eq!(applied.watermark, 8);

        // An at-least-once duplicate delivery changes nothing.
        let replay = projection.apply(&tail(1, 8, &[7, 8])).unwrap();
        assert_eq!(replay.accepted, 0);
        assert_eq!(replay.duplicates, 2);
        assert_eq!(replay.watermark, 8);
    }

    #[test]
    fn generation_change_and_expired_cursor_require_resnapshot() {
        let watermark = SnapshotWatermark {
            task_id: session(),
            sequence: 2,
            generation: 1,
        };
        let mut projection = ControlProjection::from_snapshot(&watermark, None);
        assert!(matches!(
            projection.apply(&tail(2, 3, &[3])),
            Err(ProjectionError::GenerationChanged { .. })
        ));

        let mut expired = tail(1, 2, &[]);
        expired.cursor_expired = true;
        assert_eq!(
            projection.apply(&expired),
            Err(ProjectionError::CursorExpired)
        );
    }

    #[test]
    fn a_gap_is_detected_not_papered_over() {
        let watermark = SnapshotWatermark {
            task_id: session(),
            sequence: 3,
            generation: 1,
        };
        let mut projection = ControlProjection::from_snapshot(&watermark, None);
        // Sequence 4 is missing; the batch jumps to 5.
        assert_eq!(
            projection.apply(&tail(1, 5, &[5])),
            Err(ProjectionError::Gap {
                expected: 4,
                found: 5
            })
        );
    }
}
