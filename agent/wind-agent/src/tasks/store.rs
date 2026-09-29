//! Persistence port for the task graph (WA04.P1.T4).
//!
//! The capability owns the contract; the SQL implementation lives in the
//! adapter. The in-memory implementation here is the reference used by unit
//! tests and by the scheduler before a store is wired.

use super::contract::{Assignment, AssignmentId, TaskEdge, TaskSpec};
use std::collections::BTreeMap;
use std::fmt;
use wind_kernel::TaskId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    DuplicateTask(TaskId),
    DuplicateAssignment(AssignmentId),
    UnknownTask(TaskId),
    /// The store itself failed — I/O, a closed or locked database, a foreign-key
    /// violation, a busy writer. Carries the backend's own message.
    ///
    /// This is NOT a variant of the three above wearing a different name. Every
    /// other variant is a statement about the GRAPH ("this identity already
    /// exists", "that one does not"); this one is a statement about the STORE,
    /// and conflating them forces every caller to reason from a lie. A caller
    /// that retries an `UnknownTask` and gives up on a storage error is making
    /// a decision — give up rather than retry — on the belief that the graph was
    /// consulted, and it was not. Both mean "do not proceed", so nothing here is
    /// unsafe, but only this variant tells the caller whether re-reading can
    /// change the answer.
    ///
    /// The in-memory reference store cannot produce it: it has no backend to
    /// fail. It exists for the SQL implementation of the port.
    Storage(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::DuplicateTask(task) => write!(f, "duplicate task {task}"),
            StoreError::DuplicateAssignment(id) => write!(f, "duplicate assignment {id}"),
            StoreError::UnknownTask(task) => write!(f, "unknown task {task}"),
            StoreError::Storage(reason) => write!(f, "task graph store failure: {reason}"),
        }
    }
}

impl std::error::Error for StoreError {}

/// Append-only persistence of task specs, edges and assignments.
pub trait TaskGraphStore {
    fn put_spec(&mut self, spec: &TaskSpec) -> Result<(), StoreError>;
    fn spec(&self, task: &TaskId) -> Option<&TaskSpec>;
    fn put_edge(&mut self, edge: &TaskEdge) -> Result<(), StoreError>;
    fn edges(&self) -> Vec<TaskEdge>;
    fn put_assignment(&mut self, assignment: &Assignment) -> Result<(), StoreError>;
    fn assignment(&self, id: &AssignmentId) -> Option<&Assignment>;
    fn tasks(&self) -> Vec<TaskId>;
}

/// Reference in-memory store. `put_*` is idempotent for an identical row and
/// rejects a conflicting rewrite of an existing identity.
#[derive(Debug, Default, Clone)]
pub struct InMemoryTaskGraphStore {
    specs: BTreeMap<TaskId, TaskSpec>,
    edges: Vec<TaskEdge>,
    assignments: BTreeMap<AssignmentId, Assignment>,
}

impl InMemoryTaskGraphStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl TaskGraphStore for InMemoryTaskGraphStore {
    fn put_spec(&mut self, spec: &TaskSpec) -> Result<(), StoreError> {
        match self.specs.get(&spec.task_id) {
            Some(existing) if existing == spec => Ok(()),
            Some(_) => Err(StoreError::DuplicateTask(spec.task_id.clone())),
            None => {
                self.specs.insert(spec.task_id.clone(), spec.clone());
                Ok(())
            }
        }
    }

    fn spec(&self, task: &TaskId) -> Option<&TaskSpec> {
        self.specs.get(task)
    }

    fn put_edge(&mut self, edge: &TaskEdge) -> Result<(), StoreError> {
        for endpoint in [&edge.from, &edge.to] {
            if !self.specs.contains_key(endpoint) {
                return Err(StoreError::UnknownTask(endpoint.clone()));
            }
        }
        if !self.edges.contains(edge) {
            self.edges.push(edge.clone());
        }
        Ok(())
    }

    fn edges(&self) -> Vec<TaskEdge> {
        self.edges.clone()
    }

    fn put_assignment(&mut self, assignment: &Assignment) -> Result<(), StoreError> {
        match self.assignments.get(&assignment.assignment_id) {
            Some(existing) if existing == assignment => Ok(()),
            Some(_) => Err(StoreError::DuplicateAssignment(
                assignment.assignment_id.clone(),
            )),
            None => {
                self.assignments
                    .insert(assignment.assignment_id.clone(), assignment.clone());
                Ok(())
            }
        }
    }

    fn assignment(&self, id: &AssignmentId) -> Option<&Assignment> {
        self.assignments.get(id)
    }

    fn tasks(&self) -> Vec<TaskId> {
        self.specs.keys().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::contract::{AssignmentId, WorkerRole};
    use wind_kernel::{SessionId, TaskAttemptId};

    fn spec(id: &str) -> TaskSpec {
        TaskSpec::new(
            TaskId::new(id).unwrap(),
            SessionId::new("ses_1").unwrap(),
            "goal",
        )
    }

    #[test]
    fn identical_rewrite_is_idempotent_and_conflict_is_rejected() {
        let mut store = InMemoryTaskGraphStore::new();
        let mut first = spec("tsk_1");
        store.put_spec(&first).unwrap();
        store.put_spec(&first).unwrap();
        first.revision += 1;
        assert_eq!(
            store.put_spec(&first),
            Err(StoreError::DuplicateTask(first.task_id.clone()))
        );
    }

    #[test]
    fn edges_require_known_endpoints() {
        let mut store = InMemoryTaskGraphStore::new();
        store.put_spec(&spec("tsk_1")).unwrap();
        store.put_spec(&spec("tsk_2")).unwrap();
        let edge = TaskEdge {
            from: TaskId::new("tsk_1").unwrap(),
            to: TaskId::new("tsk_2").unwrap(),
            optional: false,
            output: crate::tasks::contract::OutputContract {
                name: "out".to_string(),
                kind: "patch".to_string(),
                required: true,
            },
            input: crate::tasks::contract::OutputContract {
                name: "in".to_string(),
                kind: "patch".to_string(),
                required: true,
            },
        };
        store.put_edge(&edge).unwrap();
        assert_eq!(store.edges().len(), 1);

        let assignment = Assignment {
            assignment_id: AssignmentId::new("asn_1"),
            task_id: TaskId::new("tsk_1").unwrap(),
            attempt_id: TaskAttemptId::new("tatt_1").unwrap(),
            role: WorkerRole::Implementer,
            scope: Vec::new(),
            artifacts: Vec::new(),
            grants: Vec::new(),
            deadline_ms: None,
            reservation: crate::budget::BudgetAmount::ZERO,
            pins: Vec::new(),
            generation: 1,
        };
        store.put_assignment(&assignment).unwrap();
        assert_eq!(
            store.assignment(&AssignmentId::new("asn_1")),
            Some(&assignment)
        );
    }
}
