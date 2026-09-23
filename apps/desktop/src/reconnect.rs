//! Reconnect and resync (WP04).
//!
//! A desktop window can close or crash without cancelling the host task. When
//! it reopens it must not guess: it reads a fresh snapshot, subscribes from the
//! snapshot watermark and validates the host *generation*. A restarted host
//! changes its generation, so a client that reconnects across the restart is
//! told to resnapshot instead of silently mixing two event streams.

use crate::plane::ControlPlaneClient;
use crate::runs::{PollOutcome, RunTracker};
use wind_runtime::control::{ControlClientError, SnapshotView};

/// Bounded batch size for one resync poll.
pub const DEFAULT_RESYNC_BATCH: u64 = 200;

/// The last known snapshot position of a task, including the host generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostCursor {
    pub task_id: String,
    pub generation: u64,
    pub sequence: u64,
}

impl HostCursor {
    pub fn from_snapshot(snapshot: &SnapshotView) -> Self {
        Self {
            task_id: snapshot.watermark.task_id.as_str().to_string(),
            generation: snapshot.watermark.generation,
            sequence: snapshot.watermark.sequence,
        }
    }
}

/// Why a client must reopen the run instead of continuing its event tail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResyncReason {
    /// The host restarted: the old generation's events must not be folded in.
    HostGenerationChanged { expected: u64, actual: u64 },
    /// The client fell behind the retention window.
    CursorExpired,
    /// The host reported events for a different task.
    TaskMismatch,
}

impl ResyncReason {
    pub const fn as_str(&self) -> &'static str {
        match self {
            ResyncReason::HostGenerationChanged { .. } => "host_generation_changed",
            ResyncReason::CursorExpired => "cursor_expired",
            ResyncReason::TaskMismatch => "task_mismatch",
        }
    }
}

/// Result of one reconnect attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResyncOutcome {
    /// The tail was applied against the same host generation.
    Updated {
        generation: u64,
        sequence: u64,
        accepted: u64,
    },
    /// The run must be reopened with a fresh snapshot.
    ResnapshotRequired { reason: ResyncReason },
}

impl ResyncOutcome {
    pub fn needs_resnapshot(&self) -> bool {
        matches!(self, ResyncOutcome::ResnapshotRequired { .. })
    }
}

/// Tracks the host cursor across disconnects.
#[derive(Debug, Default)]
pub struct Reconnector {
    cursor: Option<HostCursor>,
}

impl Reconnector {
    pub fn new() -> Self {
        Self { cursor: None }
    }

    pub fn cursor(&self) -> Option<&HostCursor> {
        self.cursor.as_ref()
    }

    pub fn generation(&self) -> Option<u64> {
        self.cursor.as_ref().map(|cursor| cursor.generation)
    }

    /// Open a run for the first time: validate the host, snapshot the task and
    /// remember the generation/sequence.
    pub fn observe<C: ControlPlaneClient>(
        &mut self,
        client: &mut C,
        task_id: &str,
    ) -> Result<RunTracker, ControlClientError> {
        let health = client.health()?;
        let run = RunTracker::open(client, task_id)?;
        self.cursor = Some(HostCursor {
            task_id: task_id.to_string(),
            generation: health.host_generation,
            sequence: run.watermark(),
        });
        Ok(run)
    }

    /// Reconnect: check the host generation before folding any event, then poll
    /// the tail. A changed generation or an expired cursor demands a resnapshot.
    pub fn resync<C: ControlPlaneClient>(
        &mut self,
        client: &mut C,
        run: &mut RunTracker,
    ) -> Result<ResyncOutcome, ControlClientError> {
        let health = client.health()?;
        if let Some(cursor) = &self.cursor {
            if cursor.generation != health.host_generation {
                return Ok(ResyncOutcome::ResnapshotRequired {
                    reason: ResyncReason::HostGenerationChanged {
                        expected: cursor.generation,
                        actual: health.host_generation,
                    },
                });
            }
        }
        match run.poll(client, DEFAULT_RESYNC_BATCH)? {
            PollOutcome::Applied(accepted) => {
                let sequence = run.watermark();
                if let Some(cursor) = &mut self.cursor {
                    cursor.sequence = sequence;
                    cursor.generation = health.host_generation;
                }
                Ok(ResyncOutcome::Updated {
                    generation: health.host_generation,
                    sequence,
                    accepted,
                })
            }
            PollOutcome::ResnapshotRequired => Ok(ResyncOutcome::ResnapshotRequired {
                reason: ResyncReason::CursorExpired,
            }),
        }
    }

    /// Reopen after a resnapshot requirement: a fresh snapshot rebuilds both the
    /// tracker and the cursor.
    pub fn resnapshot<C: ControlPlaneClient>(
        &mut self,
        client: &mut C,
        task_id: &str,
    ) -> Result<RunTracker, ControlClientError> {
        let run = RunTracker::open(client, task_id)?;
        let generation = client.health()?.host_generation;
        self.cursor = Some(HostCursor {
            task_id: task_id.to_string(),
            generation,
            sequence: run.watermark(),
        });
        Ok(run)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakePlane;

    #[test]
    fn observe_records_the_host_generation_and_watermark() {
        let mut plane = FakePlane {
            generation: 7,
            next_sequence: 4,
            ..FakePlane::default()
        };
        let mut reconnector = Reconnector::new();
        let run = reconnector.observe(&mut plane, "ses_fake_1").unwrap();
        let cursor = reconnector.cursor().unwrap();
        assert_eq!(cursor.generation, 7);
        assert_eq!(cursor.sequence, 4);
        assert_eq!(run.task().task_id, "ses_fake_1");
    }

    #[test]
    fn a_changed_host_generation_requires_a_resnapshot() {
        let mut first = FakePlane {
            generation: 1,
            ..FakePlane::default()
        };
        let mut reconnector = Reconnector::new();
        let mut run = reconnector.observe(&mut first, "ses_fake_1").unwrap();

        let mut restarted = FakePlane {
            generation: 2,
            ..FakePlane::default()
        };
        let outcome = reconnector.resync(&mut restarted, &mut run).unwrap();
        assert!(outcome.needs_resnapshot());
        assert_eq!(
            outcome,
            ResyncOutcome::ResnapshotRequired {
                reason: ResyncReason::HostGenerationChanged {
                    expected: 1,
                    actual: 2
                }
            }
        );

        // A resnapshot reopens cleanly on the new generation.
        let reopened = reconnector
            .resnapshot(&mut restarted, "ses_fake_1")
            .unwrap();
        assert_eq!(reconnector.generation(), Some(2));
        assert_eq!(reopened.task().state, "ACTIVE");
    }

    #[test]
    fn an_unchanged_host_applies_the_tail() {
        let mut plane = FakePlane {
            generation: 3,
            ..FakePlane::default()
        };
        let mut reconnector = Reconnector::new();
        let mut run = reconnector.observe(&mut plane, "ses_fake_1").unwrap();
        let outcome = reconnector.resync(&mut plane, &mut run).unwrap();
        assert!(!outcome.needs_resnapshot());
    }
}
