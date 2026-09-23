//! WA04-T01 / WA04-T05: lease fencing and hanging-process occupancy.
//!
//! A late result from an expired generation is fenced and the winner (and its
//! artifact references) survive. A lease that expires while the process is not
//! confirmed stopped keeps its worker slot.

use wind_agent::{
    DagLimits, Scheduler, SchedulerConfig, TaskEdge, TaskNode, TaskState, WorkerOutput,
    WorkerResult, WorkerStatus,
};
use wind_kernel::{ArtifactId, TaskId};

fn task(id: &str) -> TaskId {
    TaskId::new(id).expect("canonical task id")
}

fn single_node_dag(id: &str) -> wind_agent::ValidatedDag {
    wind_agent::validate(
        &[TaskNode::new(task(id))],
        &[] as &[TaskEdge],
        DagLimits::default(),
    )
    .expect("valid dag")
}

fn result(assignment: &wind_agent::Assignment, status: WorkerStatus, hash: &str) -> WorkerResult {
    WorkerResult {
        assignment_id: assignment.assignment_id.clone(),
        task_id: assignment.task_id.clone(),
        attempt_id: assignment.attempt_id.clone(),
        generation: assignment.generation,
        status,
        artifacts: vec![WorkerOutput {
            name: "out".to_string(),
            artifact_id: ArtifactId::new("art_out").unwrap(),
            kind: "patch".to_string(),
            content_hash: hash.to_string(),
            bytes: 10,
        }],
        evidence: Vec::new(),
    }
}

#[test]
fn wa04_t01_late_result_is_fenced_and_the_winner_survives() {
    let mut scheduler = Scheduler::new(
        single_node_dag("tsk_1"),
        SchedulerConfig {
            lease_ttl_ms: 100,
            ..SchedulerConfig::default()
        },
    );
    let first = scheduler.dispatch(0).unwrap().unwrap();
    let first_hash = "hash_first";

    // The lease expires; a replacement worker acquires a new generation.
    let winner = scheduler.dispatch(150).unwrap().unwrap();
    assert!(winner.generation > first.generation);

    let error = scheduler
        .complete(&result(&first, WorkerStatus::Succeeded, first_hash), 160)
        .unwrap_err();
    assert_eq!(error.generation, first.generation);
    assert!(
        scheduler
            .receipts()
            .iter()
            .any(|receipt| receipt.fenced && receipt.generation == first.generation),
        "the fenced result is recorded as a receipt"
    );

    // The winner's assignment (and thus its artifact references) is unchanged.
    let active = scheduler.assignment_of(&task("tsk_1")).unwrap();
    assert_eq!(active.generation, winner.generation);
    assert_eq!(active.assignment_id, winner.assignment_id);
    assert_eq!(scheduler.state_of(&task("tsk_1")), Some(TaskState::Running));

    scheduler
        .complete(
            &result(&winner, WorkerStatus::Succeeded, "hash_winner"),
            161,
        )
        .unwrap();
    assert_eq!(
        scheduler.state_of(&task("tsk_1")),
        Some(TaskState::Verifying)
    );
}

#[test]
fn wa04_t05_hanging_process_keeps_occupancy_until_confirmed_stopped() {
    let nodes = vec![TaskNode::new(task("tsk_a")), TaskNode::new(task("tsk_b"))];
    let dag = wind_agent::validate(&nodes, &[] as &[TaskEdge], DagLimits::default()).unwrap();
    let mut scheduler = Scheduler::new(
        dag,
        SchedulerConfig {
            max_workers: 1,
            lease_ttl_ms: 100,
            ..SchedulerConfig::default()
        },
    );

    let assignment = scheduler.dispatch(0).unwrap().unwrap();
    let holder = scheduler
        .leases()
        .current(&assignment.task_id)
        .unwrap()
        .holder
        .clone();

    // Past the TTL the lease expires but the slot is still occupied.
    assert!(scheduler.dispatch(100).unwrap().is_none());
    assert_eq!(scheduler.occupancy(), 1);
    let late = scheduler
        .complete(&result(&assignment, WorkerStatus::Succeeded, "late"), 101)
        .unwrap_err();
    assert_eq!(late.generation, assignment.generation);
    assert_eq!(scheduler.occupancy(), 1, "no fake slot is opened");

    scheduler.confirm_worker_stopped(&holder).unwrap();
    assert_eq!(scheduler.occupancy(), 0);
    assert!(scheduler.dispatch(200).unwrap().is_some());
}
