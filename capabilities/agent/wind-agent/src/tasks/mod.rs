//! Task DAG, assignment and worker-result contracts (WA04.P1).
//!
//! ```text
//! contract  TaskSpec, TaskEdge, Assignment, WorkerResult, transition table
//! dag       DagValidator: cycle/missing/depth before scheduling
//! store     TaskGraphStore port + reference in-memory implementation
//! ```

pub mod contract;
pub mod dag;
pub mod store;

pub use contract::{
    can_transition, transition, Assignment, AssignmentId, AttemptState, EvidenceRef, InputRef,
    LeaseState, OutputContract, RecoveryAction, RecoveryPolicy, ResourceMode, ResourceRequirement,
    TaskEdge, TaskSpec, TransitionError, VersionPin, WorkerOutput, WorkerResult, WorkerRole,
    WorkerStatus, MAX_TASK_DEPTH,
};
pub use dag::{validate, DagError, DagLimits, TaskNode, ValidatedDag};
pub use store::{InMemoryTaskGraphStore, StoreError, TaskGraphStore};
