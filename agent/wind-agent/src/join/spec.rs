//! What the parent declared it was going to do: the roster, the width it may
//! fan out to, and the two clocks that watch it.
//!
//! # Two timeouts, not one
//!
//! LangGraph's `_arun_with_timeout` keeps `run_timeout_secs` (total) and
//! `idle_timeout_secs` (no progress) apart, and the split is load-bearing. A
//! single total clock cannot tell *slow* from *hung*, and it cannot see the
//! worst case at all: a child that keeps emitting heartbeat noise while making
//! no progress never trips a total clock, so it is waited on forever. One
//! timeout therefore means either "give up on a slow child" or "wait forever on
//! a stuck one". Both are wrong, so both clocks are here, and `idle` is the one
//! that catches the streaming-but-stuck child.
//!
//! `None` disables a clock. That is a real choice and not a default: an
//! unbounded run clock is right for a long batch job and wrong for a fan-out
//! that must answer an interactive turn.

use super::stall::DEFAULT_STALL_LIMIT;
use crate::tasks::contract::{OutputContract, RecoveryAction};
use std::collections::BTreeSet;
use std::fmt;
use wind_kernel::TaskId;

/// Total wall clock one child may occupy, and the longest it may go without any
/// observable event. `None` disables that clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct JoinTimeouts {
    pub run_timeout_ms: Option<u64>,
    pub idle_timeout_ms: Option<u64>,
}

impl JoinTimeouts {
    /// Both clocks unbounded: the join waits for its children for as long as
    /// they take. The two-timeout argument above is about telling *slow* from
    /// *stuck*; it is not an argument that a run must always have deadlines.
    pub const UNBOUNDED: JoinTimeouts = JoinTimeouts {
        run_timeout_ms: None,
        idle_timeout_ms: None,
    };

    pub const fn new(run_timeout_ms: Option<u64>, idle_timeout_ms: Option<u64>) -> Self {
        Self {
            run_timeout_ms,
            idle_timeout_ms,
        }
    }
}

/// One child in the parent's roster.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildSlot {
    pub task_id: TaskId,
    /// A required child that cannot deliver takes the parent down with it. An
    /// optional one that never appears is recorded and tolerated.
    pub required: bool,
    /// The outputs this child owes. A child that reports `SUCCEEDED` without
    /// producing them has not succeeded.
    pub contracts: Vec<OutputContract>,
    /// The producer was never scheduled: the optional input does not exist in
    /// this run. Treated as a non-event, never as a timeout and never as a gap.
    pub absent: bool,
    /// The recovery action this child's own failure declares. Read by
    /// [`super::arbitration::FailureClass::classify`] to decide how much of the
    /// fan-out the outcome invalidates.
    pub on_failure: RecoveryAction,
}

impl ChildSlot {
    /// A required child that owes `contracts`.
    pub fn required(task_id: TaskId, contracts: Vec<OutputContract>) -> Self {
        Self {
            task_id,
            required: true,
            contracts,
            absent: false,
            on_failure: RecoveryAction::FailParent,
        }
    }

    /// An optional child. Its absence never blocks the parent.
    pub fn optional(task_id: TaskId) -> Self {
        Self {
            task_id,
            required: false,
            contracts: Vec::new(),
            absent: false,
            on_failure: RecoveryAction::SkipOptional,
        }
    }

    /// Mark the producer as not existing in this run at all.
    pub fn absent(mut self) -> Self {
        self.absent = true;
        self.required = false;
        self
    }

    pub fn failing_with(mut self, action: RecoveryAction) -> Self {
        self.on_failure = action;
        self
    }
}

/// Why a spec cannot describe a join that would ever finish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpecError {
    /// A parent with no children has nothing to join.
    NoChildren,
    /// A width of zero spawns nothing, forever.
    ZeroWidth,
    /// The same child twice. The index is the stable arbitration key, so a
    /// duplicate makes that key ambiguous and arbitration order-dependent —
    /// precisely the bug deterministic arbitration exists to prevent.
    DuplicateChild(TaskId),
    /// An idle clock longer than the run clock can never fire: the run clock
    /// always gets there first. It is not a slow idle check, it is dead config.
    IdleAfterRun { idle_ms: u64, run_ms: u64 },
}

impl fmt::Display for SpecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SpecError::NoChildren => write!(f, "a parent must declare at least one child"),
            SpecError::ZeroWidth => write!(f, "max_in_flight must be at least 1"),
            SpecError::DuplicateChild(task) => {
                write!(
                    f,
                    "{task} is in the roster twice; the index would not be a key"
                )
            }
            SpecError::IdleAfterRun { idle_ms, run_ms } => write!(
                f,
                "idle_timeout_ms {idle_ms} is past run_timeout_ms {run_ms}, so the idle \
                 clock can never fire"
            ),
        }
    }
}

impl std::error::Error for SpecError {}

/// The parent's join declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinSpec {
    pub parent: TaskId,
    pub children: Vec<ChildSlot>,
    /// How many children may be in flight at once. Bounded on purpose: a parent
    /// that spawns forty children into a four-slot pool asks the pool to hold
    /// forty leases and hands the operator a wall of timeouts.
    pub max_in_flight: usize,
    pub timeouts: JoinTimeouts,
    /// Turns without progress that trip a replan. `0` disables the check, which
    /// is the right value for an executor that has no progress signal to give.
    pub stall_limit: u32,
}

impl JoinSpec {
    pub fn new(parent: TaskId, children: Vec<ChildSlot>) -> Self {
        let max_in_flight = children.len().max(1);
        Self {
            parent,
            children,
            max_in_flight,
            timeouts: JoinTimeouts::UNBOUNDED,
            stall_limit: DEFAULT_STALL_LIMIT,
        }
    }

    pub fn with_width(mut self, max_in_flight: usize) -> Self {
        self.max_in_flight = max_in_flight;
        self
    }

    pub fn with_timeouts(mut self, timeouts: JoinTimeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    pub fn with_stall_limit(mut self, limit: u32) -> Self {
        self.stall_limit = limit;
        self
    }

    /// Reject a spec that cannot finish, before any child is spawned.
    pub fn validate(&self) -> Result<(), SpecError> {
        if self.children.is_empty() {
            return Err(SpecError::NoChildren);
        }
        if self.max_in_flight == 0 {
            return Err(SpecError::ZeroWidth);
        }
        let mut seen = BTreeSet::new();
        for child in &self.children {
            if !seen.insert(child.task_id.clone()) {
                return Err(SpecError::DuplicateChild(child.task_id.clone()));
            }
        }
        if let (Some(idle), Some(run)) =
            (self.timeouts.idle_timeout_ms, self.timeouts.run_timeout_ms)
        {
            if idle > run {
                return Err(SpecError::IdleAfterRun {
                    idle_ms: idle,
                    run_ms: run,
                });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: &str) -> TaskId {
        TaskId::new(id).unwrap()
    }

    fn spec() -> JoinSpec {
        JoinSpec::new(
            task("tsk_parent"),
            vec![ChildSlot::required(task("tsk_a"), vec![])],
        )
    }

    #[test]
    fn a_well_formed_spec_passes() {
        assert_eq!(spec().validate(), Ok(()));
    }

    #[test]
    fn a_join_with_no_children_or_no_width_is_refused() {
        assert_eq!(
            JoinSpec::new(task("tsk_parent"), vec![]).validate(),
            Err(SpecError::NoChildren)
        );
        assert_eq!(spec().with_width(0).validate(), Err(SpecError::ZeroWidth));
    }

    #[test]
    fn a_duplicate_child_makes_the_stable_key_ambiguous() {
        let duplicated = JoinSpec::new(
            task("tsk_parent"),
            vec![
                ChildSlot::required(task("tsk_a"), vec![]),
                ChildSlot::required(task("tsk_a"), vec![]),
            ],
        );
        assert_eq!(
            duplicated.validate(),
            Err(SpecError::DuplicateChild(task("tsk_a")))
        );
    }

    #[test]
    fn an_idle_clock_past_the_run_clock_is_dead_config() {
        let past = spec().with_timeouts(JoinTimeouts::new(Some(1_000), Some(2_000)));
        assert_eq!(
            past.validate(),
            Err(SpecError::IdleAfterRun {
                idle_ms: 2_000,
                run_ms: 1_000
            })
        );
        // Equal is fine: the two may fire on the same tick, and the run clock
        // is checked first, which is the order the join uses.
        let equal = spec().with_timeouts(JoinTimeouts::new(Some(1_000), Some(1_000)));
        assert!(equal.validate().is_ok());
    }
}
