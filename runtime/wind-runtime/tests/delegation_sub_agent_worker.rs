//! WA04 M3: the sub-agent worker.
//!
//! Every case runs the real composition root: one `Storage` with its ownership
//! lock, the real `DelegationWriter`, the real `SqliteBudgetLedger` and the real
//! `wind_agent::Scheduler`. Nothing is faked below the seam under test - the
//! turn body is a [`SubAgentTurn`] because that is the boundary the composition
//! root itself owns, and one case (the first) runs the production
//! [`AgentLoopTurn`] with the deterministic scripted provider so the production
//! body is not left unexercised.
//!
//! What is proven, one test per claim:
//!
//! 1. two workers on different tasks run at the same time and each land exactly
//!    one `worker_results` record;
//! 2. the heartbeat keeps a lease alive across a turn longer than one interval,
//!    and it demonstrably runs on a different thread from the turn;
//! 3. a cancelled worker flushes a terminal record, releases its slot, and the
//!    parent stays non-terminal until the acknowledgement;
//! 4. cancel propagates transitively to a child of a child and then stops;
//! 5. usage-unknown holds the reservation instead of releasing it;
//! 6. a role without the spawn capability cannot spawn, a role with it can;
//! 7. a worker fenced mid-run cannot write, and a receipt says so;
//! 8. the three bounds fail three different ways: queue, hard error naming the
//!    count, durable lifetime backstop.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use wind_agent::{BudgetAmount, SchedulerConfig, TaskState, WorkerRole, WorkerStatus};
use wind_fixtures::{DeterministicIds, FakeClock};
use wind_kernel::{SessionId, TaskId};
use wind_runtime::delegation::{
    AgentLoopTurn, ChildPlan, ContextIsolation, DelegationConfig, DelegationError, DelegationPlan,
    DelegationRuntime, RolePolicy, SubAgentOutcome, SubAgentRequest, SubAgentTurn, SPAWN_SUBAGENT,
};
use wind_runtime::{
    AgentSettings, Clock, CostRoutingSettings, GatewaySettings, IdSource, LoggingMode,
    ProviderConfig, ProviderInstanceSettings, RuntimeOptions, WindRuntime,
};

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

const TEST_ROLE_GRANTS: [&str; 2] = ["fs:read", "fs:write"];

struct Harness {
    _dir: tempfile::TempDir,
    runtime: Arc<WindRuntime>,
    session: SessionId,
}

fn scripted_config(scenario: &str) -> ProviderConfig {
    let model = "scripted/main";
    ProviderConfig {
        config_version: 1,
        default_instance: Some("scripted-main".to_string()),
        instances: vec![ProviderInstanceSettings {
            id: "scripted-main".to_string(),
            provider: "scripted".to_string(),
            protocol: "scripted".to_string(),
            endpoint: None,
            credential_ref: None,
            model: model.to_string(),
            scenario: Some(scenario.to_string()),
            fallback_models: Vec::new(),
            connect_timeout_ms: None,
            first_token_timeout_ms: None,
            idle_timeout_ms: None,
            overall_timeout_ms: None,
            max_output_tokens: None,
        }],
        gateway: GatewaySettings::default(),
        agent: AgentSettings {
            model: Some(model.to_string()),
            ..AgentSettings::default()
        },
        cost: CostRoutingSettings::default(),
        loaded_files: Vec::new(),
    }
}

/// The workspace the production turn body needs: a tool policy, a sandbox
/// profile and a provider config on disk, exactly as the P01 harness writes
/// them. The coding loop reads all three before it dispatches anything.
fn write_workspace(root: &Path, scenario: &str) {
    let config = root.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("sandbox.toml"),
        "default_profile = \"workspace-write\"\nrequire_process_isolation = false\nrequire_network_isolation = false\n",
    )
    .unwrap();
    std::fs::write(
        config.join("policy.toml"),
        r#"
version = 1
default_read_only = "ALLOW"
default_mutation = "ALLOW"
default_external = "DENY"
hard_deny_outside_workspace = true
hard_deny_sandbox_unavailable = false
"#,
    )
    .unwrap();
    std::fs::write(
        config.join("providers.toml"),
        format!(
            r#"config_version = 1
default_instance = "scripted-main"
[[instance]]
id = "scripted-main"
provider = "scripted"
protocol = "scripted"
model = "scripted/main"
scenario = "{scenario}"
"#
        ),
    )
    .unwrap();
}

fn harness(scenario: &str) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    write_workspace(dir.path(), scenario);
    let mut options = RuntimeOptions::new(dir.path());
    options.logging_mode = LoggingMode::External;
    options.artifact_grace = Some(Duration::from_millis(0));
    options.provider_config = Some(scripted_config(scenario));
    options.env = Some(BTreeMap::new());
    let clock: Arc<dyn Clock> = Arc::new(FakeClock::at_epoch());
    options.clock = Some(clock);
    let ids: Arc<dyn IdSource> = Arc::new(DeterministicIds::new());
    options.id_source = Some(ids);
    let runtime = Arc::new(WindRuntime::open(options).expect("runtime opens"));
    let receipt = runtime
        .sessions
        .create_for_workspace(dir.path(), "new", Some("delegation-session"))
        .expect("create session");
    let raw = receipt.result.as_ref().unwrap()["session_id"]
        .as_str()
        .unwrap()
        .to_string();
    let session = SessionId::new(raw).unwrap();
    runtime
        .sessions
        .start(&session, Some("delegation-start"))
        .expect("activate session");
    Harness {
        _dir: dir,
        runtime,
        session,
    }
}

fn config(harness: &Harness, workers: usize) -> DelegationConfig {
    DelegationConfig {
        scheduler: SchedulerConfig {
            max_workers: workers,
            // 5 s is the shortest lease the scheduler accepts. A 40 ms
            // heartbeat is well inside the "five beats per renew deadline"
            // floor (3333 / 40 = 83), so a blocking turn crosses many
            // intervals without the test taking five seconds to prove it.
            lease_ttl_ms: 5_000,
            heartbeat_interval_ms: Some(40),
            ..SchedulerConfig::default()
        },
        workspace_root: harness._dir.path().to_path_buf(),
        ..DelegationConfig::default()
    }
}

fn task(id: &str) -> TaskId {
    TaskId::new(id).expect("canonical task id")
}

fn child(id: &str, role: WorkerRole, goal: &str) -> ChildPlan {
    ChildPlan::new(task(id), role, goal)
}

fn open(
    harness: &Harness,
    plan: DelegationPlan,
    config: DelegationConfig,
) -> Arc<DelegationRuntime> {
    DelegationRuntime::open(Arc::clone(&harness.runtime), plan, config)
        .unwrap_or_else(|error| panic!("delegation runtime opens: {error}"))
}

// ---------------------------------------------------------------------------
// Controllable turn body
// ---------------------------------------------------------------------------

/// What the test can see about the workers it started.
#[derive(Default)]
struct Observed {
    entered: Mutex<Vec<TaskId>>,
    entered_signal: Condvar,
    threads: Mutex<BTreeMap<TaskId, ThreadId>>,
    teardowns: Mutex<Vec<TaskId>>,
    teardown_calls: AtomicUsize,
}

impl Observed {
    fn enter(&self, id: &TaskId) {
        self.entered.lock().unwrap().push(id.clone());
        self.entered_signal.notify_all();
    }

    /// Wait until `count` distinct workers are inside their turn.
    fn wait_for_workers(&self, count: usize, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut guard = self.entered.lock().unwrap();
        while guard.len() < count {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (next, _) = self.entered_signal.wait_timeout(guard, remaining).unwrap();
            guard = next;
        }
        true
    }

    fn thread_of(&self, id: &TaskId) -> Option<ThreadId> {
        self.threads.lock().unwrap().get(id).copied()
    }
}

/// The turn body a test installs: given the task and the request, the outcome.
type TurnBody = Box<dyn Fn(&TaskId, &SubAgentRequest<'_>) -> SubAgentOutcome + Send + Sync>;

struct TestTurn {
    observed: Arc<Observed>,
    body: TurnBody,
}

impl TestTurn {
    fn new(
        observed: Arc<Observed>,
        body: impl Fn(&TaskId, &SubAgentRequest<'_>) -> SubAgentOutcome + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            observed,
            body: Box::new(body),
        })
    }
}

impl SubAgentTurn for TestTurn {
    fn run(&self, request: &SubAgentRequest<'_>) -> SubAgentOutcome {
        let id = request.ticket.assignment.task_id.clone();
        self.observed
            .threads
            .lock()
            .unwrap()
            .insert(id.clone(), std::thread::current().id());
        self.observed.enter(&id);
        (self.body)(&id, request)
    }

    fn teardown(&self, request: &SubAgentRequest<'_>) {
        self.observed.teardown_calls.fetch_add(1, Ordering::SeqCst);
        self.observed
            .teardowns
            .lock()
            .unwrap()
            .push(request.ticket.assignment.task_id.clone());
    }

    fn tears_down(&self) -> bool {
        true
    }
}

fn succeeded() -> SubAgentOutcome {
    SubAgentOutcome::Succeeded {
        artifacts: Vec::new(),
        evidence: Vec::new(),
        usage: BudgetAmount::new(1, 0, 10),
    }
}

/// A one-shot release gate a turn body can block on.
struct Gate {
    open: Mutex<bool>,
    signal: Condvar,
}

impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            open: Mutex::new(false),
            signal: Condvar::new(),
        })
    }

    fn release(&self) {
        *self.open.lock().unwrap() = true;
        self.signal.notify_all();
    }

    fn wait(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut guard = self.open.lock().unwrap();
        while !*guard {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (next, _) = self.signal.wait_timeout(guard, remaining).unwrap();
            guard = next;
        }
        true
    }
}

/// Report the cancellation once the turn observes it. The body blocks until its
/// token fires, so a test that cancels before the turn starts still terminates.
fn cancel_aware_body() -> impl Fn(&TaskId, &SubAgentRequest<'_>) -> SubAgentOutcome + Send + Sync {
    move |_, request| {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !request.cancel.is_cancelled() && Instant::now() < deadline {
            request.cancel.wait_timeout(Duration::from_millis(10));
        }
        SubAgentOutcome::Cancelled
    }
}

fn result_rows(runtime: &DelegationRuntime) -> usize {
    runtime
        .storage()
        .read(|conn| {
            let mut statement = conn
                .raw()
                .prepare("SELECT COUNT(*) FROM worker_results")
                .map_err(wind_runtime::StorageError::from)?;
            statement
                .query_row([], |row| row.get::<_, i64>(0))
                .map(|count| count.max(0) as usize)
                .map_err(wind_runtime::StorageError::from)
        })
        .expect("count worker_results")
}

// ---------------------------------------------------------------------------
// 1 + production body: one real sub-agent turn
// ---------------------------------------------------------------------------

/// The production [`AgentLoopTurn`] against the real coding loop and the
/// deterministic provider. Everything below swaps the turn body out; this is
/// the one case that proves the seam is wired to something that works.
#[test]
fn m3_a_production_turn_runs_the_coding_loop_and_lands_one_record() {
    // A scenario with no tool call: the loop is entered for real, a real turn is
    // dispatched through the router and committed durably, and nothing is left
    // that would need a verification plan this test would then have to invent.
    let harness = harness("text-basic");
    let plan = DelegationPlan::new(
        harness.session.clone(),
        vec![child("tsk_prod", WorkerRole::Implementer, "say hello")],
    );
    let runtime = open(&harness, plan, config(&harness, 1));
    runtime.set_turn(Arc::new(AgentLoopTurn::new(Arc::clone(&harness.runtime))));

    let report = runtime.pump(runtime.now_ms()).expect("pump");
    assert_eq!(report.dispatched.len(), 1, "one worker started");
    assert!(
        runtime.wait_idle(Duration::from_secs(60)),
        "the sub-agent turn did not finish"
    );

    let ticket = &report.dispatched[0];
    let row = runtime
        .worker_result(
            &ticket.assignment.assignment_id,
            ticket.assignment.generation,
        )
        .expect("read the terminal record")
        .expect("a worker turn always lands exactly one record");
    assert!(!row.fenced, "the only writer was the accepted one: {row:?}");
    assert_eq!(
        row.status,
        WorkerStatus::Succeeded.as_str(),
        "the scripted turn completes: {row:?}"
    );
    assert_eq!(result_rows(&runtime), 1);
    // A success is a CLAIM, not an authority: integration verification is still
    // owed before the task may complete.
    assert_eq!(
        runtime.task_state(&task("tsk_prod")),
        Some(TaskState::Verifying)
    );
    assert!(runtime.heartbeat_report(&task("tsk_prod")).is_some());
}

// ---------------------------------------------------------------------------
// 1. two workers, two tasks, one record each
// ---------------------------------------------------------------------------

#[test]
fn m3_two_workers_run_concurrently_and_each_land_exactly_one_record() {
    let harness = harness("g04-no-verify");
    let plan = DelegationPlan::new(
        harness.session.clone(),
        vec![
            child("tsk_a", WorkerRole::Implementer, "a"),
            child("tsk_b", WorkerRole::Verifier, "b"),
        ],
    );
    let runtime = open(&harness, plan, config(&harness, 2));

    let both_inside = Arc::new((Mutex::new(0_usize), Condvar::new()));
    let gate = both_inside.clone();
    let turn = TestTurn::new(Arc::new(Observed::default()), move |_, _| {
        // Each worker refuses to finish until the OTHER one is inside its turn.
        // A pool that ran them one after another could never satisfy this, which
        // is what makes it a concurrency assertion and not a sleep.
        let (count, signal) = &*gate;
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut seen = count.lock().unwrap();
        *seen += 1;
        signal.notify_all();
        while *seen < 2 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return SubAgentOutcome::Failed {
                    reason: "the second worker never started".to_string(),
                    usage: BudgetAmount::ZERO,
                };
            }
            let (next, _) = signal.wait_timeout(seen, remaining).unwrap();
            seen = next;
        }
        drop(seen);
        succeeded()
    });
    runtime.set_turn(turn);

    let report = runtime.pump(runtime.now_ms()).expect("pump");
    assert_eq!(report.dispatched.len(), 2, "both tasks were dispatched");
    assert!(
        runtime.wait_idle(Duration::from_secs(30)),
        "both workers finished"
    );

    let mut statuses = Vec::new();
    for ticket in &report.dispatched {
        let row = runtime
            .worker_result(
                &ticket.assignment.assignment_id,
                ticket.assignment.generation,
            )
            .expect("read the terminal record")
            .unwrap_or_else(|| panic!("{} landed no record", ticket.assignment.task_id));
        assert!(!row.fenced, "a live lease accepts its own result: {row:?}");
        assert_eq!(row.status, WorkerStatus::Succeeded.as_str());
        statuses.push(row.status);
    }
    statuses.sort();
    assert_eq!(statuses, vec!["SUCCEEDED", "SUCCEEDED"]);
    assert_eq!(
        result_rows(&runtime),
        2,
        "one record per turn, never two and never one shared"
    );
    assert_eq!(runtime.occupancy(), 0, "both slots were confirmed free");
}

// ---------------------------------------------------------------------------
// 2. the heartbeat is on another thread, and it keeps the lease alive
// ---------------------------------------------------------------------------

#[test]
fn m3_the_heartbeat_keeps_the_lease_alive_from_a_different_thread() {
    let harness = harness("g04-no-verify");
    let plan = DelegationPlan::new(
        harness.session.clone(),
        vec![child("tsk_hb", WorkerRole::Implementer, "block a while")],
    );
    let runtime = open(&harness, plan, config(&harness, 1));
    let observed = Arc::new(Observed::default());
    let gate = Gate::new();
    let worker_gate = Arc::clone(&gate);
    runtime.set_turn(TestTurn::new(Arc::clone(&observed), move |_, _| {
        worker_gate.wait(Duration::from_secs(30));
        succeeded()
    }));

    let report = runtime.pump(runtime.now_ms()).expect("pump");
    let ticket = &report.dispatched[0];
    let id = task("tsk_hb");
    assert!(
        observed.wait_for_workers(1, Duration::from_secs(10)),
        "the turn started and is now blocking"
    );

    // The turn thread is parked inside `run`. Read the lease, let several
    // heartbeat intervals pass, read it again. If the heartbeat shared the
    // turn's thread it could not have moved at all - the thread is blocked on a
    // condvar, not on a timer.
    let before = runtime
        .lease_of(&id)
        .expect("the lease exists while the worker runs")
        .expires_at_ms;
    std::thread::sleep(Duration::from_millis(400));
    let during = runtime
        .lease_of(&id)
        .expect("the lease still exists")
        .expires_at_ms;
    assert!(
        during > before,
        "the lease was renewed while the turn thread was blocked ({before} -> {during})"
    );
    assert!(
        during - before >= 120,
        "a 40 ms heartbeat ran several times across 400 ms of a blocked turn, so \
         the deadline moved by the elapsed time, not by a token amount"
    );

    gate.release();
    assert!(runtime.wait_idle(Duration::from_secs(30)));

    let beat = runtime
        .heartbeat_report(&id)
        .expect("the supervisor reported");
    assert!(
        beat.renewals >= 3,
        "400 ms of a blocked turn at a 40 ms interval is many beats: {:?}",
        beat
    );
    assert_eq!(beat.stopped_because, None);
    let worker_thread = observed
        .thread_of(&id)
        .expect("the turn recorded its own thread");
    assert_ne!(
        beat.thread, worker_thread,
        "the heartbeat must not share the agent loop's thread"
    );

    let row = runtime
        .worker_result(
            &ticket.assignment.assignment_id,
            ticket.assignment.generation,
        )
        .expect("read the terminal record")
        .expect("a record exists");
    assert!(!row.fenced, "a renewed lease was never given up");
    assert_eq!(runtime.task_state(&id), Some(TaskState::Verifying));
}

// ---------------------------------------------------------------------------
// 3. cancel: flush, release the slot, and the parent waits for the ack
// ---------------------------------------------------------------------------

#[test]
fn m3_a_cancelled_worker_flushes_a_record_and_releases_its_slot() {
    let harness = harness("g04-no-verify");
    let parent = child("tsk_parent", WorkerRole::Integrator, "supervise")
        .budgeted(BudgetAmount::new(10, 10, 10_000), BudgetAmount::ZERO);
    let kid = child("tsk_kid", WorkerRole::Implementer, "work")
        .child_of(task("tsk_parent"))
        .budgeted(
            BudgetAmount::new(2, 2, 2_000),
            BudgetAmount::new(1, 1, 1_000),
        );
    // No data edge: an integrator outlives the children it forked, so the child
    // has to be runnable while the parent is still running. That is also what
    // makes the parent's non-terminal window observable.
    let plan = DelegationPlan::new(harness.session.clone(), vec![parent, kid]);
    let runtime = open(&harness, plan, config(&harness, 2));

    let observed = Arc::new(Observed::default());
    let parent_gate = Gate::new();
    let gate_for_turn = Arc::clone(&parent_gate);
    let cancel_gate = Gate::new();
    let cancel_waiter = Arc::clone(&cancel_gate);
    runtime.set_turn(TestTurn::new(Arc::clone(&observed), move |id, request| {
        if *id == task("tsk_kid") {
            // Observes the cancel, dwells so the test can look at the
            // unacknowledged window, then reports.
            let deadline = Instant::now() + Duration::from_secs(10);
            while !request.cancel.is_cancelled() && Instant::now() < deadline {
                request.cancel.wait_timeout(Duration::from_millis(10));
            }
            std::thread::sleep(Duration::from_millis(200));
            cancel_waiter.release();
            return SubAgentOutcome::Cancelled;
        }
        // The parent ignores the cancel for the length of the test, so the
        // "non-terminal until the ack" claim has something to hold against.
        gate_for_turn.wait(Duration::from_secs(30));
        succeeded()
    }));

    let report = runtime.pump(runtime.now_ms()).expect("pump");
    assert_eq!(report.dispatched.len(), 2);
    let kid_ticket = report
        .dispatched
        .iter()
        .find(|ticket| ticket.assignment.task_id == task("tsk_kid"))
        .expect("the child was dispatched");
    assert!(
        observed.wait_for_workers(2, Duration::from_secs(10)),
        "both turns started"
    );

    let cancel = runtime.cancel_subtree(&task("tsk_parent")).expect("cancel");
    assert!(cancel.requested.contains(&task("tsk_kid")));

    // The child has observed the cancel but has not acknowledged it yet.
    cancel_gate.wait(Duration::from_secs(10));
    assert!(
        !runtime
            .task_state(&task("tsk_parent"))
            .unwrap()
            .is_terminal(),
        "the parent stays non-terminal until the whole tree acknowledges"
    );
    assert_eq!(
        runtime.task_state(&task("tsk_kid")),
        Some(TaskState::Running),
        "a cancel request is not a transition: the child still owes a record"
    );
    assert!(
        runtime.live_workers().contains(&task("tsk_kid")),
        "the worker is still in the process of stopping"
    );

    // Wait for the child alone to finish.
    let deadline = Instant::now() + Duration::from_secs(20);
    while runtime.live_workers().contains(&task("tsk_kid")) {
        assert!(
            Instant::now() < deadline,
            "the cancelled child never stopped"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    let row = runtime
        .worker_result(
            &kid_ticket.assignment.assignment_id,
            kid_ticket.assignment.generation,
        )
        .expect("read the terminal record")
        .expect("a cancelled worker still owes exactly one record");
    assert_eq!(row.status, WorkerStatus::Cancelled.as_str(), "{row:?}");
    assert!(
        !row.fenced,
        "a cancel leaves the lease alone so the final record is accepted: {row:?}"
    );
    assert_eq!(
        runtime.task_state(&task("tsk_kid")),
        Some(TaskState::Cancelled)
    );
    assert_eq!(
        runtime.occupancy(),
        1,
        "the cancelled worker's slot was released by its own confirmation, and \
         only the parent's is still held"
    );
    assert!(
        observed
            .teardowns
            .lock()
            .unwrap()
            .contains(&task("tsk_kid")),
        "the sandbox teardown ran before the record was flushed"
    );

    parent_gate.release();
    assert!(runtime.wait_idle(Duration::from_secs(30)));
}

// ---------------------------------------------------------------------------
// 4. the cancel fixpoint, and its stop condition
// ---------------------------------------------------------------------------

#[test]
fn m3_cancel_propagates_to_a_child_of_a_child_and_stops() {
    let harness = harness("g04-no-verify");
    let plan = DelegationPlan::new(
        harness.session.clone(),
        vec![
            child("tsk_root", WorkerRole::Integrator, "root")
                .budgeted(BudgetAmount::new(10, 10, 10_000), BudgetAmount::ZERO),
            child("tsk_mid", WorkerRole::Implementer, "mid")
                .child_of(task("tsk_root"))
                .budgeted(
                    BudgetAmount::new(2, 2, 2_000),
                    BudgetAmount::new(1, 1, 1_000),
                ),
            child("tsk_leaf", WorkerRole::Verifier, "leaf")
                .child_of(task("tsk_mid"))
                .budgeted(
                    BudgetAmount::new(2, 2, 2_000),
                    BudgetAmount::new(1, 1, 1_000),
                ),
        ],
    );
    let runtime = open(&harness, plan, config(&harness, 3));
    let observed = Arc::new(Observed::default());
    runtime.set_turn(TestTurn::new(Arc::clone(&observed), cancel_aware_body()));

    let report = runtime.pump(runtime.now_ms()).expect("pump");
    assert_eq!(report.dispatched.len(), 3, "all three levels are live");
    assert!(observed.wait_for_workers(3, Duration::from_secs(10)));

    let cancel = runtime.cancel_subtree(&task("tsk_root")).expect("cancel");
    assert_eq!(
        cancel.requested,
        vec![task("tsk_root"), task("tsk_mid"), task("tsk_leaf")],
        "the fixpoint reached the grandchild, in breadth-first order"
    );
    assert_eq!(cancel.signalled, 3, "every live worker was signalled");
    assert_eq!(cancel.passes, 3, "one re-scan per task and then a stop");

    // A second request finds nothing new. That is the stop condition, and it is
    // what keeps a cyclic durable graph from turning a cancel into a loop.
    let again = runtime
        .cancel_subtree(&task("tsk_root"))
        .expect("cancel again");
    assert_eq!(again.requested.len(), 3, "no new tasks appeared");
    assert!(again
        .requested
        .iter()
        .all(|id| cancel.requested.contains(id)));

    assert!(runtime.wait_idle(Duration::from_secs(30)));
    for id in ["tsk_root", "tsk_mid", "tsk_leaf"] {
        assert_eq!(
            runtime.task_state(&task(id)),
            Some(TaskState::Cancelled),
            "{id} acknowledged the cancel"
        );
    }
}

// ---------------------------------------------------------------------------
// 5. usage-unknown holds the reservation
// ---------------------------------------------------------------------------

#[test]
fn m3_usage_unknown_holds_the_reservation_instead_of_releasing_it() {
    let harness = harness("g04-no-verify");
    let parent = child("tsk_budget", WorkerRole::Integrator, "pay for the child")
        .budgeted(BudgetAmount::new(10, 10, 10_000), BudgetAmount::ZERO);
    let kid = child("tsk_spender", WorkerRole::Implementer, "spend")
        .child_of(task("tsk_budget"))
        .budgeted(
            BudgetAmount::new(4, 4, 4_000),
            BudgetAmount::new(4, 4, 4_000),
        );
    let plan = DelegationPlan::new(harness.session.clone(), vec![parent, kid]);
    let runtime = open(&harness, plan, config(&harness, 2));
    runtime.set_turn(TestTurn::new(Arc::new(Observed::default()), |_, _| {
        SubAgentOutcome::UsageUnknown {
            reason: "the turn ended without a trustworthy usage measurement".to_string(),
        }
    }));

    let report = runtime.pump(runtime.now_ms()).expect("pump");
    assert_eq!(report.dispatched.len(), 2);
    assert!(runtime.wait_idle(Duration::from_secs(30)));

    let reservation = runtime
        .current_reservation(&task("tsk_budget"), &task("tsk_spender"))
        .expect("a reservation was taken before dispatch");
    assert_eq!(
        reservation.state,
        wind_agent::ReservationState::UsageUnknown,
        "an unmeasurable cost holds the hold; it never returns to the pool"
    );
    let account = runtime
        .budget_account(&task("tsk_budget"))
        .expect("the parent has an account");
    assert!(account.usage_unknown);
    assert_eq!(
        account.reserved,
        BudgetAmount::new(4, 4, 4_000),
        "the reserved amount is still held"
    );
    assert_eq!(
        account.available(),
        BudgetAmount::new(6, 6, 6_000),
        "the unconfirmed spend is not spendable again"
    );

    let ticket = report
        .dispatched
        .iter()
        .find(|ticket| ticket.assignment.task_id == task("tsk_spender"))
        .expect("the child was dispatched");
    let row = runtime
        .worker_result(
            &ticket.assignment.assignment_id,
            ticket.assignment.generation,
        )
        .expect("read the terminal record")
        .expect("a record exists");
    assert_eq!(
        row.status,
        WorkerStatus::Unknown.as_str(),
        "usage-unknown is its own terminal status, not a failure"
    );
}

// ---------------------------------------------------------------------------
// 6. deny-by-default child capability
// ---------------------------------------------------------------------------

#[test]
fn m3_a_role_may_only_spawn_when_it_opted_in_and_the_parent_granted_it() {
    let harness = harness("g04-no-verify");
    let mut policies = BTreeMap::new();
    policies.insert(
        WorkerRole::Verifier,
        RolePolicy::read_only().with_grants(["fs:read"]).forked(),
    );
    policies.insert(
        WorkerRole::Integrator,
        RolePolicy::read_only()
            .with_grants(TEST_ROLE_GRANTS)
            .spawning(),
    );
    policies.insert(
        WorkerRole::Implementer,
        // Opted in, but its parent never handed down the spawn grant.
        RolePolicy::read_only().with_grants(["fs:read"]).spawning(),
    );

    let mut root_grants = BTreeMap::new();
    root_grants.insert(
        task("tsk_root_turn"),
        vec![
            "fs:read".to_string(),
            "fs:write".to_string(),
            "admin".to_string(),
            SPAWN_SUBAGENT.to_string(),
        ],
    );
    root_grants.insert(
        task("tsk_strict_turn"),
        vec![
            "fs:read".to_string(),
            "fs:write".to_string(),
            "admin".to_string(),
        ],
    );

    let plan = DelegationPlan::new(
        harness.session.clone(),
        vec![
            child("tsk_root_turn", WorkerRole::Integrator, "integrate")
                .budgeted(BudgetAmount::new(10, 10, 10_000), BudgetAmount::ZERO),
            child("tsk_strict_turn", WorkerRole::Implementer, "implement")
                .budgeted(BudgetAmount::new(10, 10, 10_000), BudgetAmount::ZERO),
        ],
    );
    let mut config = config(&harness, 2);
    config.role_policies = policies;
    config.root_grants = root_grants;
    let runtime = open(&harness, plan, config);
    runtime.set_turn(TestTurn::new(Arc::new(Observed::default()), |_, _| {
        succeeded()
    }));

    runtime.pump(runtime.now_ms()).expect("pump");
    assert!(runtime.wait_idle(Duration::from_secs(30)));

    // The child's grants are the INTERSECTION, never a copy: `admin` is gone
    // because no role lists it, and the set is sorted so the comparison is a
    // comparison and not an accident of insertion order.
    assert_eq!(
        runtime.issued_grants(&task("tsk_root_turn")),
        vec![SPAWN_SUBAGENT, "fs:read", "fs:write"],
        "an integrator keeps the grants its role lists, including spawn"
    );
    assert_eq!(
        runtime.issued_grants(&task("tsk_strict_turn")),
        vec!["fs:read"],
        "an implementer keeps its role's grants and never inherits the parent's"
    );
    assert!(
        !runtime
            .issued_grants(&task("tsk_strict_turn"))
            .iter()
            .any(|g| g == SPAWN_SUBAGENT),
        "the parent did not grant spawn, so the role's opt-in is not enough"
    );

    let grandchild = |id: &str, parent: &str| {
        ChildPlan::new(task(id), WorkerRole::Implementer, "forked")
            .child_of(task(parent))
            .budgeted(
                BudgetAmount::new(2, 2, 2_000),
                BudgetAmount::new(1, 1, 1_000),
            )
    };

    // A role that opted in AND whose parent granted the capability: allowed.
    let admission = runtime
        .submit_child(
            &task("tsk_root_turn"),
            grandchild("tsk_fork_ok", "tsk_root_turn"),
        )
        .expect("an opted-in role with the grant may spawn");
    assert_eq!(admission.task_id, task("tsk_fork_ok"));
    assert!(
        admission.reservation_id.is_some(),
        "a spawned child reserves from its parent before it is ever dispatched"
    );
    assert!(!admission.dispatched, "stated, not implied");

    // The parent never granted the capability, so the role's opt-in does not
    // carry it.
    let refused = match runtime.submit_child(
        &task("tsk_strict_turn"),
        grandchild("tsk_fork_denied", "tsk_strict_turn"),
    ) {
        Err(error) => error,
        Ok(_) => panic!("a role must not spawn on its own authority"),
    };
    assert!(
        matches!(&refused, DelegationError::SpawnDenied { role, reason, .. }
            if *role == WorkerRole::Implementer && reason.contains(SPAWN_SUBAGENT)),
        "unexpected refusal: {refused}"
    );

    // And a role nobody configured is denied on both halves.
    let denied_by_default = wind_runtime::delegation::derive_grants(
        &[
            "fs:read".to_string(),
            "fs:write".to_string(),
            SPAWN_SUBAGENT.to_string(),
        ],
        &RolePolicy::read_only(),
    );
    assert!(
        denied_by_default.is_empty(),
        "an unconfigured role holds nothing, not a copy of the parent: {denied_by_default:?}"
    );
}

// ---------------------------------------------------------------------------
// 7. a fenced worker cannot write, and a receipt says so
// ---------------------------------------------------------------------------

#[test]
fn m3_a_worker_fenced_mid_run_cannot_write_and_a_receipt_says_so() {
    let harness = harness("g04-no-verify");
    let plan = DelegationPlan::new(
        harness.session.clone(),
        vec![child("tsk_zombie", WorkerRole::Implementer, "gets fenced")],
    );
    let runtime = open(&harness, plan, config(&harness, 1));
    let observed = Arc::new(Observed::default());
    let gate = Gate::new();
    let turn_gate = Arc::clone(&gate);
    runtime.set_turn(TestTurn::new(Arc::clone(&observed), move |_, _| {
        turn_gate.wait(Duration::from_secs(30));
        succeeded()
    }));

    let report = runtime.pump(runtime.now_ms()).expect("pump");
    let ticket = report.dispatched[0].clone();
    let id = task("tsk_zombie");
    assert!(observed.wait_for_workers(1, Duration::from_secs(10)));

    // A takeover while the worker is mid-turn: the durable lease is FENCED and
    // the in-memory one goes with it. Nothing tells the worker.
    assert!(
        runtime.fence_task(&id, runtime.now_ms()),
        "the durable assignment was fenced"
    );
    gate.release();
    assert!(runtime.wait_idle(Duration::from_secs(30)));

    let row = runtime
        .worker_result(
            &ticket.assignment.assignment_id,
            ticket.assignment.generation,
        )
        .expect("read the terminal record")
        .expect("a refused result is still recorded, as evidence");
    assert!(
        row.fenced,
        "the worker presented an answer under a fenced lease: {row:?}"
    );
    assert_eq!(
        runtime.task_state(&id),
        Some(TaskState::Cancelled),
        "the fenced worker did not advance the task to VERIFYING"
    );
    assert!(
        runtime
            .receipts()
            .iter()
            .any(|receipt| receipt.fenced && receipt.generation == ticket.assignment.generation),
        "a receipt names the refusal: {:?}",
        runtime.receipts()
    );
}

// ---------------------------------------------------------------------------
// 8. three bounds, three failure semantics
// ---------------------------------------------------------------------------

#[test]
fn m3_a_full_pool_queues_and_never_rejects() {
    let harness = harness("g04-no-verify");
    let plan = DelegationPlan::new(
        harness.session.clone(),
        vec![
            child("tsk_q1", WorkerRole::Implementer, "one"),
            child("tsk_q2", WorkerRole::Implementer, "two"),
            child("tsk_q3", WorkerRole::Implementer, "three"),
        ],
    );
    let runtime = open(&harness, plan, config(&harness, 1));
    let observed = Arc::new(Observed::default());
    let gate = Gate::new();
    let turn_gate = Arc::clone(&gate);
    runtime.set_turn(TestTurn::new(Arc::clone(&observed), move |_, _| {
        turn_gate.wait(Duration::from_secs(20));
        succeeded()
    }));

    let report = runtime.pump(runtime.now_ms()).expect("pump");
    assert_eq!(report.dispatched.len(), 1, "one slot, one dispatch");
    assert_eq!(report.queued, 2, "the rest are queued, not rejected");
    assert!(report.refused.is_empty(), "a full pool refuses nothing");
    assert!(runtime.ready().contains(&task("tsk_q3")));

    gate.release();
    assert!(runtime.wait_idle(Duration::from_secs(30)));
    // The queue drains on the next call rather than being lost.
    let second = runtime.pump(runtime.now_ms()).expect("pump");
    assert_eq!(second.dispatched.len(), 1, "the queue is not discarded");
    assert!(runtime.wait_idle(Duration::from_secs(30)));
}

#[test]
fn m3_too_many_nodes_is_a_hard_error_naming_the_count() {
    let harness = harness("g04-no-verify");
    let plan = DelegationPlan::new(
        harness.session.clone(),
        vec![
            child("tsk_n1", WorkerRole::Implementer, "one"),
            child("tsk_n2", WorkerRole::Implementer, "two"),
            child("tsk_n3", WorkerRole::Implementer, "three"),
        ],
    );
    let mut tight = config(&harness, 2);
    tight.max_nodes_per_call = 2;
    let refused = match DelegationRuntime::open(Arc::clone(&harness.runtime), plan.clone(), tight) {
        Err(error) => error,
        Ok(_) => panic!("three nodes must not fit a two-node call"),
    };
    match refused {
        DelegationError::NodeBudgetExceeded { requested, max } => {
            assert_eq!((requested, max), (3, 2));
            let rendered = DelegationError::NodeBudgetExceeded { requested, max }.to_string();
            assert!(
                rendered.contains('3') && rendered.contains('2'),
                "the error names both numbers: {rendered}"
            );
        }
        other => panic!("unexpected refusal: {other}"),
    }

    // Nothing was truncated and nothing was written: the same plan opens whole
    // the moment the cap allows it, and then all three tasks are runnable.
    let runtime = open(&harness, plan, config(&harness, 3));
    assert_eq!(runtime.ready().len(), 3, "no node was dropped on the floor");
}

#[test]
fn m3_the_lifetime_backstop_is_a_durable_count_and_zero_reservations_are_refused() {
    let harness = harness("g04-no-verify");
    let parent = child("tsk_life", WorkerRole::Integrator, "live forever")
        .budgeted(BudgetAmount::new(20, 20, 20_000), BudgetAmount::ZERO);
    let kid = child("tsk_life_kid", WorkerRole::Implementer, "one at a time")
        .child_of(task("tsk_life"))
        .budgeted(
            BudgetAmount::new(2, 2, 2_000),
            BudgetAmount::new(2, 2, 2_000),
        );
    let plan = DelegationPlan::new(harness.session.clone(), vec![parent, kid]);
    let mut config = config(&harness, 2);
    config.max_children_per_parent = 1;
    config.role_policies.insert(
        WorkerRole::Integrator,
        RolePolicy::read_only()
            .with_grants([SPAWN_SUBAGENT])
            .spawning(),
    );
    config
        .root_grants
        .insert(task("tsk_life"), vec![SPAWN_SUBAGENT.to_string()]);
    let runtime = open(&harness, plan, config);
    runtime.set_turn(TestTurn::new(Arc::new(Observed::default()), |_, _| {
        succeeded()
    }));
    runtime.pump(runtime.now_ms()).expect("pump");
    assert!(runtime.wait_idle(Duration::from_secs(30)));

    // A loop that spawns one child at a time never saturates a semaphore and
    // never trips a depth check. It does grow the durable `task_specs` rows,
    // and that is what the backstop counts.
    let grandchild = ChildPlan::new(task("tsk_life_grand"), WorkerRole::Implementer, "again")
        .budgeted(
            BudgetAmount::new(2, 2, 2_000),
            BudgetAmount::new(2, 2, 2_000),
        );
    let refused = runtime
        .submit_child(&task("tsk_life"), grandchild)
        .expect_err("the lifetime cap refuses the second child");
    match refused {
        DelegationError::ChildrenBudgetExceeded {
            parent,
            spawned,
            max,
        } => {
            assert_eq!(parent, task("tsk_life"));
            assert_eq!((spawned, max), (1, 1));
        }
        other => panic!("unexpected refusal: {other}"),
    }

    // A zero reservation is refused for the same reason: it is the one value
    // that makes an unbounded loop free.
    let zero = ChildPlan::new(task("tsk_free"), WorkerRole::Implementer, "free")
        .child_of(task("tsk_life"))
        .budgeted(BudgetAmount::new(2, 2, 2_000), BudgetAmount::ZERO);
    let refused = match runtime.submit_child(&task("tsk_life"), zero) {
        Err(error) => error,
        Ok(_) => panic!("a zero reservation must be refused"),
    };
    assert!(
        matches!(&refused, DelegationError::ZeroReservation { task: free } if *free == task("tsk_free")),
        "unexpected refusal: {refused}"
    );
}

#[test]
fn m3_context_isolation_is_a_per_role_field() {
    // The fork decision is read off the role, not guessed from the task. This
    // asserts the default (fresh) and the opt-in, without running a turn: a
    // heuristic would be indistinguishable here, and that is the point - the
    // value has to be a value.
    let fresh = RolePolicy::read_only().with_grants(["fs:read"]);
    assert_eq!(fresh.context, ContextIsolation::Fresh);
    let forked = fresh.clone().forked();
    assert_eq!(forked.context, ContextIsolation::Fork);
    assert_eq!(ContextIsolation::default(), ContextIsolation::Fresh);
}
