//! Bounded learning queue (WA08.P1.T4).
//!
//! Analysis is a side channel: it has its own budget, a bounded queue, a
//! bounded candidate count and a bounded derivation depth. The depth ceiling is
//! what stops "the learner learns from the learner" from spawning an unbounded
//! chain of new tasks.

use std::collections::VecDeque;

/// Why an analysis request was enqueued.
///
/// Named `QueueTrigger`, not `LearningTrigger`: `wind-runtime` has its own
/// `evolution::memory::LearningTrigger` (`MissionFailure`, `RepairSucceeded`,
/// `ToolUsagePattern`, `ReviewerFeedback`) with no relationship to this type.
/// Reusing the name made a reader assume this was the memory-learning trigger;
/// the two carry different meaning and never cross.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueTrigger {
    /// A newly observed failure.
    NewFailure,
    /// A failure pattern seen again (worth generalizing).
    RepeatedFailure,
    /// A successful run (at most an observation, so low priority).
    Success,
}

impl QueueTrigger {
    pub const fn as_str(self) -> &'static str {
        match self {
            QueueTrigger::NewFailure => "new_failure",
            QueueTrigger::RepeatedFailure => "repeated_failure",
            QueueTrigger::Success => "success",
        }
    }

    /// Success runs never justify more than one look.
    pub const fn priority(self) -> u8 {
        match self {
            QueueTrigger::NewFailure => 3,
            QueueTrigger::RepeatedFailure => 2,
            QueueTrigger::Success => 1,
        }
    }
}

/// One queued analysis request. `depth` counts derivation hops from the run
/// that started the chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LearningRequest {
    pub run_id: String,
    pub trigger: QueueTrigger,
    pub depth: u32,
}

/// A queue admission decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Admission {
    Admitted,
    Dropped(String),
}

impl Admission {
    pub fn is_admitted(&self) -> bool {
        matches!(self, Admission::Admitted)
    }
}

/// Configuration of the analysis side channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LearningBudget {
    /// Maximum entries waiting for analysis.
    pub queue_capacity: usize,
    /// Maximum lessons/candidates this budget may ever produce.
    pub max_candidates: usize,
    /// Maximum derivation hops from a source run.
    pub max_depth: u32,
    /// Maximum analysis runs that may be dispatched.
    pub max_passes: usize,
}

impl Default for LearningBudget {
    fn default() -> Self {
        Self {
            queue_capacity: 32,
            max_candidates: 16,
            max_depth: 2,
            max_passes: 64,
        }
    }
}

/// A bounded, budgeted queue of analysis requests.
#[derive(Debug, Clone)]
pub struct LearningQueue {
    budget: LearningBudget,
    pending: VecDeque<LearningRequest>,
    admitted_passes: usize,
    candidates: usize,
}

impl LearningQueue {
    pub fn new(budget: LearningBudget) -> Self {
        Self {
            budget,
            pending: VecDeque::new(),
            admitted_passes: 0,
            candidates: 0,
        }
    }

    pub fn budget(&self) -> LearningBudget {
        self.budget
    }

    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    pub fn candidates(&self) -> usize {
        self.candidates
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// Try to enqueue a request. A derivation that is too deep, a full queue or
    /// an exhausted pass budget is dropped with a reason instead of expanding.
    pub fn enqueue(&mut self, request: LearningRequest) -> Admission {
        if request.depth > self.budget.max_depth {
            return Admission::Dropped(format!(
                "derivation depth {} exceeds {}",
                request.depth, self.budget.max_depth
            ));
        }
        if self.admitted_passes >= self.budget.max_passes {
            return Admission::Dropped("learning pass budget exhausted".to_string());
        }
        if self.pending.len() >= self.budget.queue_capacity {
            return Admission::Dropped("learning queue is full".to_string());
        }
        self.admitted_passes += 1;
        self.pending.push_back(request);
        Admission::Admitted
    }

    /// Take the highest-priority pending request (repeated failures before
    /// successes; FIFO within equal priority).
    pub fn take_next(&mut self) -> Option<LearningRequest> {
        let position = self
            .pending
            .iter()
            .enumerate()
            .max_by_key(|(index, request)| (request.trigger.priority(), Self::reverse(*index)))
            .map(|(index, _)| index)?;
        self.pending.remove(position)
    }

    /// Reserve one candidate slot. Returns `false` when the budget is spent.
    pub fn reserve_candidate(&mut self) -> bool {
        if self.candidates >= self.budget.max_candidates {
            return false;
        }
        self.candidates += 1;
        true
    }

    fn reverse(index: usize) -> isize {
        // `max_by_key` needs the earliest index to win at equal priority.
        isize::MAX - index as isize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(run: &str, trigger: QueueTrigger, depth: u32) -> LearningRequest {
        LearningRequest {
            run_id: run.to_string(),
            trigger,
            depth,
        }
    }

    #[test]
    fn a_chain_cannot_grow_past_the_depth_ceiling() {
        let mut queue = LearningQueue::new(LearningBudget::default());
        assert!(queue
            .enqueue(request("r1", QueueTrigger::NewFailure, 0))
            .is_admitted());
        assert!(queue
            .enqueue(request("r2", QueueTrigger::NewFailure, 2))
            .is_admitted());
        let too_deep = queue.enqueue(request("r3", QueueTrigger::NewFailure, 3));
        assert!(!too_deep.is_admitted());
        assert_eq!(
            too_deep,
            Admission::Dropped("derivation depth 3 exceeds 2".to_string())
        );
    }

    #[test]
    fn the_queue_is_bounded() {
        let mut queue = LearningQueue::new(LearningBudget {
            queue_capacity: 1,
            ..LearningBudget::default()
        });
        assert!(queue
            .enqueue(request("r1", QueueTrigger::NewFailure, 0))
            .is_admitted());
        assert!(!queue
            .enqueue(request("r2", QueueTrigger::NewFailure, 0))
            .is_admitted());
    }

    #[test]
    fn repeated_failures_are_served_before_successes() {
        let mut queue = LearningQueue::new(LearningBudget::default());
        queue.enqueue(request("success", QueueTrigger::Success, 0));
        queue.enqueue(request("repeat", QueueTrigger::RepeatedFailure, 0));
        assert_eq!(queue.take_next().unwrap().run_id, "repeat");
        assert_eq!(queue.take_next().unwrap().run_id, "success");
    }

    #[test]
    fn the_candidate_budget_is_enforced() {
        let mut queue = LearningQueue::new(LearningBudget {
            max_candidates: 1,
            ..LearningBudget::default()
        });
        assert!(queue.reserve_candidate());
        assert!(!queue.reserve_candidate());
    }
}
