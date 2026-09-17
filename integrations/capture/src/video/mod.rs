//! Bounded video frame queue and drop policy (WA06.P2.T2).
//!
//! The queue between capture and encode is fixed-capacity. When the encoder
//! falls behind, the configured policy decides what happens and the drop is
//! counted — memory can never grow without bound and the drop count is part of
//! the recording receipt.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

/// One captured frame. Only timestamps and identity; pixel data never lives in
/// this contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Frame {
    pub sequence: u64,
    pub timestamp_ms: u64,
    pub keyframe: bool,
}

impl Frame {
    pub fn new(sequence: u64, timestamp_ms: u64, keyframe: bool) -> Self {
        Self {
            sequence,
            timestamp_ms,
            keyframe,
        }
    }
}

/// What happens when the queue is full.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DropPolicy {
    /// Evict the oldest queued frame and accept the new one.
    DropOldest,
    /// Reject the new frame, keeping the queued ones.
    DropNewest,
    /// Signal the overflow to the caller instead of dropping silently.
    FailFast,
}

/// The result of one push attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushOutcome {
    Queued,
    DroppedOldest { sequence: u64 },
    Rejected { sequence: u64 },
}

impl PushOutcome {
    pub fn was_dropped(self) -> bool {
        matches!(
            self,
            PushOutcome::DroppedOldest { .. } | PushOutcome::Rejected { .. }
        )
    }
}

/// A fixed-capacity frame queue with an explicit drop policy.
#[derive(Debug, Clone)]
pub struct FrameQueue {
    frames: VecDeque<Frame>,
    capacity: usize,
    policy: DropPolicy,
    pushed: u64,
    dropped: u64,
    peak_len: usize,
}

impl FrameQueue {
    pub fn new(capacity: usize, policy: DropPolicy) -> Self {
        Self {
            frames: VecDeque::with_capacity(capacity.max(1)),
            capacity: capacity.max(1),
            policy,
            pushed: 0,
            dropped: 0,
            peak_len: 0,
        }
    }

    pub fn push(&mut self, frame: Frame) -> PushOutcome {
        self.pushed += 1;
        if self.frames.len() < self.capacity {
            self.frames.push_back(frame);
            self.peak_len = self.peak_len.max(self.frames.len());
            return PushOutcome::Queued;
        }
        match self.policy {
            DropPolicy::DropOldest => {
                let evicted = self.frames.pop_front();
                self.frames.push_back(frame);
                self.dropped += 1;
                match evicted {
                    Some(old) => PushOutcome::DroppedOldest {
                        sequence: old.sequence,
                    },
                    None => PushOutcome::Queued,
                }
            }
            DropPolicy::DropNewest | DropPolicy::FailFast => {
                self.dropped += 1;
                PushOutcome::Rejected {
                    sequence: frame.sequence,
                }
            }
        }
    }

    pub fn pop(&mut self) -> Option<Frame> {
        self.frames.pop_front()
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn pushed(&self) -> u64 {
        self.pushed
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    pub fn peak_len(&self) -> usize {
        self.peak_len
    }

    pub fn policy(&self) -> DropPolicy {
        self.policy
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_queue_is_bounded_and_counts_drops() {
        let mut queue = FrameQueue::new(4, DropPolicy::DropOldest);
        for sequence in 0..10 {
            queue.push(Frame::new(sequence, sequence * 10, sequence % 3 == 0));
        }
        assert_eq!(queue.len(), 4);
        assert_eq!(queue.dropped(), 6);
        assert!(queue.peak_len() <= 4);
        assert_eq!(queue.pushed(), 10);
    }

    #[test]
    fn drop_newest_keeps_the_existing_frames() {
        let mut queue = FrameQueue::new(2, DropPolicy::DropNewest);
        assert_eq!(queue.push(Frame::new(0, 0, true)), PushOutcome::Queued);
        assert_eq!(queue.push(Frame::new(1, 10, false)), PushOutcome::Queued);
        assert_eq!(
            queue.push(Frame::new(2, 20, false)),
            PushOutcome::Rejected { sequence: 2 }
        );
        assert_eq!(queue.pop().map(|f| f.sequence), Some(0));
    }
}
