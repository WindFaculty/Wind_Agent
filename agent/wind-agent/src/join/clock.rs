//! The two clocks a join keeps, and what they say has stopped.
//!
//! Split out of [`super::parent`] because the clock is a value with its own
//! rules and the parent machine is already long enough. It owns exactly three
//! numbers: when the parent started joining, when anything last happened, and
//! the two deadlines.
//!
//! The run clock is measured from a child's **dispatch**, never from a result.
//! Measured from a result it would start counting at the moment the child
//! finally answered, so no child would ever trip it — the clock would be
//! measuring its own irrelevance.
//!
//! The idle clock is measured from the last event of *any* kind, so a result
//! landing anywhere resets it. Without that, one busy child holds a stuck
//! sibling's clock open indefinitely, and the stuck sibling is precisely the
//! one the idle clock exists to catch.

use super::record::KillReason;
use super::spec::JoinTimeouts;
use wind_kernel::TaskId;

/// A child that was dispatched and has not reported yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InFlight {
    pub task: TaskId,
    pub dispatched_at_ms: u64,
}

impl InFlight {
    pub fn new(task: TaskId, dispatched_at_ms: u64) -> Self {
        Self {
            task,
            dispatched_at_ms,
        }
    }
}

/// The join's wall clocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JoinClock {
    started_at_ms: u64,
    last_event_ms: u64,
    timeouts: JoinTimeouts,
}

impl JoinClock {
    pub const fn new(started_at_ms: u64, timeouts: JoinTimeouts) -> Self {
        Self {
            started_at_ms,
            last_event_ms: started_at_ms,
            timeouts,
        }
    }

    pub const fn timeouts(&self) -> JoinTimeouts {
        self.timeouts
    }

    /// How long the parent has been joining.
    pub const fn elapsed_ms(&self, now_ms: u64) -> u64 {
        now_ms.saturating_sub(self.started_at_ms)
    }

    /// When anything at all last happened.
    pub const fn last_event_ms(&self) -> u64 {
        self.last_event_ms
    }

    /// Reset the idle clock. Called on every child event and on every kill.
    pub fn touch(&mut self, now_ms: u64) {
        self.last_event_ms = now_ms;
    }

    /// Children whose deadline has passed, with the clock that fired.
    ///
    /// Run is checked first, so a child that is over both clocks is reported as
    /// the run timeout: that is the more specific claim, and the idle one would
    /// be true of every child in the fan-out.
    pub fn due(&self, in_flight: &[InFlight], now_ms: u64) -> Vec<(TaskId, KillReason)> {
        let mut due = Vec::new();
        for flight in in_flight {
            if let Some(limit) = self.timeouts.run_timeout_ms {
                if now_ms.saturating_sub(flight.dispatched_at_ms) >= limit {
                    due.push((
                        flight.task.clone(),
                        KillReason::RunTimeout { limit_ms: limit },
                    ));
                    continue;
                }
            }
            if let Some(limit) = self.timeouts.idle_timeout_ms {
                if now_ms.saturating_sub(self.last_event_ms) >= limit {
                    due.push((
                        flight.task.clone(),
                        KillReason::IdleTimeout { limit_ms: limit },
                    ));
                }
            }
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: &str) -> TaskId {
        TaskId::new(id).unwrap()
    }

    #[test]
    fn a_child_that_answers_reports_and_another_stall_does_not() {
        // Two children dispatched at 0. One is slow but alive; the other has
        // gone quiet. A single total clock would wait for both and kill neither.
        let clock = JoinClock::new(0, JoinTimeouts::new(Some(10_000), Some(1_000)));
        let in_flight = vec![
            InFlight::new(task("tsk_live"), 0),
            InFlight::new(task("tsk_stuck"), 0),
        ];
        assert!(clock.due(&in_flight, 999).is_empty());
        let due = clock.due(&in_flight, 1_000);
        assert_eq!(due.len(), 2);
        assert!(due
            .iter()
            .all(|(_, reason)| matches!(reason, KillReason::IdleTimeout { limit_ms: 1_000 })));
    }

    #[test]
    fn the_run_clock_is_measured_from_dispatch_not_from_a_result() {
        // Dispatched at 0, still running at 9 999, over budget at 10 000. A
        // clock anchored on the child's result would never reach this.
        let clock = JoinClock::new(0, JoinTimeouts::new(Some(10_000), None));
        let in_flight = vec![InFlight::new(task("tsk_slow"), 0)];
        assert!(clock.due(&in_flight, 9_999).is_empty());
        assert_eq!(
            clock.due(&in_flight, 10_000),
            vec![(
                task("tsk_slow"),
                KillReason::RunTimeout { limit_ms: 10_000 }
            )]
        );
    }

    #[test]
    fn any_child_event_resets_the_idle_clock() {
        let mut clock = JoinClock::new(0, JoinTimeouts::new(None, Some(1_000)));
        let in_flight = vec![InFlight::new(task("tsk_a"), 0)];
        assert!(clock.due(&in_flight, 900).is_empty());
        // A result landed for some other child at 900: the clock restarts, and
        // the still-running child gets a fresh window instead of inheriting the
        // busy sibling's age.
        clock.touch(900);
        assert!(clock.due(&in_flight, 1_800).is_empty());
        assert_eq!(clock.due(&in_flight, 1_900).len(), 1);
    }
}
