//! Scheduler behaviour tests, split out of `dispatch.rs` so the state
//! machine stays readable and the file stays under the repository's
//! 1000-line cap. `use super::*` reaches the scheduler items without widening
//! the production surface.

use super::*;
use crate::tasks::contract::{OutputContract, TaskEdge, WorkerOutput, WorkerStatus};
use crate::tasks::dag::{validate, DagLimits, TaskNode};

fn task(id: &str) -> TaskId {
    TaskId::new(id).unwrap()
}

fn contract(name: &str) -> OutputContract {
    OutputContract {
        name: name.to_string(),
        kind: "patch".to_string(),
        required: true,
    }
}

fn edge(from: &str, to: &str) -> TaskEdge {
    TaskEdge {
        from: task(from),
        to: task(to),
        optional: false,
        output: contract("out"),
        input: contract("in"),
    }
}

fn dag(nodes: &[&str], edges: &[(&str, &str)]) -> ValidatedDag {
    let nodes: Vec<TaskNode> = nodes.iter().map(|id| TaskNode::new(task(id))).collect();
    let edges: Vec<TaskEdge> = edges.iter().map(|(a, b)| edge(a, b)).collect();
    validate(&nodes, &edges, DagLimits::default()).unwrap()
}

fn result(assignment: &Assignment, status: WorkerStatus) -> WorkerResult {
    WorkerResult {
        assignment_id: assignment.assignment_id.clone(),
        task_id: assignment.task_id.clone(),
        attempt_id: assignment.attempt_id.clone(),
        generation: assignment.generation,
        status,
        artifacts: vec![WorkerOutput {
            name: "out".to_string(),
            artifact_id: wind_kernel::ArtifactId::new("art_1").unwrap(),
            kind: "patch".to_string(),
            content_hash: "deadbeef".to_string(),
            bytes: 12,
        }],
        evidence: Vec::new(),
    }
}

#[test]
fn worker_count_is_bounded_by_config() {
    let mut scheduler = Scheduler::new(
        dag(&["tsk_a", "tsk_b", "tsk_c"], &[]),
        SchedulerConfig {
            max_workers: 2,
            ..SchedulerConfig::default()
        },
    );
    assert!(scheduler.dispatch(0).unwrap().is_some());
    assert!(scheduler.dispatch(1).unwrap().is_some());
    assert!(
        scheduler.dispatch(2).unwrap().is_none(),
        "two workers is the configured cap"
    );
    assert_eq!(scheduler.occupancy(), 2);
}

#[test]
fn late_result_is_fenced_and_the_winner_is_not_overwritten() {
    let mut scheduler = Scheduler::new(
        dag(&["tsk_a"], &[]),
        SchedulerConfig {
            lease_ttl_ms: 100,
            ..SchedulerConfig::default()
        },
    );
    let first = scheduler.dispatch(0).unwrap().unwrap();
    let winner = scheduler.dispatch(150).unwrap().unwrap();
    assert!(winner.generation > first.generation);

    let error = scheduler
        .complete(&result(&first, WorkerStatus::Succeeded), 160)
        .unwrap_err();
    assert_eq!(error.generation, first.generation);
    assert_eq!(scheduler.state_of(&task("tsk_a")), Some(TaskState::Running));
    assert!(scheduler
        .complete(&result(&winner, WorkerStatus::Succeeded), 160)
        .is_ok());
}

#[test]
fn a_hanging_process_keeps_its_occupancy() {
    let mut scheduler = Scheduler::new(
        dag(&["tsk_a", "tsk_b"], &[]),
        SchedulerConfig {
            max_workers: 1,
            lease_ttl_ms: 100,
            ..SchedulerConfig::default()
        },
    );
    let assignment = scheduler.dispatch(0).unwrap().unwrap();
    let worker = scheduler
        .leases()
        .current(&assignment.task_id)
        .unwrap()
        .holder
        .clone();
    assert!(scheduler.dispatch(100).unwrap().is_none());
    assert_eq!(scheduler.occupancy(), 1, "hanging process keeps the slot");

    let error = scheduler
        .complete(&result(&assignment, WorkerStatus::Succeeded), 101)
        .unwrap_err();
    assert_eq!(error.generation, assignment.generation);
    assert_eq!(scheduler.occupancy(), 1);

    scheduler.confirm_worker_stopped(&worker).unwrap();
    assert_eq!(scheduler.occupancy(), 0);
    assert!(scheduler.dispatch(200).unwrap().is_some());
}

#[test]
fn a_child_waits_for_its_dependency_to_complete() {
    let mut scheduler = Scheduler::new(
        dag(&["tsk_parent", "tsk_child"], &[("tsk_parent", "tsk_child")]),
        SchedulerConfig::default(),
    );
    let parent = scheduler.dispatch(0).unwrap().unwrap();
    assert_eq!(parent.task_id, task("tsk_parent"));
    assert!(scheduler.dispatch(1).unwrap().is_none());

    scheduler
        .complete(&result(&parent, WorkerStatus::Succeeded), 2)
        .unwrap();
    assert_eq!(
        scheduler.state_of(&task("tsk_parent")),
        Some(TaskState::Verifying)
    );
    assert!(scheduler.dispatch(3).unwrap().is_none());

    scheduler.verify(&task("tsk_parent"), true, 4).unwrap();
    assert_eq!(
        scheduler.state_of(&task("tsk_parent")),
        Some(TaskState::Completed)
    );
    let child = scheduler.dispatch(5).unwrap().unwrap();
    assert_eq!(child.task_id, task("tsk_child"));
}

#[test]
fn cancellation_propagates_and_terminates() {
    let mut scheduler = Scheduler::new(
        dag(
            &["tsk_a", "tsk_b", "tsk_c"],
            &[("tsk_a", "tsk_b"), ("tsk_b", "tsk_c")],
        ),
        SchedulerConfig::default(),
    );
    let cancelled = scheduler.cancel_tree(&task("tsk_a"), 0).unwrap();
    assert_eq!(cancelled.len(), 3);
    for id in ["tsk_a", "tsk_b", "tsk_c"] {
        assert_eq!(scheduler.state_of(&task(id)), Some(TaskState::Cancelled));
    }
}

#[test]
fn budget_and_attempt_receipts_are_recorded_on_failure() {
    let mut scheduler = Scheduler::new(dag(&["tsk_a"], &[]), SchedulerConfig::default());
    let assignment = scheduler.dispatch(0).unwrap().unwrap();
    scheduler
        .complete(&result(&assignment, WorkerStatus::Failed), 1)
        .unwrap();
    assert_eq!(scheduler.state_of(&task("tsk_a")), Some(TaskState::Queued));
    assert!(scheduler
        .receipts()
        .iter()
        .any(|receipt| receipt.status == "FAILED"));
    assert!(scheduler.dispatch(2).unwrap().is_some());
}

fn optional_edge(from: &str, to: &str) -> TaskEdge {
    TaskEdge {
        optional: true,
        ..edge(from, to)
    }
}

/// Free every worker slot the way an operator confirming process exit
/// would. Without this the retry loop is bounded by the worker pool, not by
/// the recovery policy, and the test would measure the wrong thing.
fn confirm_all_workers(scheduler: &mut Scheduler, max_workers: usize) {
    for index in 0..max_workers {
        let _ = scheduler.confirm_worker_stopped(&WorkerId::new(format!("w{index}")));
    }
}

/// Drive `tsk_a` through every attempt its policy allows, ending in Failed.
fn exhaust_producer(scheduler: &mut Scheduler) {
    let producer = scheduler.dispatch(0).unwrap().unwrap();
    scheduler
        .complete(&result(&producer, WorkerStatus::Failed), 1)
        .unwrap();
    assert_eq!(
        scheduler.state_of(&task("tsk_a")),
        Some(TaskState::Queued),
        "first failure retries under the default policy of 2 attempts"
    );
    let producer = scheduler.dispatch(2).unwrap().unwrap();
    scheduler
        .complete(&result(&producer, WorkerStatus::Failed), 3)
        .unwrap();
    assert_eq!(scheduler.state_of(&task("tsk_a")), Some(TaskState::Failed));
}

#[test]
fn lease_expiry_is_bounded_by_max_attempts() {
    let mut scheduler = Scheduler::new(
        dag(&["tsk_a"], &[]),
        SchedulerConfig {
            max_workers: 2,
            lease_ttl_ms: 100,
            ..SchedulerConfig::default()
        },
    );
    let mut now = 0u64;
    let mut dispatches = 0usize;
    while scheduler.dispatch(now).unwrap().is_some() {
        confirm_all_workers(&mut scheduler, 2);
        dispatches += 1;
        now = now.saturating_add(100);
        if dispatches == 8 {
            // An unbounded retry loop lands here; the policy bound stops
            // the loop before this arm.
            break;
        }
    }
    assert_eq!(
        dispatches, 2,
        "a lost worker consumes an attempt just like a reported failure, \
         so RecoveryPolicy::max_attempts must stop the loop"
    );
    assert_eq!(scheduler.state_of(&task("tsk_a")), Some(TaskState::Failed));
    assert!(
        scheduler
            .receipts()
            .iter()
            .any(|receipt| receipt.status == "RETRY_EXHAUSTED"),
        "the terminal decision leaves a receipt"
    );
}

#[test]
fn a_consumer_of_a_failed_producer_is_failed_not_stuck() {
    let mut scheduler = Scheduler::new(
        dag(&["tsk_a", "tsk_b"], &[("tsk_a", "tsk_b")]),
        SchedulerConfig::default(),
    );
    exhaust_producer(&mut scheduler);

    assert_eq!(
        scheduler.state_of(&task("tsk_b")),
        Some(TaskState::Failed),
        "a consumer whose producer can never complete must not sit in \
         Pending forever with no signal"
    );
    assert!(scheduler.receipts().iter().any(|receipt| {
        receipt.task_id == task("tsk_b") && receipt.status == "DEPENDENCY_FAILED"
    }));
    assert!(scheduler.ready_queue().is_empty());
    assert!(scheduler.dispatch(4).unwrap().is_none());
}

#[test]
fn dependency_failure_cascades_to_the_whole_subtree() {
    let mut scheduler = Scheduler::new(
        dag(
            &["tsk_a", "tsk_b", "tsk_c"],
            &[("tsk_a", "tsk_b"), ("tsk_b", "tsk_c")],
        ),
        SchedulerConfig::default(),
    );
    exhaust_producer(&mut scheduler);

    for id in ["tsk_b", "tsk_c"] {
        assert_eq!(
            scheduler.state_of(&task(id)),
            Some(TaskState::Failed),
            "{id} can never run once its producer is terminal-failed"
        );
    }
    let dead = scheduler
        .receipts()
        .iter()
        .filter(|receipt| receipt.status == "DEPENDENCY_FAILED")
        .count();
    assert_eq!(dead, 2, "both consumers carry their own receipt");
}

#[test]
fn an_optional_producer_failure_does_not_fail_its_consumer() {
    // The consumer may run without an optional producer's output.
    let graph = validate(
        &[TaskNode::new(task("tsk_a")), TaskNode::new(task("tsk_b"))],
        &[optional_edge("tsk_a", "tsk_b")],
        DagLimits::default(),
    )
    .unwrap();
    let mut scheduler = Scheduler::new(graph, SchedulerConfig::default());

    let producer = scheduler.dispatch(0).unwrap().unwrap();
    assert_eq!(producer.task_id, task("tsk_a"));
    scheduler
        .complete(&result(&producer, WorkerStatus::Failed), 1)
        .unwrap();
    assert_eq!(scheduler.state_of(&task("tsk_a")), Some(TaskState::Queued));
    assert!(
        !scheduler
            .receipts()
            .iter()
            .any(|receipt| receipt.status == "DEPENDENCY_FAILED"),
        "an optional producer is not a precondition"
    );

    // FIFO: tsk_b was queued behind tsk_a, so it drains next.
    let consumer = scheduler.dispatch(2).unwrap().unwrap();
    assert_eq!(
        consumer.task_id,
        task("tsk_b"),
        "the consumer never waited on an optional producer"
    );
    let producer = scheduler.dispatch(3).unwrap().unwrap();
    assert_eq!(producer.task_id, task("tsk_a"));
    scheduler
        .complete(&result(&producer, WorkerStatus::Failed), 4)
        .unwrap();
    assert_eq!(scheduler.state_of(&task("tsk_a")), Some(TaskState::Failed));
    assert_ne!(
        scheduler.state_of(&task("tsk_b")),
        Some(TaskState::Failed),
        "a terminal-failed optional producer must not kill its consumer"
    );
}

#[test]
fn a_full_ready_queue_is_reported_once_per_episode() {
    let mut scheduler = Scheduler::new(
        dag(&["tsk_a", "tsk_b", "tsk_c"], &[]),
        SchedulerConfig {
            max_workers: 1,
            queue_capacity: 1,
            ..SchedulerConfig::default()
        },
    );
    for now in 0..5 {
        let _ = scheduler.dispatch(now);
        confirm_all_workers(&mut scheduler, 1);
    }
    let rejected = scheduler
        .receipts()
        .iter()
        .filter(|receipt| receipt.status == "QUEUE_REJECTED")
        .count();
    assert_eq!(
        rejected, 2,
        "one receipt per task that could not enter the queue, not one per \
         refresh pass — otherwise a full queue grows receipts without bound"
    );
}

#[test]
fn a_heartbeat_keeps_a_slow_task_alive_past_its_ttl() {
    let mut scheduler = Scheduler::new(
        dag(&["tsk_a"], &[]),
        SchedulerConfig {
            lease_ttl_ms: 100,
            ..SchedulerConfig::default()
        },
    );
    let assignment = scheduler.dispatch(0).unwrap().unwrap();
    assert_eq!(
        scheduler
            .leases()
            .current(&task("tsk_a"))
            .unwrap()
            .expires_at_ms,
        100
    );

    scheduler
        .heartbeat(&task("tsk_a"), assignment.generation, 50)
        .unwrap();
    assert_eq!(
        scheduler
            .leases()
            .current(&task("tsk_a"))
            .unwrap()
            .expires_at_ms,
        150
    );

    // 120 is past the original TTL: without the renewal the lease would be
    // expired and the task fenced.
    assert!(scheduler.dispatch(120).unwrap().is_none());
    assert_eq!(scheduler.state_of(&task("tsk_a")), Some(TaskState::Running));
    assert_eq!(
        scheduler.leases().current(&task("tsk_a")).unwrap().state,
        crate::tasks::contract::LeaseState::Active
    );

    let stale = scheduler
        .heartbeat(&task("tsk_a"), assignment.generation - 1, 130)
        .unwrap_err();
    assert!(
        matches!(
            stale,
            SchedulerError::Lease(LeaseError::StaleGeneration { .. })
        ),
        "a heartbeat from a superseded attempt must be refused"
    );
}

#[test]
fn two_expiries_wedge_the_pool_until_the_quarantine_deadline() {
    let mut scheduler = Scheduler::new(
        dag(&["tsk_a", "tsk_b"], &[]),
        SchedulerConfig {
            max_workers: 2,
            lease_ttl_ms: 100,
            ..SchedulerConfig::default()
        },
    );
    assert!(scheduler.dispatch(0).unwrap().is_some());
    assert!(scheduler.dispatch(0).unwrap().is_some());

    // t = ttl: both leases expire and both slots stay occupied. Nothing in the
    // repo confirms a stopped process, so the pool is stuck — silently, with no
    // error and no way to recover, which is the defect this backstop closes.
    assert!(scheduler.dispatch(100).unwrap().is_none());
    assert_eq!(scheduler.occupancy(), 2);
    assert!(
        scheduler.dispatch(199).unwrap().is_none(),
        "still inside the quarantine window"
    );
    assert_eq!(scheduler.occupancy(), 2);

    // t = 2 * ttl: the backstop frees both slots and the pool moves again.
    assert!(scheduler.dispatch(300).unwrap().is_some());
    let quarantined: Vec<_> = scheduler
        .receipts()
        .iter()
        .filter(|receipt| receipt.status == "WORKER_QUARANTINED")
        .collect();
    assert_eq!(quarantined.len(), 2, "a force-freed slot is never silent");
    assert!(
        quarantined.iter().all(|receipt| receipt.fenced),
        "the receipt is a fence record, not a progress record"
    );
}

#[test]
fn quarantine_frees_a_slot_without_requeueing_or_unfencing() {
    let mut scheduler = Scheduler::new(
        dag(&["tsk_a", "tsk_b"], &[("tsk_a", "tsk_b")]),
        SchedulerConfig {
            max_workers: 1,
            lease_ttl_ms: 100,
            ..SchedulerConfig::default()
        },
    );
    let first = scheduler.dispatch(0).unwrap().unwrap();
    assert_eq!(first.task_id, task("tsk_a"));
    let holder = scheduler
        .leases()
        .current(&task("tsk_a"))
        .unwrap()
        .holder
        .clone();

    // First expiry: attempt 1 of 2, so the *expiry* path gives tsk_a a retry and
    // the slot becomes dead-but-unconfirmed.
    assert!(scheduler.dispatch(100).unwrap().is_none());
    assert_eq!(
        scheduler.state_of(&task("tsk_a")),
        Some(TaskState::RetryPending)
    );

    // Operator confirmation is the primary path; using it here reaches the
    // second expiry, where tsk_a runs out of attempts.
    scheduler.confirm_worker_stopped(&holder).unwrap();
    let second = scheduler.dispatch(150).unwrap().unwrap();
    assert_eq!(second.task_id, task("tsk_a"));
    assert_eq!(second.generation, 2);

    assert!(scheduler.dispatch(250).unwrap().is_none());
    assert_eq!(
        scheduler.state_of(&task("tsk_a")),
        Some(TaskState::Failed),
        "precondition: tsk_a is terminal, so it can never be re-queued again"
    );

    // Inside the quarantine window the safety property still holds: the slot is
    // held because its holder was never confirmed stopped.
    assert!(scheduler.dispatch(449).unwrap().is_none());
    assert_eq!(scheduler.occupancy(), 1);

    // t = expiry + 2 * ttl: the backstop frees the slot, which is the only
    // thing it was allowed to do.
    assert!(
        scheduler.dispatch(450).unwrap().is_none(),
        "nothing is dispatchable: the whole graph is terminal-failed now"
    );
    assert_eq!(scheduler.occupancy(), 0, "the pool recovered");
    assert_eq!(scheduler.state_of(&task("tsk_a")), Some(TaskState::Failed));
    assert_eq!(
        scheduler.state_of(&task("tsk_b")),
        Some(TaskState::Failed),
        "the freed slot let the cascade resolve instead of stranding tsk_b"
    );
    let after = scheduler.leases().current(&task("tsk_a")).unwrap();
    assert_eq!(
        after.state,
        crate::tasks::contract::LeaseState::Expired,
        "a quarantined slot does not unfence its lease"
    );
    assert_eq!(
        after.generation, 2,
        "the generation stays consumed, so a zombie on it is still fenced"
    );
    assert_eq!(
        scheduler
            .leases()
            .current(&task("tsk_b"))
            .map(|lease| lease.generation),
        None,
        "quarantine issues no lease of its own"
    );
    let fenced = scheduler
        .complete(&result(&second, WorkerStatus::Succeeded), 451)
        .unwrap_err();
    assert_eq!(fenced.generation, 2);
    assert_eq!(fenced.scheduler_epoch, scheduler.scheduler_epoch());
    assert_eq!(
        scheduler
            .receipts()
            .iter()
            .filter(|receipt| receipt.status == "WORKER_QUARANTINED")
            .count(),
        1
    );
}

#[test]
fn a_result_from_a_previous_incarnation_is_fenced_at_the_scheduler() {
    let mut scheduler =
        Scheduler::try_new(dag(&["tsk_a"], &[]), SchedulerConfig::default(), 4).unwrap();
    let assignment = scheduler.dispatch(0).unwrap().unwrap();
    assert_eq!(scheduler.scheduler_epoch(), 4);
    assert_eq!(
        scheduler
            .leases()
            .current(&task("tsk_a"))
            .unwrap()
            .scheduler_epoch,
        4
    );

    // A zombie from before the restart presents the same task, the same
    // generation counter and an epoch the new incarnation never issued.
    let error = scheduler
        .complete_from(&result(&assignment, WorkerStatus::Succeeded), 3, 1)
        .unwrap_err();
    assert_eq!(error.scheduler_epoch, 3);
    assert!(error.reason.contains("previous incarnation"));
    assert_eq!(
        scheduler.state_of(&task("tsk_a")),
        Some(TaskState::Running),
        "a stale-incarnation result must not consume the live lease"
    );
    assert!(scheduler
        .complete_from(&result(&assignment, WorkerStatus::Succeeded), 4, 1)
        .is_ok());
}

#[test]
fn a_config_that_could_wedge_the_scheduler_is_refused() {
    let graph = dag(&["tsk_a"], &[]);
    // Kubernetes `NewLeaderElector` validates in its constructor and refuses to
    // start; a 1 ms lease is the same mistake with a scheduler instead of a
    // leader.
    for lease_ttl_ms in [1, MIN_LEASE_TTL_MS - 1, MAX_LEASE_TTL_MS + 1] {
        let config = SchedulerConfig {
            lease_ttl_ms,
            ..SchedulerConfig::default()
        };
        assert!(
            matches!(
                Scheduler::try_new(graph.clone(), config, 0),
                Err(ConfigError::LeaseTtlOutOfRange { .. })
            ),
            "lease_ttl_ms {lease_ttl_ms} must be refused"
        );
    }

    // A renew deadline at or past the expiry would let a worker hold a lease the
    // scheduler has already given up on.
    let dead = SchedulerConfig {
        renew_deadline_ms: Some(30_000),
        ..SchedulerConfig::default()
    };
    assert!(matches!(
        Scheduler::try_new(graph.clone(), dead, 0),
        Err(ConfigError::RenewDeadlineNotBeforeExpiry { .. })
    ));

    // One heartbeat per renew deadline is not the five consecutive failed
    // renewals the Kubernetes ratio buys.
    for (heartbeat_interval_ms, heartbeats) in [(0, 0), (5_000, 4)] {
        let config = SchedulerConfig {
            heartbeat_interval_ms: Some(heartbeat_interval_ms),
            ..SchedulerConfig::default()
        };
        assert!(
            matches!(
                Scheduler::try_new(graph.clone(), config, 0),
                Err(ConfigError::HeartbeatTooSlow { .. })
            ),
            "heartbeat_interval_ms {heartbeat_interval_ms} leaves {heartbeats} \
             renewals inside the deadline"
        );
    }

    assert!(SchedulerConfig::default().validate().is_ok());
}

#[test]
fn a_bounded_drain_stops_at_the_batch_bound_and_leaves_the_rest_queued() {
    // 10 ready tasks, 2 free slots, bound 4: the POOL is the limit, not the
    // bound, and the surplus must stay queued rather than be dropped.
    let nodes = [
        "tsk_a", "tsk_b", "tsk_c", "tsk_d", "tsk_e", "tsk_f", "tsk_g", "tsk_h", "tsk_i", "tsk_j",
    ];
    let mut scheduler = Scheduler::new(
        dag(&nodes, &[]),
        SchedulerConfig {
            max_workers: 2,
            ..SchedulerConfig::default()
        },
    );
    let queued_before = scheduler.ready_queue();
    assert_eq!(queued_before.len(), 10);

    let passes_before = scheduler.refresh_passes();
    let batch = scheduler.dispatch_batch(0, 4).unwrap();

    assert_eq!(
        batch.len(),
        2,
        "min(max_dispatch_per_tick = 4, free slots = 2) = 2"
    );
    assert_eq!(
        scheduler.refresh_passes() - passes_before,
        1,
        "one whole-graph readiness walk per batch, not one per task: draining \
         two tasks here costs the same as dispatching one"
    );
    assert_eq!(batch[0].task_id, queued_before[0]);
    assert_eq!(batch[1].task_id, queued_before[1]);
    assert_eq!(scheduler.occupancy(), 2);
    assert_eq!(
        scheduler.ready_queue(),
        queued_before[2..],
        "the rest of the batch is still queued, in order, not dropped"
    );
}

#[test]
fn the_batch_bound_is_what_stops_a_tick_when_the_pool_is_not_the_limit() {
    let nodes = ["tsk_a", "tsk_b", "tsk_c", "tsk_d", "tsk_e", "tsk_f"];
    let mut scheduler = Scheduler::new(
        dag(&nodes, &[]),
        SchedulerConfig {
            max_workers: 6,
            ..SchedulerConfig::default()
        },
    );
    let queued_before = scheduler.ready_queue();
    assert_eq!(queued_before.len(), 6);

    let batch = scheduler.dispatch_batch(0, 2).unwrap();
    assert_eq!(batch.len(), 2, "6 free slots, a bound of 2");
    assert_eq!(scheduler.ready_queue(), queued_before[2..]);
    assert!(
        scheduler.dispatch_batch(0, 0).unwrap().is_empty(),
        "a zero bound dispatches nothing: a cap that silently exceeded itself \
         would not be a cap"
    );
    assert_eq!(
        scheduler.dispatch_batch(0, 6).unwrap().len(),
        4,
        "the next tick drains the remainder behind a single walk"
    );
    assert!(scheduler.ready_queue().is_empty());
}

#[test]
fn the_default_timing_keeps_the_kubernetes_ratio() {
    let config = SchedulerConfig::default();
    // 30 s lease / 20 s renew deadline / 4 s heartbeat == K8s 15 s / 10 s / 2 s.
    assert_eq!(config.effective_renew_deadline_ms(), 20_000);
    assert_eq!(config.effective_heartbeat_interval_ms(), 4_000);
    assert_eq!(
        config.effective_renew_deadline_ms() / config.effective_heartbeat_interval_ms(),
        HEARTBEATS_PER_RENEW_DEADLINE
    );
    assert_eq!(
        config.effective_renew_deadline_ms() * 3 / 2,
        config.lease_ttl_ms,
        "the renew deadline is 2/3 of the lease"
    );
}
