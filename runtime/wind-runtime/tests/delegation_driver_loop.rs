//! Delegation driver loop, exercised across the crate boundary (WA04 M4).
//!
//! The unit-level facts live next to the code they are about
//! (`agent/wind-agent/src/scheduler/`). What this file proves is the thing a
//! unit test inside the crate cannot: that the loop is reachable, and drivable
//! end to end, through the public surface alone -- `Scheduler`, `Driver`,
//! `TaskEventInbox` -- with no clock of its own and no thread.
//!
//! `FakeClock` supplies the time. Nothing here sleeps: every deadline in the
//! driver is an integer argument, so the whole file is a pure function of the
//! sequence of timestamps. The clock is used at 1 s granularity because
//! `wind_kernel::time::Timestamp` exposes whole seconds; the driver's own
//! arithmetic is millisecond-exact and `tests/system/delegation/worker_fencing.rs`
//! covers the fine-grained boundaries at 100 ms.

use wind_agent::scheduler::driver::{
    Driver, DriverConfig, DriverError, InMemoryInbox, InboxEvent, InboxOutcome, TaskEventInbox,
    IDLE_SLEEP_MS,
};
use wind_agent::scheduler::{Scheduler, SchedulerConfig};
use wind_agent::tasks::contract::LeaseState;
use wind_agent::{
    validate, Assignment, DagLimits, OutputContract, TaskEdge, TaskNode, TaskState, ValidatedDag,
    WorkerOutput, WorkerResult, WorkerStatus,
};
use wind_fixtures::FakeClock;
use wind_kernel::{Clock, TaskId};

/// 6 s lease, 4 s renew deadline: the Kubernetes 3/2 ratio, and the smallest
/// values `SchedulerConfig::validate` accepts, so this file goes through
/// `Scheduler::try_new` -- the gate a deployment uses -- instead of the
/// compatibility constructor the fine-grained fencing tests need.
const LEASE_TTL_MS: u64 = 6_000;
const RENEW_DEADLINE_MS: u64 = 4_000;
/// `QUARANTINE_TTL_MULTIPLIER * LEASE_TTL_MS`, counted from the expiry.
const QUARANTINE_AFTER_EXPIRY_MS: u64 = 2 * LEASE_TTL_MS;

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

fn config(max_workers: usize) -> SchedulerConfig {
    SchedulerConfig {
        max_workers,
        lease_ttl_ms: LEASE_TTL_MS,
        renew_deadline_ms: Some(RENEW_DEADLINE_MS),
        ..SchedulerConfig::default()
    }
}

fn scheduler_epoch() -> u64 {
    7
}

fn scheduler(max_workers: usize, nodes: &[&str], edges: &[(&str, &str)]) -> Scheduler {
    Scheduler::try_new(dag(nodes, edges), config(max_workers), scheduler_epoch())
        .expect("config passes the deployment gate")
}

fn driver(max_workers: usize, nodes: &[&str], edges: &[(&str, &str)]) -> Driver<InMemoryInbox> {
    driver_with(
        scheduler(max_workers, nodes, edges),
        InMemoryInbox::new(),
        DriverConfig::default(),
    )
}

fn driver_with<I: TaskEventInbox>(
    scheduler: Scheduler,
    inbox: I,
    config: DriverConfig,
) -> Driver<I> {
    Driver::new(scheduler, inbox, config).expect("config can make progress")
}

/// Whole seconds off the fake clock, as the millisecond integer the driver takes.
fn now_ms(clock: &FakeClock) -> u64 {
    clock.now().unix_seconds() as u64 * 1_000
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

fn statuses(driver: &Driver<InMemoryInbox>) -> Vec<String> {
    driver
        .scheduler()
        .receipts()
        .iter()
        .map(|receipt| receipt.status.clone())
        .collect()
}

fn lease_state(driver: &Driver<InMemoryInbox>, id: &str) -> LeaseState {
    driver
        .scheduler()
        .leases()
        .current(&task(id))
        .unwrap()
        .state
}

/// Defect 1. `expire_due` used to be reachable only from `dispatch()` and
/// `cancel_tree()`, so a loop with nothing to dispatch never noticed a dead
/// worker, and a stall was indistinguishable from a healthy idle system.
#[test]
fn an_idle_tick_still_reaps() {
    let clock = FakeClock::at_epoch();
    let mut driver = driver(1, &["tsk_a"], &[]);

    let report = driver.tick(now_ms(&clock)).unwrap();
    assert_eq!(report.dispatched.len(), 1);
    assert!(!report.idle, "a dispatch is work, so the loop stays hot");

    // The pool is full, the queue is empty, the graph has one task: this tick can
    // dispatch nothing, and must still reap.
    clock.advance_seconds(9);
    let report = driver.tick(now_ms(&clock)).unwrap();
    assert!(
        report.dispatched.is_empty(),
        "precondition: zero dispatches, so the expiry cannot have come from the \
         dispatch path"
    );
    assert_eq!(
        driver.scheduler().state_of(&task("tsk_a")),
        Some(TaskState::Queued),
        "a lost worker costs an attempt even when the loop had nothing to do, \
         and the same tick's readiness walk re-queues the retry"
    );
    assert_eq!(
        report.new_receipts, 1,
        "an expiry is diagnosed, never silent"
    );
    assert!(statuses(&driver)
        .iter()
        .any(|status| status == "LEASE_EXPIRED"));
    assert!(
        !report.idle,
        "an expiry is work: sleeping would delay the retry"
    );
    assert_eq!(
        driver.scheduler().occupancy(),
        1,
        "the slot is still held, because its holder was never confirmed stopped"
    );
}

/// Defect 2. Ten ready tasks, two free slots, bound four: `min(4, 2)` go out, the
/// rest stay queued, and the tick costs one readiness walk rather than one per
/// task.
#[test]
fn a_bounded_drain_costs_one_readiness_pass_per_tick() {
    let clock = FakeClock::at_epoch();
    let nodes = [
        "tsk_a", "tsk_b", "tsk_c", "tsk_d", "tsk_e", "tsk_f", "tsk_g", "tsk_h", "tsk_i", "tsk_j",
    ];
    let mut driver = driver_with(
        scheduler(2, &nodes, &[]),
        InMemoryInbox::new(),
        DriverConfig {
            max_dispatch_per_tick: 4,
            ..DriverConfig::default()
        },
    );
    let queued_before = driver.scheduler().ready_queue();
    assert_eq!(queued_before.len(), 10, "precondition: 10 ready tasks");

    let passes_before = driver.scheduler().refresh_passes();
    let report = driver.tick(now_ms(&clock)).unwrap();

    assert_eq!(report.dispatched.len(), 2, "min(4, free slots = 2)");
    assert_eq!(
        driver.scheduler().refresh_passes() - passes_before,
        1,
        "one whole-graph walk per tick, not one per task"
    );
    assert_eq!(report.dispatched[0].task_id, queued_before[0]);
    assert_eq!(report.dispatched[1].task_id, queued_before[1]);
    assert_eq!(
        driver.scheduler().ready_queue(),
        queued_before[2..],
        "the remainder stays queued, in order, not dropped"
    );
    assert_eq!(driver.scheduler().occupancy(), 2);
    assert_eq!(statuses(&driver), Vec::<String>::new());
}

/// Defect 3. The self-fence is the holder's half; the quarantine backstop is the
/// slot's half. Three deadlines, three distinct facts, all visible.
#[test]
fn a_silent_holder_is_told_to_stop_two_thirds_of_a_lease_before_it_dies() {
    let clock = FakeClock::at_epoch();
    let mut driver = driver(1, &["tsk_a"], &[]);
    let assignment = driver.tick(now_ms(&clock)).unwrap().dispatched.remove(0);
    let holder = driver
        .scheduler()
        .leases()
        .current(&assignment.task_id)
        .unwrap()
        .holder
        .clone();

    // 1. Just inside the renew deadline: silence is not yet a decision.
    clock.advance_seconds(3);
    let report = driver.tick(now_ms(&clock)).unwrap();
    assert!(report.fence_notices.is_empty());
    assert_eq!(lease_state(&driver, "tsk_a"), LeaseState::Active);

    // 2. At the renew deadline: one stop notice, lease untouched. Consuming the
    //    lease here would mean the expiry below never fires, so the quarantine
    //    clock never starts and the slot is held forever.
    clock.advance_seconds(1);
    let report = driver.tick(now_ms(&clock)).unwrap();
    assert_eq!(report.fence_notices.len(), 1, "{:?}", report.fence_notices);
    let notice = &report.fence_notices[0];
    assert_eq!(notice.task_id, task("tsk_a"));
    assert_eq!(notice.holder, holder);
    assert_eq!(notice.generation, assignment.generation);
    assert_eq!(notice.unrenewed_for_ms, RENEW_DEADLINE_MS);
    assert_eq!(lease_state(&driver, "tsk_a"), LeaseState::Active);
    assert!(
        driver
            .tick(now_ms(&clock))
            .unwrap()
            .fence_notices
            .is_empty(),
        "one notice per generation, not one per tick"
    );

    // 3. At the TTL: the lease expires, the slot is still occupied.
    clock.advance_seconds(2);
    let report = driver.tick(now_ms(&clock)).unwrap();
    assert_eq!(lease_state(&driver, "tsk_a"), LeaseState::Expired);
    assert!(report.fence_notices.is_empty(), "the lease is not Active");
    assert!(statuses(&driver)
        .iter()
        .any(|status| status == "LEASE_EXPIRED"));
    assert_eq!(driver.scheduler().occupancy(), 1);

    // 4. Inside the quarantine window the slot is still held: an unconfirmed
    //    process must never open a fake slot for a second writer.
    clock.advance_seconds(11);
    assert!(driver.tick(now_ms(&clock)).unwrap().dispatched.is_empty());
    assert_eq!(driver.scheduler().occupancy(), 1);

    // 5. At expiry + 2 * lease_ttl: the backstop force-frees the slot, records
    //    it, and the same tick refills it on a fresh generation.
    clock.advance_seconds(1);
    let report = driver.tick(now_ms(&clock)).unwrap();
    let quarantined: Vec<_> = driver
        .scheduler()
        .receipts()
        .iter()
        .filter(|receipt| receipt.status == "WORKER_QUARANTINED")
        .collect();
    assert_eq!(quarantined.len(), 1, "a force-freed slot is never silent");
    assert!(
        quarantined[0].fenced,
        "it is a fence record, not a progress record"
    );
    assert_eq!(
        report.dispatched.len(),
        1,
        "the freed slot is usable in the same tick"
    );
    assert_eq!(
        report.dispatched[0].generation,
        assignment.generation + 1,
        "a replacement never reuses the fenced generation"
    );
    assert_eq!(report.new_receipts, 1);
}

/// Airflow's `scheduler_idle_sleep_time`: spin while there is work, sleep only
/// when the tick proved it did nothing. `FakeClock` is advanced by exactly the
/// delay the driver asked for, and by nothing at all on a hot tick.
#[test]
fn the_loop_sleeps_exactly_when_it_proved_it_did_nothing() {
    let clock = FakeClock::at_epoch();
    let mut cooling = driver(2, &["tsk_a"], &[]);

    // Hot: something was dispatched, so the caller must not sleep.
    let report = cooling.tick(now_ms(&clock)).unwrap();
    assert_eq!(report.dispatched.len(), 1);
    assert!(!report.idle);
    assert_eq!(cooling.sleep_for(&report), None);

    // Idle: the queue is empty, a slot is free, nothing is due.
    let report = cooling.tick(now_ms(&clock)).unwrap();
    assert!(report.dispatched.is_empty());
    assert_eq!(report.new_receipts, 0);
    assert!(report.applied.is_empty());
    assert!(report.fence_notices.is_empty());
    assert!(report.idle);
    assert_eq!(cooling.sleep_for(&report), Some(IDLE_SLEEP_MS));

    // One source at a time: a stop notice is work, and so is a consumed row.
    let mut noticed = driver(1, &["tsk_a"], &[]);
    noticed.tick(0).unwrap();
    let report = noticed.tick(RENEW_DEADLINE_MS).unwrap();
    assert_eq!(report.fence_notices.len(), 1);
    assert!(!report.idle);
    assert_eq!(noticed.sleep_for(&report), None);

    let mut consumed = driver(1, &["tsk_a"], &[]);
    let assignment = consumed.tick(0).unwrap().dispatched.remove(0);
    assert!(consumed.inbox_mut().append(InboxEvent::Heartbeat {
        seq: 0,
        epoch: scheduler_epoch(),
        task_id: task("tsk_a"),
        generation: assignment.generation,
        received_at_ms: 1,
    }));
    let report = consumed.tick(1_000).unwrap();
    assert!(report.dispatched.is_empty());
    assert_eq!(report.applied.len(), 1);
    assert_eq!(report.applied[0].outcome, InboxOutcome::Applied);
    assert!(!report.idle, "a consumed row is work");
    assert_eq!(consumed.sleep_for(&report), None);

    // `run_ticks` is the whole loop minus the clock and the sleep, so it is
    // where the pacing arithmetic can be asserted directly.
    let mut paced = driver(1, &["tsk_a"], &[]);
    let reports = paced.run_ticks(0, 3).unwrap();
    assert!(!reports[0].idle, "the first tick dispatches tsk_a");
    assert!(reports[1].idle);
    assert!(reports[2].idle);
    assert_eq!(reports[0].now_ms, 0);
    assert_eq!(reports[1].now_ms, 0, "a hot tick must not burn wall time");
    assert_eq!(reports[2].now_ms, IDLE_SLEEP_MS);
}

/// Defect 4. A result that was persisted instead of handed over is applied while
/// the loop can dispatch nothing, and the tick that applied it dispatched
/// nothing.
#[test]
fn an_early_result_is_applied_not_lost() {
    let clock = FakeClock::at_epoch();
    let mut driver = driver(1, &["tsk_a", "tsk_b"], &[("tsk_a", "tsk_b")]);
    let assignment = driver.tick(now_ms(&clock)).unwrap().dispatched.remove(0);
    assert_eq!(assignment.task_id, task("tsk_a"));

    // The worker finished and the result was written to the inbox, not handed
    // to the scheduler. tsk_b is blocked behind verification, so the next tick
    // can dispatch nothing.
    assert!(driver.inbox_mut().append(InboxEvent::WorkerResult {
        seq: 0,
        epoch: scheduler_epoch(),
        result: result(&assignment, WorkerStatus::Succeeded),
        received_at_ms: 1_000,
    }));

    clock.advance_seconds(1);
    let report = driver.tick(now_ms(&clock)).unwrap();
    assert!(report.dispatched.is_empty());
    assert_eq!(report.applied.len(), 1);
    assert_eq!(report.applied[0].outcome, InboxOutcome::Applied);
    assert_eq!(report.applied[0].task_id, task("tsk_a"));
    assert_eq!(
        driver.scheduler().state_of(&task("tsk_a")),
        Some(TaskState::Verifying),
        "a result that arrived before the parent advanced is applied, not lost"
    );
    assert!(
        driver.inbox().pending().is_empty(),
        "the row was consumed, so it is not offered again"
    );
    assert!(!report.idle, "consuming a row is work");

    driver
        .scheduler_mut()
        .verify(&task("tsk_a"), true, now_ms(&clock))
        .unwrap();
    let report = driver.tick(now_ms(&clock)).unwrap();
    assert_eq!(report.dispatched.len(), 1);
    assert_eq!(report.dispatched[0].task_id, task("tsk_b"));
}

/// The inbox is drained BEFORE the sweep, so a renewal that is already queued
/// proves life in this very tick. Sweeping first would serve a stop notice to a
/// worker whose heartbeat was sitting in the queue.
#[test]
fn a_queued_heartbeat_postpones_the_stop_notice_and_keeps_the_lease() {
    // Control: the same timeline with no renewal must produce a notice.
    let mut silent = driver(1, &["tsk_a"], &[]);
    silent.tick(0).unwrap();
    assert_eq!(
        silent.tick(RENEW_DEADLINE_MS).unwrap().fence_notices.len(),
        1,
        "precondition: without a renewal the deadline is reached and the holder \
         must be told to stop"
    );

    let mut renewing = driver(1, &["tsk_a"], &[]);
    let assignment = renewing.tick(0).unwrap().dispatched.remove(0);
    assert_eq!(assignment.generation, 1);
    assert!(renewing.inbox_mut().append(InboxEvent::Heartbeat {
        seq: 0,
        epoch: scheduler_epoch(),
        task_id: task("tsk_a"),
        generation: assignment.generation,
        // The worker reported a second ago; the scheduler observes it at 3 s.
        received_at_ms: 1_000,
    }));

    let report = renewing.tick(3_000).unwrap();
    assert_eq!(report.applied[0].outcome, InboxOutcome::Applied);
    assert!(
        report.fence_notices.is_empty(),
        "the inbox is drained before the sweep, so a queued renewal counts now"
    );
    assert_eq!(
        renewing
            .scheduler()
            .leases()
            .current(&task("tsk_a"))
            .unwrap()
            .expires_at_ms,
        LEASE_TTL_MS + 1_000,
        "the lease moves to observed_at + ttl"
    );
    assert_eq!(lease_state(&renewing, "tsk_a"), LeaseState::Active);
}

/// A result from before a restart is refused by the inbox phase, and the row is
/// consumed anyway so it cannot be redelivered forever.
#[test]
fn a_result_from_a_previous_incarnation_is_refused_by_the_inbox_phase() {
    let mut stale = driver(1, &["tsk_a"], &[]);
    let assignment = stale.tick(0).unwrap().dispatched.remove(0);
    assert_eq!(assignment.generation, 1);
    assert!(stale.inbox_mut().append(InboxEvent::WorkerResult {
        seq: 0,
        // The generation is 1 in both incarnations. Only the epoch differs.
        epoch: scheduler_epoch() - 1,
        result: result(&assignment, WorkerStatus::Succeeded),
        received_at_ms: 1,
    }));

    let report = stale.tick(1_000).unwrap();
    assert_eq!(report.applied.len(), 1);
    assert_eq!(report.applied[0].outcome, InboxOutcome::StaleEpoch);
    assert!(report.applied[0].reason.contains("epoch 6"));
    assert_eq!(
        stale.scheduler().state_of(&task("tsk_a")),
        Some(TaskState::Running),
        "a pre-restart result must not advance anything"
    );
    assert!(
        stale.inbox().pending().is_empty(),
        "an event that can never succeed must not be redelivered forever"
    );
}

#[test]
fn a_driver_that_cannot_dispatch_is_refused_in_the_constructor() {
    let error = Driver::new(
        scheduler(1, &["tsk_a"], &[]),
        InMemoryInbox::new(),
        DriverConfig {
            max_dispatch_per_tick: 0,
            ..DriverConfig::default()
        },
    )
    .unwrap_err();
    assert_eq!(
        error,
        DriverError::NoDispatchBudget {
            max_dispatch_per_tick: 0
        },
        "a driver that dispatches nothing is a stall with a heartbeat"
    );
}

/// No wall clock, no sleep, no thread: the same timestamps must produce the same
/// decisions and the same receipt trail every run. The receipt trail is the
/// durable record, so it must not depend on hash order, allocation or timing.
#[test]
fn the_same_ticks_produce_the_same_receipts_in_the_same_order() {
    let run = || {
        let mut replay = driver(2, &["tsk_a", "tsk_b"], &[]);
        let mut ticks = Vec::new();
        let mut push = |report: &wind_agent::scheduler::driver::TickReport| {
            ticks.push((
                report
                    .dispatched
                    .iter()
                    .map(|assignment| (assignment.task_id.to_string(), assignment.generation))
                    .collect::<Vec<_>>(),
                report.fence_notices.len(),
                report.new_receipts,
                report.idle,
            ));
        };
        for now in [0u64, 0, RENEW_DEADLINE_MS, LEASE_TTL_MS, LEASE_TTL_MS] {
            push(&replay.tick(now).unwrap());
        }
        // The tail: expiry, then the quarantine backstop, then a refill.
        let quarantine_at = LEASE_TTL_MS + QUARANTINE_AFTER_EXPIRY_MS;
        for now in [quarantine_at - 1, quarantine_at, quarantine_at] {
            push(&replay.tick(now).unwrap());
        }
        (ticks, statuses(&replay))
    };

    let (first_ticks, first_receipts) = run();
    let (second_ticks, second_receipts) = run();
    assert_eq!(first_ticks, second_ticks, "tick decisions must be stable");
    assert_eq!(first_receipts, second_receipts);
    assert!(
        first_receipts.len() >= 4,
        "precondition: the run exercised several receipt paths, got {first_receipts:?}"
    );
    assert!(
        first_receipts
            .iter()
            .any(|status| status == "WORKER_QUARANTINED"),
        "the backstop fired, so the timeline really reached the tail: {first_receipts:?}"
    );
}
