//! The stall counter, with decay (mechanism 6).
//!
//! Magentic-One's ledger tracks `n`: `n += 1` when no progress is being made or
//! the agent is in a loop, and `n = max(0, n - 1)` otherwise. The decay is the
//! whole point. A monotonic counter permanently poisons a long-running parent
//! after one bad turn — the parent does ten thousand good turns afterwards and
//! is still one turn away from a threshold nobody can explain. A counter that
//! forgets is a counter that measures the *current* situation.
//!
//! Reaching the threshold is a **replan or escalate**, never a failure. A
//! parent that gave up because it was going in circles has not learned that the
//! task is impossible; it has learned that its plan is not working, and the
//! correct response to that is a different plan or a human.

use crate::domain::state::TaskState;

/// Turns without progress that trip a replan. Magentic-One's default.
pub const DEFAULT_STALL_LIMIT: u32 = 3;

/// What one turn of the parent told us.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StallTurn {
    /// The turn moved something forward.
    Progress,
    /// The turn returned without moving anything.
    Stalled,
    /// The turn repeated a step the parent already took.
    InLoop,
}

impl StallTurn {
    /// Classify a turn from the two facts the executor can observe.
    pub const fn classify(progressed: bool, looped: bool) -> Self {
        if progressed {
            StallTurn::Progress
        } else if looped {
            StallTurn::InLoop
        } else {
            StallTurn::Stalled
        }
    }

    /// Whether this turn counts against the counter.
    pub const fn counts_against(self) -> bool {
        !matches!(self, StallTurn::Progress)
    }
}

/// What the counter says after a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StallSignal {
    /// Carry on.
    Continue,
    /// At or past the limit: replan, or escalate to a human. Not a failure.
    Replan,
}

/// Turns counted, with the decay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StallCounter {
    limit: u32,
    stalled: u32,
}

impl StallCounter {
    /// A limit of 0 would fire on the first observation, including the first
    /// good turn, so it is raised to 1. Use [`StallCounter::disabled`] to turn
    /// the check off outright.
    pub const fn new(limit: u32) -> Self {
        Self {
            limit: if limit == 0 { 1 } else { limit },
            stalled: 0,
        }
    }

    /// A counter that never trips. The correct value for a parent whose
    /// executor has no progress signal to give it — a "no progress" reading
    /// from an observer that cannot see progress is not a stall.
    pub const fn disabled() -> Self {
        Self {
            limit: 0,
            stalled: 0,
        }
    }

    pub const fn limit(&self) -> u32 {
        self.limit
    }

    pub const fn stalled(&self) -> u32 {
        self.stalled
    }

    /// Fold one turn in and report what the parent should do about it.
    pub fn observe(&mut self, turn: StallTurn) -> StallSignal {
        if turn.counts_against() {
            self.stalled = self.stalled.saturating_add(1);
        } else {
            self.stalled = self.stalled.saturating_sub(1);
        }
        if self.limit == 0 {
            return StallSignal::Continue;
        }
        if self.stalled >= self.limit {
            StallSignal::Replan
        } else {
            StallSignal::Continue
        }
    }
}

/// The state a replan request leaves the parent in. `Verifying -> Blocked` is a
/// legal edge and `Blocked` is where a re-planned task waits, so a replan is
/// expressible in the existing table instead of needing a new state.
pub const REPLAN_STATE: TaskState = TaskState::Blocked;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_decays_the_counter_so_one_bad_turn_is_not_a_verdict() {
        let mut counter = StallCounter::new(2);
        assert_eq!(counter.observe(StallTurn::Stalled), StallSignal::Continue);
        assert_eq!(counter.stalled(), 1);
        // A good turn in between: the parent is moving again.
        assert_eq!(counter.observe(StallTurn::Progress), StallSignal::Continue);
        assert_eq!(
            counter.stalled(),
            0,
            "decay is the property; without it a single bad turn poisons the run"
        );
        // So this second stall is still only the first.
        assert_eq!(counter.observe(StallTurn::InLoop), StallSignal::Continue);
        assert_eq!(counter.observe(StallTurn::Stalled), StallSignal::Replan);
    }

    #[test]
    fn a_loop_counts_against_the_counter() {
        let mut counter = StallCounter::new(2);
        assert_eq!(counter.observe(StallTurn::InLoop), StallSignal::Continue);
        assert_eq!(counter.observe(StallTurn::InLoop), StallSignal::Replan);
    }

    #[test]
    fn a_disabled_counter_never_trips() {
        let mut counter = StallCounter::disabled();
        for _ in 0..100 {
            assert_eq!(counter.observe(StallTurn::Stalled), StallSignal::Continue);
        }
    }

    #[test]
    fn classify_reads_progress_before_a_loop() {
        // A turn that both progressed and repeated a step is progress: it moved
        // the task, and calling that a loop would punish the turn that fixed it.
        assert_eq!(StallTurn::classify(true, true), StallTurn::Progress);
        assert_eq!(StallTurn::classify(false, true), StallTurn::InLoop);
        assert_eq!(StallTurn::classify(false, false), StallTurn::Stalled);
    }
}
