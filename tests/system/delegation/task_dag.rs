//! WA04-T06 / WA04.P1 gate: invalid DAGs are rejected before scheduling and a
//! cancelled tree terminates without spawning work.
//!
//! Trace: task -> attempt -> worker -> operation -> artifact -> verification.
//! These tests operate on the capability contracts only; no database, no HTTP.

use wind_agent::{
    can_transition, transition, DagError, DagLimits, OutputContract, Scheduler, SchedulerConfig,
    TaskEdge, TaskNode, TaskState, WorkerStatus,
};
use wind_kernel::TaskId;

fn task(id: &str) -> TaskId {
    TaskId::new(id).expect("canonical task id")
}

fn contract(name: &str) -> OutputContract {
    OutputContract {
        name: name.to_string(),
        kind: "patch".to_string(),
        required: true,
    }
}

fn edge(from: &str, to: &str, optional: bool) -> TaskEdge {
    TaskEdge {
        from: task(from),
        to: task(to),
        optional,
        output: contract("out"),
        input: contract("in"),
    }
}

#[test]
fn wa04_t06_cycle_is_rejected_before_scheduling() {
    let nodes = vec![TaskNode::new(task("tsk_a")), TaskNode::new(task("tsk_b"))];
    let edges = vec![edge("tsk_a", "tsk_b", false), edge("tsk_b", "tsk_a", false)];
    let errors = wind_agent::validate(&nodes, &edges, DagLimits::default()).unwrap_err();
    assert!(errors
        .iter()
        .any(|error| matches!(error, DagError::Cycle(_))));
}

#[test]
fn wa04_t06_depth_overflow_is_rejected() {
    let mut nodes = vec![TaskNode::new(task("tsk_0"))];
    let mut edges = Vec::new();
    for index in 1..6 {
        nodes.push(TaskNode::new(task(&format!("tsk_{index}"))));
        edges.push(edge(
            &format!("tsk_{}", index - 1),
            &format!("tsk_{index}"),
            false,
        ));
    }
    let errors = wind_agent::validate(
        &nodes,
        &edges,
        DagLimits {
            max_depth: 3,
            max_nodes: 64,
        },
    )
    .unwrap_err();
    assert!(errors
        .iter()
        .any(|error| matches!(error, DagError::DepthOverflow { .. })));
}

#[test]
fn wa04_t06_optional_missing_dependency_is_tolerated() {
    let nodes = vec![TaskNode::new(task("tsk_b")).optional()];
    let edges = vec![edge("tsk_a", "tsk_b", true)];
    assert!(wind_agent::validate(&nodes, &edges, DagLimits::default()).is_ok());
}

#[test]
fn wa04_p1_terminal_task_cannot_be_resumed() {
    for terminal in [
        TaskState::Completed,
        TaskState::Failed,
        TaskState::Cancelled,
    ] {
        assert!(!can_transition(terminal, TaskState::Running));
        assert!(transition(terminal, TaskState::Running).is_err());
    }
    assert!(can_transition(TaskState::Running, TaskState::Paused));
    assert!(can_transition(TaskState::Paused, TaskState::Running));
    assert!(can_transition(TaskState::Verifying, TaskState::Completed));
}

#[test]
fn wa04_t06_cancelled_tree_is_bounded_and_terminal() {
    let nodes = vec![
        TaskNode::new(task("tsk_a")),
        TaskNode::new(task("tsk_b")),
        TaskNode::new(task("tsk_c")),
    ];
    let edges = vec![edge("tsk_a", "tsk_b", false), edge("tsk_b", "tsk_c", false)];
    let dag = wind_agent::validate(&nodes, &edges, DagLimits::default()).unwrap();
    let mut scheduler = Scheduler::new(dag, SchedulerConfig::default());

    let cancelled = scheduler.cancel_tree(&task("tsk_a"), 0).unwrap();
    assert_eq!(cancelled.len(), 3, "each task is visited exactly once");
    for id in ["tsk_a", "tsk_b", "tsk_c"] {
        assert_eq!(scheduler.state_of(&task(id)), Some(TaskState::Cancelled));
        assert!(scheduler.is_terminal(&task(id)));
    }
    // No work is dispatched from a cancelled tree.
    assert!(scheduler.dispatch(1).unwrap().is_none());
}

#[test]
fn wa04_p1_worker_result_is_only_a_claim() {
    let nodes = vec![TaskNode::new(task("tsk_a"))];
    let dag = wind_agent::validate(&nodes, &[], DagLimits::default()).unwrap();
    let mut scheduler = Scheduler::new(dag, SchedulerConfig::default());
    let assignment = scheduler.dispatch(0).unwrap().unwrap();
    let result = wind_agent::WorkerResult {
        assignment_id: assignment.assignment_id.clone(),
        task_id: assignment.task_id.clone(),
        attempt_id: assignment.attempt_id.clone(),
        generation: assignment.generation,
        status: WorkerStatus::Succeeded,
        artifacts: Vec::new(),
        evidence: Vec::new(),
    };
    let completion = scheduler.complete(&result, 1).unwrap();
    assert_eq!(
        completion.state,
        TaskState::Verifying,
        "success must not complete the parent"
    );
    assert_eq!(
        scheduler.state_of(&task("tsk_a")),
        Some(TaskState::Verifying)
    );
}
