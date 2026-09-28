//! A parent join harness for the crate-internal tests.
//!
//! Every fact in these tests is a function of the timestamps passed in. Nothing
//! sleeps, nothing spawns a thread, and no clock is read: the join's two clocks
//! and the scheduler's lease TTL are all integer arguments, so a test can stand
//! a child on a timeout boundary and step over it exactly.

#![allow(dead_code)]

use crate::domain::state::TaskState;
use crate::join::{ChildSlot, JoinSpec, JoinTimeouts, ParentJoin};
use crate::scheduler::{Scheduler, SchedulerConfig};
use crate::tasks::contract::{
    EvidenceRef, OutputContract, TaskEdge, WorkerOutput, WorkerResult, WorkerStatus,
};
use crate::tasks::dag::{validate, DagLimits, TaskNode, ValidatedDag};
use wind_kernel::{ArtifactId, TaskId};

/// 6 s lease / 4 s renew deadline: the Kubernetes 3/2 ratio and the smallest
/// values `SchedulerConfig::validate` accepts, so tests go through
/// [`Scheduler::try_new`] — the gate a deployment uses.
pub const LEASE_TTL_MS: u64 = 6_000;
pub const RENEW_DEADLINE_MS: u64 = 4_000;

pub fn task(id: &str) -> TaskId {
    TaskId::new(id).unwrap()
}

pub fn contract(name: &str) -> OutputContract {
    OutputContract {
        name: name.to_string(),
        kind: "patch".to_string(),
        required: true,
    }
}

pub fn artifact(name: &str, bytes: u64) -> WorkerOutput {
    WorkerOutput {
        name: name.to_string(),
        artifact_id: ArtifactId::new(format!("art_{name}")).unwrap(),
        kind: "patch".to_string(),
        content_hash: format!("sha_{name}"),
        bytes,
    }
}

pub fn evidence(kind: &str, reference: &str) -> EvidenceRef {
    EvidenceRef {
        kind: kind.to_string(),
        reference: reference.to_string(),
    }
}

/// A parent and `children` under it.
///
/// The parent -> child edges are **optional**, and that is not a shortcut: it is
/// the only shape the existing scheduler can express for a fan-out. A required
/// edge means "this task cannot run until its producer has `Completed`", so a
/// required parent -> child edge would make every child wait for a parent that
/// is itself waiting for them. A child of a fan-out consumes the parent's
/// *goal*, not the parent's output, so the edge is genuinely optional: it fixes
/// the topological order (parent first, so a single dispatch takes the parent
/// and leaves the children queued) without adding a dependency the child would
/// deadlock on.
pub fn graph(parent: &str, children: &[&str]) -> ValidatedDag {
    let nodes: Vec<TaskNode> = std::iter::once(TaskNode::new(task(parent)))
        .chain(
            children
                .iter()
                .map(|id| TaskNode::new(task(id)).with_parent(task(parent))),
        )
        .collect();
    let edges: Vec<TaskEdge> = children
        .iter()
        .map(|id| TaskEdge {
            from: task(parent),
            to: task(id),
            optional: true,
            output: contract("out"),
            input: contract("in"),
        })
        .collect();
    validate(&nodes, &edges, DagLimits::default()).unwrap()
}

pub fn scheduler_for(dag: ValidatedDag) -> Scheduler {
    Scheduler::try_new(
        dag,
        SchedulerConfig {
            max_workers: 4,
            lease_ttl_ms: LEASE_TTL_MS,
            renew_deadline_ms: Some(RENEW_DEADLINE_MS),
            ..SchedulerConfig::default()
        },
        1,
    )
    .unwrap()
}

/// A parent that has been dispatched and is therefore `RUNNING`, ready to join.
pub fn running_parent(dag: ValidatedDag, parent: &str, now_ms: u64) -> Scheduler {
    let mut scheduler = scheduler_for(dag);
    let dispatched = scheduler.dispatch(now_ms).unwrap().unwrap();
    assert_eq!(dispatched.task_id, task(parent));
    assert_eq!(scheduler.state_of(&task(parent)), Some(TaskState::Running));
    scheduler
}

pub fn spec(parent: &str, children: Vec<ChildSlot>) -> JoinSpec {
    JoinSpec::new(task(parent), children)
}

pub fn required_child(id: &str, contracts: &[&str]) -> ChildSlot {
    ChildSlot::required(task(id), contracts.iter().map(|name| contract(name)).collect())
}

pub fn optional_child(id: &str) -> ChildSlot {
    ChildSlot::optional(task(id))
}

pub fn joined(scheduler: Scheduler, spec: JoinSpec, now_ms: u64) -> ParentJoin {
    ParentJoin::new(scheduler, spec, now_ms).unwrap()
}

/// A result carrying the assignment the join actually issued, so the scheduler
/// does not fence it. A hard-coded generation only works for attempt 1, and a
/// test that quietly stops exercising the CAS is a test that stops testing.
pub fn report(
    join: &ParentJoin,
    child: &str,
    status: WorkerStatus,
    artifacts: Vec<WorkerOutput>,
    evidence: Vec<EvidenceRef>,
) -> WorkerResult {
    let id = task(child);
    let assignment = join
        .assignment_of(&id)
        .unwrap_or_else(|| panic!("{child} was never assigned"));
    WorkerResult {
        assignment_id: assignment.assignment_id.clone(),
        task_id: id,
        attempt_id: assignment.attempt_id.clone(),
        generation: assignment.generation,
        status,
        artifacts,
        evidence,
    }
}

pub fn succeeded(join: &ParentJoin, child: &str, artifacts: Vec<WorkerOutput>) -> WorkerResult {
    report(join, child, WorkerStatus::Succeeded, artifacts, Vec::new())
}

pub fn failed(join: &ParentJoin, child: &str) -> WorkerResult {
    report(join, child, WorkerStatus::Failed, Vec::new(), Vec::new())
}

pub fn cancelled(join: &ParentJoin, child: &str) -> WorkerResult {
    report(join, child, WorkerStatus::Cancelled, Vec::new(), Vec::new())
}

pub const UNBOUNDED: JoinTimeouts = JoinTimeouts::UNBOUNDED;
