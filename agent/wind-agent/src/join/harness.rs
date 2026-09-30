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
    Assignment, EvidenceRef, OutputContract, TaskEdge, WorkerOutput, WorkerResult, WorkerStatus,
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

/// Two independent parents, each with its own child.
///
/// The shape the borrow has to survive: one `Scheduler`, two `ParentJoin`s that
/// never hold it at the same time. Nothing about the two fans-out overlaps, so
/// a test that drives them in sequence is really asking whether the second
/// borrow sees the first one's writes intact.
pub fn two_parents() -> ValidatedDag {
    let nodes: Vec<TaskNode> = ["tsk_left", "tsk_left_a", "tsk_right", "tsk_right_a"]
        .iter()
        .map(|id| {
            let mut node = TaskNode::new(task(id));
            if id.ends_with("_a") {
                node.parent_id = Some(task(id.trim_end_matches("_a")));
            }
            node
        })
        .collect();
    let edges: Vec<TaskEdge> = ["tsk_left_a", "tsk_right_a"]
        .iter()
        .map(|child| TaskEdge {
            from: task(child.trim_end_matches("_a")),
            to: task(child),
            optional: true,
            output: contract("out"),
            input: contract("in"),
        })
        .collect();
    validate(&nodes, &edges, DagLimits::default()).unwrap()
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
    ChildSlot::required(
        task(id),
        contracts.iter().map(|name| contract(name)).collect(),
    )
}

pub fn optional_child(id: &str) -> ChildSlot {
    ChildSlot::optional(task(id))
}

/// A parent join over a scheduler the caller keeps.
///
/// The join borrows the machine, so the caller keeps it: a test that wants to
/// read `state_of` afterwards has to hold the `Scheduler` itself, and the join
/// has to hand it back on every call. Returning both is the only shape that
/// says that out loud.
pub fn joined(scheduler: Scheduler, spec: JoinSpec, now_ms: u64) -> (Scheduler, ParentJoin) {
    let join = ParentJoin::new(&scheduler, spec, now_ms).unwrap();
    (scheduler, join)
}

/// What production does to the parent's own row, and this join deliberately does
/// not: the parent's worker turn reports `PARTIAL`, and the lifecycle table
/// moves the parent to `VERIFYING`. Every other test below needs that to have
/// happened before `finish` may ask the scheduler to verify anything.
pub fn report_parent(scheduler: &mut Scheduler, parent: &str, now_ms: u64) {
    let id = task(parent);
    let assignment = scheduler
        .assignment_of(&id)
        .unwrap_or_else(|| panic!("{parent} was dispatched"))
        .clone();
    let request = WorkerResult {
        assignment_id: assignment.assignment_id.clone(),
        task_id: id,
        attempt_id: assignment.attempt_id.clone(),
        generation: assignment.generation,
        status: WorkerStatus::Partial,
        artifacts: Vec::new(),
        evidence: Vec::new(),
    };
    scheduler
        .complete(&request, now_ms)
        .expect("the parent's own result is accepted");
}

/// The assignment the join actually issued for a child, cloned out before the
/// scheduler is handed back to the join. A result must quote the generation its
/// own assignment was issued under, or the scheduler fences it.
pub fn issued(scheduler: &Scheduler, join: &ParentJoin, child: &str) -> Assignment {
    join.assignment_of(scheduler, &task(child))
        .unwrap_or_else(|| panic!("{child} was never assigned"))
        .clone()
}

pub fn succeeded(assignment: &Assignment, artifacts: Vec<WorkerOutput>) -> WorkerResult {
    report(assignment, WorkerStatus::Succeeded, artifacts, Vec::new())
}

pub fn failed(assignment: &Assignment) -> WorkerResult {
    report(assignment, WorkerStatus::Failed, Vec::new(), Vec::new())
}

pub fn cancelled(assignment: &Assignment) -> WorkerResult {
    report(assignment, WorkerStatus::Cancelled, Vec::new(), Vec::new())
}

/// A result carrying the assignment the join actually issued, so the scheduler
/// does not fence it. A hard-coded generation only works for attempt 1, and a
/// test that quietly stops exercising the CAS is a test that stops testing.
pub fn report(
    assignment: &Assignment,
    status: WorkerStatus,
    artifacts: Vec<WorkerOutput>,
    evidence: Vec<EvidenceRef>,
) -> WorkerResult {
    WorkerResult {
        assignment_id: assignment.assignment_id.clone(),
        task_id: assignment.task_id.clone(),
        attempt_id: assignment.attempt_id.clone(),
        generation: assignment.generation,
        status,
        artifacts,
        evidence,
    }
}

pub const UNBOUNDED: JoinTimeouts = JoinTimeouts::UNBOUNDED;
