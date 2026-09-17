//! Bounded, fair ready queue (WA04.P2.T1).
//!
//! The queue is bounded so a runaway planner cannot enqueue unbounded work. It
//! is fair in the round-robin sense: every ready task is dispatched once before
//! any task is dispatched a second time, so a wide fan-out cannot starve a task
//! that became ready later.

use std::collections::VecDeque;
use std::fmt;
use wind_kernel::TaskId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueError {
    Full { capacity: usize },
    AlreadyQueued(TaskId),
}

impl fmt::Display for QueueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            QueueError::Full { capacity } => write!(f, "ready queue is full ({capacity})"),
            QueueError::AlreadyQueued(task) => write!(f, "task {task} is already queued"),
        }
    }
}

impl std::error::Error for QueueError {}

#[derive(Debug, Clone)]
pub struct ReadyQueue {
    capacity: usize,
    items: VecDeque<TaskId>,
}

impl ReadyQueue {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            items: VecDeque::new(),
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn contains(&self, task: &TaskId) -> bool {
        self.items.contains(task)
    }

    pub fn push(&mut self, task: TaskId) -> Result<(), QueueError> {
        if self.contains(&task) {
            return Err(QueueError::AlreadyQueued(task));
        }
        if self.items.len() >= self.capacity {
            return Err(QueueError::Full {
                capacity: self.capacity,
            });
        }
        self.items.push_back(task);
        Ok(())
    }

    pub fn remove(&mut self, task: &TaskId) -> bool {
        if let Some(position) = self.items.iter().position(|entry| entry == task) {
            self.items.remove(position);
            true
        } else {
            false
        }
    }

    /// Round-robin pop: after popping, the task is not immediately re-queued;
    /// the caller re-queues it on the next readiness pass, which puts it behind
    /// everything pushed meanwhile.
    pub fn pop(&mut self) -> Option<TaskId> {
        self.items.pop_front()
    }

    pub fn snapshot(&self) -> Vec<TaskId> {
        self.items.iter().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: &str) -> TaskId {
        TaskId::new(id).unwrap()
    }

    #[test]
    fn bounded_queue_rejects_overflow_and_duplicates() {
        let mut queue = ReadyQueue::new(2);
        queue.push(task("tsk_1")).unwrap();
        queue.push(task("tsk_2")).unwrap();
        assert_eq!(
            queue.push(task("tsk_3")),
            Err(QueueError::Full { capacity: 2 })
        );
        assert_eq!(
            queue.push(task("tsk_1")),
            Err(QueueError::AlreadyQueued(task("tsk_1")))
        );
    }

    #[test]
    fn pop_is_fifo_so_no_task_starves() {
        let mut queue = ReadyQueue::new(8);
        for id in ["tsk_a", "tsk_b", "tsk_c"] {
            queue.push(task(id)).unwrap();
        }
        assert_eq!(queue.pop(), Some(task("tsk_a")));
        assert_eq!(queue.pop(), Some(task("tsk_b")));
        queue.push(task("tsk_a")).unwrap();
        assert_eq!(queue.pop(), Some(task("tsk_c")));
        assert_eq!(queue.pop(), Some(task("tsk_a")));
    }
}
