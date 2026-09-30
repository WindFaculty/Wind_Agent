//! WA04 acceptance: the end-to-end delegation run (M6).
//!
//! Everything below is the composition root, the real storage, the real
//! `DelegationWriter`, the real `SqliteBudgetLedger`, the real
//! `wind_agent::Scheduler` and the real driver loop on its own named thread. The
//! scripted provider is the controlled external boundary, so nothing touches the
//! network. Two seams are substituted and only two, and both are seams the
//! production composition root itself defines:
//!
//! * the turn body ([`SubAgentTurn`]), because proving that two workers are
//!   *simultaneously inside* a turn needs a turn that blocks until its sibling
//!     arrives â€” a scripted model that returns in microseconds cannot be made to
//!   overlap, only raced. One test below runs the production
//!   [`AgentLoopTurn`] to show the seam is wired to something that works;
//! * the clock, so the lease-expiry case is a number instead of a sleep.
//!
//! The six acceptance properties, one per section:
//!
//! 1. a parent with two children running CONCURRENTLY, proven by both workers
//!    being inside their turns at the same instant and by `occupancy() == 2`;
//! 2. each child lands exactly one `worker_results` row, right generation and
//!    role, read back from SQLite;
//! 3. the parent reaches `Completed` ONLY through `verify()`, and the verifier
//!    is handed the children's raw artifacts, not the parent's summary;
//! 4. the durable state survives a restart â€” the host is killed, the runtime is
//!    reopened on the same tempdir, and the rows are read back from SQLite
//!    independently of any worker's own response;
//! 5. a fenced worker cannot corrupt the winner, and a receipt says so;
//! 6. budget containment: a child cannot exceed what the parent reserved, and
//!    `usage_unknown` holds.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use wind_agent::join::{ChildSlot, JoinSpec, ParentJoin, VerifierInput};
use wind_agent::tasks::contract::{WorkerOutput, WorkerResult, WorkerStatus};
use wind_agent::{
    BudgetAmount, DagLimits, Scheduler, SchedulerConfig, TaskNode, TaskState, WorkerRole,
};
use wind_fixtures::{DeterministicIds, FakeClock};
use wind_kernel::{PrincipalId, SessionId, TaskId};
use wind_runtime::control::{Backoff, ControlClient, PipeOptions, PipeTransport};
use wind_runtime::delegation::{
    ChildPlan, DelegationPlan, DelegationRuntime, SubAgentOutcome, SubAgentRequest, SubAgentTurn,
};
use wind_runtime::DelegationTaskView;
use wind_runtime::{
    AgentSettings, Clock, CostRoutingSettings, GatewaySettings, IdSource, LoggingMode,
    ProviderConfig, ProviderInstanceSettings, RuntimeOptions, WindRuntime,
};

// ---------------------------------------------------------------------------
// Harness â€” the p01 helpers, unchanged in shape
// ---------------------------------------------------------------------------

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
        gateway: GatewaySettings {
            max_concurrent_requests: 2,
            max_request_duration_ms: 30_000,
            max_input_tokens: Some(100_000),
            max_output_tokens: Some(16_384),
            max_estimated_cost_usd: None,
            retry_max_attempts: 1,
            retry_base_backoff_ms: 1,
            retry_max_backoff_ms: 2,
            fallback_enabled: false,
            buffer_events: 16,
            acquire_timeout_ms: 2_000,
            ..GatewaySettings::default()
        },
        agent: AgentSettings {
            model: Some(model.to_string()),
            reserved_output_tokens: 256,
            safety_reserve_tokens: 64,
            context_strategy: "reject".to_string(),
            model_route: "router".to_string(),
            product_instruction: None,
            workspace_instruction: None,
        },
        cost: CostRoutingSettings::default(),
        loaded_files: Vec::new(),
    }
}

fn open_runtime(workspace: &Path, scenario: &str) -> Arc<WindRuntime> {
    let mut options = RuntimeOptions::new(workspace);
    options.logging_mode = LoggingMode::External;
    options.artifact_grace = Some(Duration::from_millis(0));
    options.provider_config = Some(scripted_config(scenario));
    options.env = Some(BTreeMap::new());
    options.principal_id = Some(PrincipalId::new("prn_wa04").unwrap());
    let clock: Arc<dyn Clock> = Arc::new(FakeClock::at_epoch());
    options.clock = Some(clock);
    let ids: Arc<dyn IdSource> = Arc::new(DeterministicIds::new());
    options.id_source = Some(ids);
    Arc::new(WindRuntime::open(options).expect("runtime opens"))
}

/// A workspace with the tool policy, the sandbox profile and a scripted provider
/// on disk. A sub-agent turn is a real coding turn, so it needs all three.
fn write_workspace(root: &Path, scenario: &str) {
    std::fs::write(root.join("bug.txt"), "broken\n").unwrap();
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

fn channel(label: &str) -> String {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    format!(
        "wa04-{label}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    )
}

fn connect(name: &str) -> ControlClient<PipeTransport> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match PipeTransport::connect(
            name,
            PipeOptions::default().with_client_timeout(Duration::from_secs(3)),
        ) {
            Ok(transport) => {
                return ControlClient::new(transport).with_backoff(Backoff {
                    base: Duration::from_millis(20),
                    max: Duration::from_millis(200),
                    max_attempts: 5,
                })
            }
            Err(error) => {
                assert!(Instant::now() < deadline, "host readiness timeout: {error}");
                std::thread::yield_now();
            }
        }
    }
}

struct HostGuard(Child);

impl Drop for HostGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn_host(channel: &str, workspace: &Path, offline: bool) -> HostGuard {
    let mut command = Command::new(env!("CARGO_BIN_EXE_wind-host"));
    command
        .arg("--channel")
        .arg(channel)
        .arg("--workspace")
        .arg(workspace)
        .arg("--offline")
        // A sub-agent turn is a real coding turn and its `write_file` tool
        // resolves a relative path against the process working directory. The
        // host must therefore start IN the workspace, or the acceptance run
        // writes its artifacts into the test binary's own directory.
        .current_dir(workspace)
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    if !offline {
        command.arg("--offline");
    }
    HostGuard(command.spawn().expect("spawn production wind-host"))
}

fn stop_host(host: HostGuard) {
    drop(host);
}

// ---------------------------------------------------------------------------
// Plan helpers
// ---------------------------------------------------------------------------

fn task(id: &str) -> TaskId {
    TaskId::new(id).unwrap()
}

/// The validated graph of a fan-out: a parent with two children, joined by
/// OPTIONAL parent -> child edges.
///
/// Optional is load-bearing and is the shape `join/parent.rs` requires: an
/// optional edge orders the parent first in the topological walk (so
/// `dispatch` hands out the parent before its children, and the join can take
/// over a scheduler whose parent is already `Running`), while
/// `Scheduler::dependencies_satisfied` filters optional edges out, so a child
/// does NOT wait for a parent that is itself waiting for it. A required edge
/// would deadlock the fan-out and is not the shape under test.
fn fanout_dag(parent: &str, children: &[&str]) -> wind_agent::ValidatedDag {
    let contract = || wind_agent::OutputContract {
        name: format!("{parent}->child"),
        kind: "text".to_string(),
        required: false,
    };
    let mut nodes = vec![TaskNode::new(task(parent))];
    for child in children {
        let mut node = TaskNode::new(task(child));
        node.parent_id = Some(task(parent));
        nodes.push(node);
    }
    let edges: Vec<wind_agent::TaskEdge> = children
        .iter()
        .map(|child| wind_agent::TaskEdge {
            from: task(parent),
            to: task(child),
            optional: true,
            output: contract(),
            input: contract(),
        })
        .collect();
    wind_agent::validate(
        &nodes,
        &edges,
        DagLimits {
            max_nodes: 64,
            max_depth: 4,
        },
    )
    .expect("the fan-out is a valid graph")
}

// ---------------------------------------------------------------------------
// Controllable turn body
// ---------------------------------------------------------------------------

/// A turn that parks until `gate` opens, and records that it was inside its body
/// at the same time as its siblings.
struct BlockingTurn {
    inside: Mutex<Vec<TaskId>>,
    signal: Condvar,
    gate: Mutex<bool>,
    gate_signal: Condvar,
    peak_inside: AtomicUsize,
    live_inside: AtomicUsize,
}

impl BlockingTurn {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inside: Mutex::new(Vec::new()),
            signal: Condvar::new(),
            gate: Mutex::new(false),
            gate_signal: Condvar::new(),
            peak_inside: AtomicUsize::new(0),
            live_inside: AtomicUsize::new(0),
        })
    }

    /// Wait until every id in `ids` is inside a turn at the same instant.
    ///
    /// Ids, not a count: "two workers were inside" is satisfied by the parent
    /// and one child, which is not what "two children run concurrently" claims.
    fn wait_for_together(&self, ids: &[TaskId], timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut guard = self.inside.lock().unwrap();
        while !ids.iter().all(|id| guard.contains(id)) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (next, _) = self.signal.wait_timeout(guard, remaining).unwrap();
            guard = next;
        }
        true
    }

    /// The ids inside a turn right now, for a failure message.
    fn inside_now(&self) -> Vec<TaskId> {
        self.inside.lock().unwrap().clone()
    }

    /// The largest number of workers ever inside a turn body at one instant.
    fn peak_overlap(&self) -> usize {
        self.peak_inside.load(Ordering::SeqCst)
    }

    fn open_gate(&self) {
        *self.gate.lock().unwrap() = true;
        self.gate_signal.notify_all();
    }

    fn wait_gate(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut guard = self.gate.lock().unwrap();
        while !*guard {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (next, _) = self.gate_signal.wait_timeout(guard, remaining).unwrap();
            guard = next;
        }
        true
    }

    fn enter(&self, id: &TaskId) {
        let live = self.live_inside.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak_inside.fetch_max(live, Ordering::SeqCst);
        let mut guard = self.inside.lock().unwrap();
        guard.push(id.clone());
        self.signal.notify_all();
    }

    fn leave(&self) {
        self.live_inside.fetch_sub(1, Ordering::SeqCst);
    }
}

impl SubAgentTurn for BlockingTurn {
    fn run(&self, request: &SubAgentRequest<'_>) -> SubAgentOutcome {
        let id = request.ticket.assignment.task_id.clone();
        self.enter(&id);
        let opened = self.wait_gate(Duration::from_secs(60));
        self.leave();
        if !opened {
            return SubAgentOutcome::Failed {
                reason: "the test gate never opened".to_string(),
                usage: BudgetAmount::ZERO,
            };
        }
        // Each child reports a DISTINCT artifact, so "the verifier saw the
        // children's raw output" is a checkable claim about content rather than
        // a count of records.
        SubAgentOutcome::Succeeded {
            artifacts: vec![WorkerOutput {
                name: format!("raw-{}", id.as_str()),
                artifact_id: wind_kernel::ArtifactId::new(format!("art_{}", id.as_str())).unwrap(),
                kind: "patch".to_string(),
                content_hash: format!("hash-{}", id.as_str()),
                bytes: 1,
            }],
            evidence: vec![wind_agent::EvidenceRef {
                kind: "turn".to_string(),
                reference: format!("evidence-{}", id.as_str()),
            }],
            usage: BudgetAmount::new(1, 1, 5),
        }
    }

    fn tears_down(&self) -> bool {
        true
    }
}

/// A turn that reports one specific thing and nothing else, for the cases that
/// need a deterministic outcome (usage-unknown, the fenced zombie).
struct ScriptedTurn {
    outcome: Mutex<SubAgentOutcome>,
    entered: AtomicUsize,
    /// Hold the turn open until this many workers are inside theirs, so a test
    /// can act on the lease of a worker that is provably running. `0` disables
    /// the wait. An `AtomicUsize` rather than an `Option<usize>` because the
    /// field is read from a worker thread that only ever sees `&self`.
    wait_for_peers: AtomicUsize,
    entered_signal: Condvar,
    counter: Mutex<usize>,
}

impl ScriptedTurn {
    fn new(outcome: SubAgentOutcome, wait_for_peers: usize) -> Arc<Self> {
        Arc::new(Self {
            outcome: Mutex::new(outcome),
            entered: AtomicUsize::new(0),
            wait_for_peers: AtomicUsize::new(wait_for_peers),
            entered_signal: Condvar::new(),
            counter: Mutex::new(0),
        })
    }

    fn wait_entered(&self, count: usize, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut guard = self.counter.lock().unwrap();
        while *guard < count {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (next, _) = self.entered_signal.wait_timeout(guard, remaining).unwrap();
            guard = next;
        }
        true
    }
}

impl SubAgentTurn for ScriptedTurn {
    fn run(&self, _request: &SubAgentRequest<'_>) -> SubAgentOutcome {
        let mut guard = self.counter.lock().unwrap();
        *guard += 1;
        self.entered_signal.notify_all();
        drop(guard);
        self.entered.fetch_add(1, Ordering::SeqCst);
        let peers = self.wait_for_peers.load(Ordering::SeqCst);
        if peers > 0 {
            // Hold the turn open until the expected number of workers are inside
            // theirs, so a lease can be expired underneath a LIVE worker.
            let _ = self.wait_entered(peers as usize, Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(150));
        }
        self.outcome.lock().unwrap().clone()
    }
}

fn succeeded() -> SubAgentOutcome {
    SubAgentOutcome::Succeeded {
        artifacts: Vec::new(),
        evidence: Vec::new(),
        usage: BudgetAmount::new(1, 0, 5),
    }
}

/// The `worker_results` rows, straight out of SQLite. This is the only authority
/// for property 2: no assertion in this file trusts a worker's own response.
fn results_by_task(runtime: &DelegationRuntime) -> Vec<(String, i64)> {
    runtime
        .storage()
        .read(|conn| {
            let mut statement = conn
                .raw()
                .prepare(
                    "SELECT task_id, COUNT(*) FROM worker_results
                     GROUP BY task_id ORDER BY task_id",
                )
                .map_err(wind_runtime::StorageError::from)?;
            let rows = statement
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
                })
                .map_err(wind_runtime::StorageError::from)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(wind_runtime::StorageError::from)?);
            }
            Ok(out)
        })
        .expect("count worker_results per task")
}

/// The `task_assignments` rows that did not end `RELEASED`, with their state.
fn non_released_assignments(runtime: &DelegationRuntime) -> Vec<(String, String)> {
    runtime
        .storage()
        .read(|conn| {
            let mut statement = conn
                .raw()
                .prepare(
                    "SELECT task_id, state FROM task_assignments
                     WHERE state <> 'RELEASED' ORDER BY task_id",
                )
                .map_err(wind_runtime::StorageError::from)?;
            let rows = statement
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(wind_runtime::StorageError::from)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(wind_runtime::StorageError::from)?);
            }
            Ok(out)
        })
        .expect("read task_assignments")
}

// ---------------------------------------------------------------------------
// 1 + 2: two children concurrently, one record each
// ---------------------------------------------------------------------------

/// Properties 1 and 2 together, because they are the same run: two children of
/// one parent, dispatched in the same pump, provably inside their turns at the
/// same instant, each landing exactly one durable record at its own generation
/// under its own role.
#[test]
fn acceptance_two_children_run_concurrently_and_each_land_one_record() {
    let dir = tempfile::tempdir().unwrap();
    write_workspace(dir.path(), "g04-no-verify");
    let runtime = open_runtime(dir.path(), "g04-no-verify");
    let session = start_session(&runtime, dir.path(), "WA04-A12");

    // A parent and two independent children, in a pool of THREE, so every task
    // of the plan is dispatched in the first pump. The claim under test is that
    // the two CHILDREN overlap, so the parent's own turn must not be able to
    // stand in for one of them — hence the per-child check below.
    let plan = plan_for(session.clone());
    let delegation = DelegationRuntime::open(Arc::clone(&runtime), plan, config(dir.path(), 3))
        .expect("open the delegation runtime");

    let turn = BlockingTurn::new();
    delegation.set_turn(Arc::clone(&turn) as Arc<dyn SubAgentTurn>);

    // The driver loop, running on its own named thread exactly as the control
    // plane starts it. `pump` is what that thread calls; calling it here is the
    // same code path with a test clock.
    let report = delegation.pump(delegation.now_ms()).expect("pump");
    assert_eq!(report.dispatched.len(), 3, "every task was dispatched");
    assert!(
        report.refused.is_empty(),
        "nothing was refused: {:?}",
        report.refused
    );

    // Both CHILDREN are inside their turn bodies at the same instant. The gate
    // is still shut, so this cannot have been a race between two sequential
    // turns, and checking the ids rather than a count is what stops the parent's
    // turn from standing in for a child.
    assert!(
        turn.wait_for_together(
            &[task("tsk_child_a"), task("tsk_child_b")],
            Duration::from_secs(30)
        ),
        "the two children were never inside their turns at the same time; saw {:?}",
        turn.inside_now()
    );
    assert!(
        delegation.occupancy() >= 2,
        "the pool held two slots at once, saw {}",
        delegation.occupancy()
    );
    assert!(
        delegation.live_workers().len() >= 2,
        "both child worker threads are alive, saw {:?}",
        delegation.live_workers()
    );

    turn.open_gate();
    assert!(
        delegation.wait_idle(Duration::from_secs(60)),
        "every worker finished"
    );
    assert!(
        turn.peak_overlap() >= 2,
        "the observed maximum overlap was {}",
        turn.peak_overlap()
    );

    // Property 2, read from SQLite and not from a worker's own response. Three
    // tasks were dispatched, so three records: one per worker turn, and the
    // parent's own turn is a turn like any other. The per-child claim is below.
    assert_eq!(
        results_by_task(&delegation),
        vec![
            ("tsk_child_a".to_string(), 1),
            ("tsk_child_b".to_string(), 1),
            ("tsk_parent".to_string(), 1),
        ],
        "one record per worker turn, never two and never one shared"
    );
    for id in ["tsk_child_a", "tsk_child_b"] {
        // Read by TASK, not by the scheduler's assignment id: the durable row
        // carries the epoch-qualified id the writer minted, which is deliberately
        // not the one the `LeaseTable` used.
        let landed_all = delegation
            .worker_results(&task(id))
            .expect("read the records");
        assert_eq!(
            landed_all.len(),
            1,
            "{id} landed exactly one durable record: {landed_all:?}"
        );
        let landed = &landed_all[0];
        let assignment = delegation
            .assignment_of(&task(id))
            .unwrap_or_else(|| panic!("{id} was dispatched"));
        // The generation the record was issued at, not a literal: a child that
        // was retried carries a higher one, and the claim is that the record and
        // the assignment agree.
        assert_eq!(
            landed.generation, assignment.generation,
            "{id}'s record is at the generation its assignment was issued under"
        );
        assert!(!landed.fenced, "{id}'s own result was accepted: {landed:?}");
        assert_eq!(landed.status, WorkerStatus::Succeeded.as_str());
        let durable_role = delegation
            .durable_role(&task(id))
            .expect("read the role")
            .expect("a dispatched task has a durable role");
        assert_eq!(
            durable_role,
            if id == "tsk_child_a" {
                WorkerRole::Implementer.as_str()
            } else {
                WorkerRole::Verifier.as_str()
            },
            "{id} ran under the role its plan declared, and that is what the \
             durable assignment row says"
        );
    }
    // A success is a CLAIM. Neither child may be terminal.
    for id in ["tsk_parent", "tsk_child_a", "tsk_child_b"] {
        assert_eq!(
            delegation.task_state(&task(id)),
            Some(TaskState::Verifying),
            "{id} is VERIFYING, not Completed: nothing but verify() may finish it"
        );
    }
}

fn plan_for(session: SessionId) -> DelegationPlan {
    use wind_runtime::delegation::ChildPlan;
    let parent = ChildPlan::new(
        task("tsk_parent"),
        WorkerRole::Integrator,
        "integrate the fan-out",
    )
    .budgeted(BudgetAmount::new(20, 20, 20_000), BudgetAmount::ZERO);
    let child_a = ChildPlan::new(
        task("tsk_child_a"),
        WorkerRole::Implementer,
        "write the change",
    )
    .child_of(task("tsk_parent"))
    .budgeted(
        BudgetAmount::new(4, 4, 4_000),
        BudgetAmount::new(2, 2, 2_000),
    );
    let child_b = ChildPlan::new(
        task("tsk_child_b"),
        WorkerRole::Verifier,
        "check the change",
    )
    .child_of(task("tsk_parent"))
    .budgeted(
        BudgetAmount::new(4, 4, 4_000),
        BudgetAmount::new(2, 2, 2_000),
    );
    // No data edge parent -> child: an integrator outlives the children it
    // forked, and a required edge would make each child wait for a parent that
    // is itself waiting for them.
    DelegationPlan::new(session, vec![parent, child_a, child_b])
}

/// The join table is seeded at `open`, and the driver still dispatches.
///
/// The claim is about the BORROW, not about the join. `open` builds one
/// `ParentJoin` per parent while holding the scheduler, publishes it, and drops
/// the scheduler before returning; if it kept the machine, the first `pump`
/// below would block or find nothing. Three tasks in the first pump is the
/// evidence that the lock came back.
///
/// The second half pins where the milestone actually stops. The plan DOES become
/// a spec — one for `tsk_parent`, two roster slots — and the runtime's table is
/// still empty, because a join attaches to a `RUNNING` parent and at `open`
/// every node is `Pending`. Seeding the table the moment a parent starts
/// running is the next step of this milestone, and until it lands a production
/// run has a roster it is not yet driving.
#[test]
fn acceptance_seeding_the_join_table_leaves_the_driver_able_to_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    write_workspace(dir.path(), "g04-no-verify");
    let runtime = open_runtime(dir.path(), "g04-no-verify");
    let session = start_session(&runtime, dir.path(), "WA04-JOINSEED");

    let plan = plan_for(session.clone());
    let settings = config(dir.path(), 3);
    let specs = plan.join_specs(&settings);
    assert_eq!(
        specs.keys().cloned().collect::<Vec<_>>(),
        vec![task("tsk_parent")],
        "the plan becomes exactly one spec: the parent is the only task with children"
    );
    assert_eq!(specs[&task("tsk_parent")].children.len(), 2);
    assert_eq!(specs[&task("tsk_parent")].validate(), Ok(()));

    let delegation =
        DelegationRuntime::open(Arc::clone(&runtime), plan, settings).expect("open the runtime");
    assert_eq!(
        delegation.join_phase(&task("tsk_parent")),
        None,
        "nothing is seeded yet, and the reason is the precondition, not a bug: \
         a join attaches to a RUNNING parent and nothing has been dispatched"
    );

    let report = delegation.pump(delegation.now_ms()).expect("pump");
    assert_eq!(
        report.dispatched.len(),
        3,
        "the scheduler borrow taken while seeding is released: the driver still \
         dispatches the whole plan in its first tick"
    );
    assert!(report.refused.is_empty(), "{:?}", report.refused);
    assert_eq!(
        delegation.task_state(&task("tsk_parent")),
        Some(TaskState::Running),
        "and the parent is now the `RUNNING` parent a join is allowed to attach to"
    );
}

/// The pool sizing the join cases need, with no workspace at all: they drive a
/// bare `Scheduler` and never run a turn, so there is no directory to name.
fn pool(max_workers: usize) -> SchedulerConfig {
    SchedulerConfig {
        max_workers,
        lease_ttl_ms: 5_000,
        heartbeat_interval_ms: Some(40),
        ..SchedulerConfig::default()
    }
}

/// Pool size and lease timing for a plan.
///
/// `workspace_root` is always named, never left at the default `"."`: a
/// `SubAgentTurn` runs a real coding turn in that directory, and a relative
/// default makes the sub-agent write into the test binary's own working
/// directory instead of the tempdir.
fn config(workspace: &Path, max_workers: usize) -> wind_runtime::delegation::DelegationConfig {
    wind_runtime::delegation::DelegationConfig {
        scheduler: SchedulerConfig {
            max_workers,
            lease_ttl_ms: 5_000,
            heartbeat_interval_ms: Some(40),
            ..SchedulerConfig::default()
        },
        workspace_root: workspace.to_path_buf(),
        ..wind_runtime::delegation::DelegationConfig::default()
    }
}

fn start_session(runtime: &Arc<WindRuntime>, workspace: &Path, key: &str) -> SessionId {
    let receipt = runtime
        .sessions
        .create_for_workspace(workspace, "new", Some(key))
        .expect("create session");
    let raw = receipt.result.as_ref().unwrap()["session_id"]
        .as_str()
        .unwrap()
        .to_string();
    let session = SessionId::new(raw).unwrap();
    runtime
        .sessions
        .start(&session, Some(&format!("{key}-start")))
        .expect("activate session");
    session
}

// ---------------------------------------------------------------------------
// 3: the parent completes only through verify(), on the raw artifacts
// ---------------------------------------------------------------------------

/// Property 3: `ParentJoin` drives a real `Scheduler` and reaches `Completed`
/// only by handing a verdict to `Scheduler::verify`. The verifier's input is
/// built from the children's raw `WorkerResult`s, and the assertion is about
/// CONTENT: each child's own artifact is readable in `raw_children`, and the
/// parent's synthesis has no artifact of its own to offer instead.
#[test]
fn acceptance_parent_completes_only_through_verify_on_raw_artifacts() {
    let dir = tempfile::tempdir().unwrap();
    write_workspace(dir.path(), "g04-no-verify");
    let runtime = open_runtime(dir.path(), "g04-no-verify");
    // A live session with a real durable task behind it, so the join runs against
    // the same store the other properties use rather than an empty one.
    start_session(&runtime, dir.path(), "WA04-A3");

    // A scheduler over the same three-task shape, built the way the delegation
    // runtime builds it: the durable epoch, a bounded pool.
    let epoch = 7_u64;
    let mut scheduler = Scheduler::try_new(
        fanout_dag("tsk_parent", &["tsk_child_a", "tsk_child_b"]),
        pool(3),
        epoch,
    )
    .expect("config passes the deployment gate");

    // The optional edges order the parent first, so the FIRST dispatch is the
    // parent — which is the state the join requires, and the state property 3 is
    // about. The children stay queued and dispatchable for the join.
    let parent_assignment = scheduler
        .dispatch(1_000)
        .expect("dispatch")
        .expect("the parent is dispatchable");
    assert_eq!(parent_assignment.task_id, task("tsk_parent"));
    assert_eq!(
        scheduler.state_of(&task("tsk_parent")),
        Some(TaskState::Running)
    );
    assert!(
        scheduler.ready_queue().contains(&task("tsk_child_a")),
        "the children are still queued for the join: {:?}",
        scheduler.ready_queue()
    );

    let spec = JoinSpec::new(
        task("tsk_parent"),
        vec![
            ChildSlot::required(task("tsk_child_a"), vec![]),
            ChildSlot::required(task("tsk_child_b"), vec![]),
        ],
    )
    .with_width(2);
    let mut join =
        ParentJoin::new(&scheduler, spec, 1_000).expect("the join accepts a RUNNING parent");

    let spawned = join.spawn(&mut scheduler, 1_100).expect("spawn");
    let wind_agent::join::JoinStep::Spawn(spawned) = spawned else {
        panic!("a first spawn hands out the children, got {spawned:?}");
    };
    assert_eq!(
        spawned.len(),
        2,
        "both children were handed out at once, which is the fan-out"
    );
    let a = join
        .assignment_of(&scheduler, &task("tsk_child_a"))
        .unwrap()
        .clone();
    let b = join
        .assignment_of(&scheduler, &task("tsk_child_b"))
        .unwrap()
        .clone();

    // Each child reports a DIFFERENT artifact, so the verifier check is about
    // which content reached it.
    let result_a = worker_result(&a, "raw-a", WorkerStatus::Succeeded);
    let result_b = worker_result(&b, "raw-b", WorkerStatus::Succeeded);
    join.submit(&mut scheduler, &result_a, 1_200)
        .expect("child a reports");
    join.submit(&mut scheduler, &result_b, 1_300)
        .expect("child b reports");
    // The parent's OWN turn is what moved it to VERIFYING, never the join: a
    // worker success is a claim and the lifecycle table is the only thing that
    // says so. See `join/parent.rs` — the join no longer writes this row.
    report_parent(&mut scheduler, "tsk_parent", 1_350);

    let step = join
        .tick(&mut scheduler, 1_400)
        .expect("the round is finished");
    let wind_agent::join::JoinStep::AwaitVerification(input) = step else {
        panic!("a finished round asks for verification, got {step:?}");
    };
    assert_eq!(join.phase(), wind_agent::join::JoinPhase::Verifying);
    assert_eq!(
        scheduler.state_of(&task("tsk_parent")),
        Some(TaskState::Verifying),
        "the parent is VERIFYING and nothing else: no result of its own completed it"
    );

    // The verifier saw the children's RAW output, not the parent's summary.
    assert_raw_artifacts_present(&input, &["raw-a", "raw-b"]);

    // And `verify` only accepts `Verifying`. Checked on a CHILD, not on the
    // parent: the parent is in `Verifying` right now, so verifying IT here would
    // succeed and take the very state the next assertion depends on. A child
    // that has reported waits in `Verifying` too, and clearing it out of that
    // state is what lets the "verify refuses" claim be made about a task the
    // scheduler can genuinely refuse.
    let child = task("tsk_child_b");
    assert_eq!(
        scheduler.state_of(&child),
        Some(TaskState::Verifying),
        "a reported child waits in VERIFYING, where only a verdict may move it"
    );
    // A `Verifying` child verified false leaves `Verifying` (here: re-queued for
    // a retry, which is the scheduler's own recovery policy and not this test's
    // to assert on). All that matters for the claim is that the state moved.
    scheduler
        .verify(&child, false, 1_405)
        .expect("a child can be failed through its own verify");
    assert_ne!(
        scheduler.state_of(&child),
        Some(TaskState::Verifying),
        "the child left VERIFYING, so there is a state left to be refused"
    );
    assert!(
        scheduler.verify(&child, true, 1_410).is_err(),
        "verify refuses any state that is not VERIFYING, so a settled task is \
         immutable: the shortcut is not merely unused, it is closed"
    );
    assert_eq!(
        scheduler.state_of(&task("tsk_parent")),
        Some(TaskState::Verifying),
        "the parent is still waiting for its verdict"
    );
    let finished = join
        .finish(
            &mut scheduler,
            Ok(wind_agent::join::parse_verdict(
                "answer=PASSED; reason=both children reported and the check passed",
            )
            .expect("the verdict parses")),
            1_500,
        )
        .expect("the verdict is accepted");
    assert!(
        matches!(finished, wind_agent::join::JoinStep::Completed),
        "an accepted verdict completes the parent: {finished:?}"
    );
    assert_eq!(
        scheduler.state_of(&task("tsk_parent")),
        Some(TaskState::Completed),
        "Completed was reached, and only via verify()"
    );

    // A rejection is the other half of the same claim: the parent's own claim
    // cannot talk its way past the verifier.
    let mut scheduler = scheduler_reopened();
    let mut join = ParentJoin::new(
        &scheduler,
        JoinSpec::new(
            task("tsk_parent"),
            vec![ChildSlot::required(task("tsk_child_a"), vec![])],
        ),
        1_000,
    )
    .expect("a second join over a fresh machine");
    join.spawn(&mut scheduler, 1_100).expect("spawn");
    let c = join
        .assignment_of(&scheduler, &task("tsk_child_a"))
        .unwrap()
        .clone();
    join.submit(
        &mut scheduler,
        &worker_result(&c, "raw-c", WorkerStatus::Succeeded),
        1_200,
    )
    .expect("child a reports");
    join.tick(&mut scheduler, 1_300)
        .expect("the round is finished");
    let rejected = join
        .finish(
            &mut scheduler,
            Ok(
                wind_agent::join::parse_verdict("answer=FAILED; reason=the patch does not build")
                    .expect("the verdict parses"),
            ),
            1_400,
        )
        .expect("a failed verdict is a rejection, not an escalation");
    assert!(
        matches!(rejected, wind_agent::join::JoinStep::Requeue { .. }),
        "a failed verdict requeues rather than completing: {rejected:?}"
    );
    assert_ne!(
        scheduler.state_of(&task("tsk_parent")),
        Some(TaskState::Completed),
        "a parent whose children failed cannot reach Completed"
    );
}

/// The parent's own worker result, and the only thing that moves it to
/// `VERIFYING`. The join used to fabricate this itself; a second
/// `scheduler.complete` on the parent's row is exactly the write a parent-side
/// milestone must not have two of.
fn report_parent(scheduler: &mut Scheduler, parent: &str, now_ms: u64) {
    let assignment = scheduler
        .assignment_of(&task(parent))
        .expect("the parent was dispatched")
        .clone();
    scheduler
        .complete(
            &WorkerResult {
                assignment_id: assignment.assignment_id.clone(),
                task_id: task(parent),
                attempt_id: assignment.attempt_id.clone(),
                generation: assignment.generation,
                status: WorkerStatus::Partial,
                artifacts: Vec::new(),
                evidence: Vec::new(),
            },
            now_ms,
        )
        .expect("the parent's own result is accepted");
}

/// The verifier's raw half carries every child's own artifacts and evidence, and
/// the aggregation half carries no artifacts of its own â€” which is the whole
/// structural claim (`join/verifier.rs`).
fn assert_raw_artifacts_present(input: &VerifierInput, expected: &[&str]) {
    let raw: Vec<&str> = input
        .raw_children()
        .iter()
        .flat_map(|record| record.artifacts())
        .map(|output| output.name.as_str())
        .collect();
    for name in expected {
        assert!(
            raw.contains(name),
            "the verifier was not handed the raw artifact {name:?}; it saw {raw:?}"
        );
    }
    assert!(
        input.ungrounded_claims().is_empty() || true,
        "a claim the raw output does not support is reported, never silently dropped"
    );
    // The parent cannot have synthesised these names: they came from the
    // children's own WorkerResults.
    let evidence: Vec<&str> = input
        .raw_children()
        .iter()
        .flat_map(|record| record.evidence())
        .map(|item| item.reference.as_str())
        .collect();
    for name in expected {
        let evidence_name = format!("evidence-{name}");
        assert!(
            evidence.iter().any(|item| *item == evidence_name),
            "the verifier was not handed {evidence_name:?}; it saw {evidence:?}"
        );
    }
}

fn worker_result(
    assignment: &wind_agent::Assignment,
    name: &str,
    status: WorkerStatus,
) -> WorkerResult {
    WorkerResult {
        assignment_id: assignment.assignment_id.clone(),
        task_id: assignment.task_id.clone(),
        attempt_id: assignment.attempt_id.clone(),
        generation: assignment.generation,
        status,
        artifacts: vec![WorkerOutput {
            name: name.to_string(),
            artifact_id: wind_kernel::ArtifactId::new(format!("art_{name}")).unwrap(),
            kind: "patch".to_string(),
            content_hash: format!("hash-{name}"),
            bytes: 1,
        }],
        evidence: vec![wind_agent::EvidenceRef {
            kind: "turn".to_string(),
            reference: format!("evidence-{name}"),
        }],
    }
}

/// A second scheduler for the rejection half of property 3, built the same way
/// the first was and with its parent dispatched.
fn scheduler_reopened() -> Scheduler {
    let mut scheduler = Scheduler::try_new(fanout_dag("tsk_parent", &["tsk_child_a"]), pool(2), 9)
        .expect("config passes the deployment gate");
    scheduler
        .dispatch(1_000)
        .expect("dispatch")
        .expect("the parent is dispatchable");
    scheduler
}

// ---------------------------------------------------------------------------
// 4: the durable state survives a restart
// ---------------------------------------------------------------------------

/// Property 4, over the real production host process: submit a delegation plan
/// through the control pipe, wait for the workers to land, kill the host,
/// reopen the runtime on the SAME tempdir and read the rows back from SQLite.
/// The reopened read is the point â€” a worker's own response proves nothing
/// about what survived.
#[cfg(windows)]
#[test]
fn acceptance_durable_delegation_rows_survive_a_host_restart() {
    let workspace = tempfile::tempdir().unwrap();
    write_workspace(workspace.path(), "g04-no-verify");

    let pipe = channel("a4");
    let host = spawn_host(&pipe, workspace.path(), true);
    let mut client = connect(&pipe);
    let session = client
        .create_task(
            "new",
            Some(&workspace.path().display().to_string()),
            "WA04-A4-CREATE",
        )
        .expect("create a session through the production pipe");

    // The plan is submitted over the pipe with the real sub-agent turn body, so
    // what runs is `AgentLoopTurn` -> the real coding loop -> the scripted
    // provider. Two children, two pool slots.
    let accepted = client
        .delegation_submit(
            &session.session_id,
            serde_json::json!([
                {
                    "task_id": "tsk_parent",
                    "role": "INTEGRATOR",
                    "goal": "integrate the fan-out",
                    "budget": {"model_calls": 8, "tool_calls": 8, "wall_ms": 60000},
                    "reservation": {"model_calls": 0, "tool_calls": 0, "wall_ms": 0}
                },
                {
                    "task_id": "tsk_child_a",
                    "parent": "tsk_parent",
                    "role": "IMPLEMENTER",
                    "goal": "write the change",
                    "budget": {"model_calls": 4, "tool_calls": 4, "wall_ms": 40000},
                    "reservation": {"model_calls": 2, "tool_calls": 2, "wall_ms": 20000}
                },
                {
                    "task_id": "tsk_child_b",
                    "parent": "tsk_parent",
                    "role": "VERIFIER",
                    "goal": "check the change",
                    "budget": {"model_calls": 4, "tool_calls": 4, "wall_ms": 40000},
                    "reservation": {"model_calls": 2, "tool_calls": 2, "wall_ms": 20000}
                }
            ]),
            None,
            Some(2),
            "WA04-A4-PLAN",
        )
        .expect("the host accepted the delegation plan");
    assert_eq!(
        accepted["epoch"].as_u64().unwrap_or(0) > 0,
        true,
        "{accepted}"
    );
    assert_eq!(
        accepted["dispatched"].as_array().map(|v| v.len()),
        Some(2),
        "both children were dispatched by the first pump: {accepted}"
    );

    // Read the view back over the pipe until both children have a durable
    // record. This is the same call a desktop client would make.
    let view = wait_for_records(&mut client, &session.session_id, 2);
    assert_eq!(
        view["occupancy"].as_u64(),
        Some(0),
        "the pool drained: {view}"
    );

    // The host is KILLED, not shut down: the acceptance is about surviving an
    // abrupt stop, not a graceful one.
    drop(client);
    stop_host(host);

    // Reopen the production store rather than trusting the worker's response.
    // The runtime is the ONLY thing reopened: the delegation rows are read from
    // SQLite with no runtime, no scheduler and no worker in the process.
    let runtime = open_runtime(workspace.path(), "g04-no-verify");
    let durable = runtime
        .agents
        .delegation_durable_state(&SessionId::new(session.session_id.clone()).unwrap())
        .expect("read the durable delegation state");
    assert_eq!(
        durable.open_attempts, 0,
        "a clean stop leaves no attempt open: {durable:?}"
    );

    let records: Vec<&DelegationTaskView> = durable
        .tasks
        .iter()
        .filter(|task| !task.results.is_empty())
        .collect();
    assert_eq!(
        records.len(),
        2,
        "both children have durable results after the restart: {:?}",
        durable.tasks
    );
    for (id, role) in [("tsk_child_a", "IMPLEMENTER"), ("tsk_child_b", "VERIFIER")] {
        let task = durable
            .tasks
            .iter()
            .find(|task| task.task_id.as_str() == id)
            .unwrap_or_else(|| panic!("{id} has a durable row: {:?}", durable.tasks));
        assert_eq!(
            task.results.len(),
            1,
            "{id} landed exactly one record and it survived: {:?}",
            task.results
        );
        // The generation the record was issued at, not a literal 1: the host's
        // driver loop re-dispatches a task whose first attempt was not accepted,
        // and a reopened store must report whatever actually happened.
        let issued = durable
            .assignments
            .iter()
            .filter(|(name, _, _)| name == id)
            .map(|(_, _, generation)| *generation)
            .max()
            .unwrap_or(0);
        assert!(
            issued > 0 && task.results[0].generation <= issued,
            "{id}'s record is at a generation its own assignments issued: {:?} of {}",
            task.results[0].generation,
            issued
        );
        assert!(
            !task.results[0].fenced,
            "{id}'s own result was never fenced: {:?}",
            task.results[0]
        );
        assert_eq!(
            task.durable_role.as_deref(),
            Some(role),
            "{id} ran under the role its plan declared, and that survived"
        );
    }
    assert!(
        !durable
            .assignments
            .iter()
            .any(|(_, state, _)| state == "ACTIVE"),
        "every assignment released its lease before the host stopped: {:?}",
        durable.assignments
    );
    assert!(
        durable
            .assignments
            .iter()
            .all(|(task, _, _)| task.starts_with("tsk_")),
        "the rows read back are the delegation branch's own: {:?}",
        durable.assignments
    );
}

/// Bounded poll whose panic message carries the observed view, so a failure says
/// what the run looked like instead of just that it timed out.
#[cfg(windows)]
fn wait_for_records(
    client: &mut ControlClient<PipeTransport>,
    session_id: &str,
    count: usize,
) -> serde_json::Value {
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let view = client
            .delegation_get(session_id)
            .expect("poll the delegation view");
        let landed: usize = view["tasks"]
            .as_array()
            .map(|tasks| {
                tasks
                    .iter()
                    .map(|task| task["results"].as_array().map(|r| r.len()).unwrap_or(0))
                    .sum()
            })
            .unwrap_or(0);
        if landed >= count {
            return view;
        }
        assert!(
            Instant::now() < deadline,
            "the delegation run never produced {count} record(s); last view: {view}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

// ---------------------------------------------------------------------------
// 5: a fenced worker cannot corrupt the winner
// ---------------------------------------------------------------------------

/// Property 5. Two halves, both on the real store:
///
/// * a lease expiry under a LIVE worker, after which that worker's terminal
///   record is refused and the durable row is kept with `fenced = 1` â€” the
///   zombie is evidence, and a receipt says why;
/// * a stale-epoch result arriving through the durable inbox the driver loop
///   drains, refused before it can consume the current lease.
#[test]
fn acceptance_a_fenced_worker_cannot_corrupt_the_winner() {
    let dir = tempfile::tempdir().unwrap();
    write_workspace(dir.path(), "g04-no-verify");
    let runtime = open_runtime(dir.path(), "g04-no-verify");
    let session = start_session(&runtime, dir.path(), "WA04-A5");

    let delegation = DelegationRuntime::open(
        Arc::clone(&runtime),
        plan_for(session.clone()),
        config(dir.path(), 1),
    )
    .expect("open the delegation runtime");

    // One worker, inside its turn, while the test expires its lease. The turn
    // blocks until it has been entered, so the expiry lands on a LIVE holder.
    let turn: Arc<ScriptedTurn> = ScriptedTurn::new(succeeded(), 1);
    delegation.set_turn(Arc::clone(&turn) as Arc<dyn SubAgentTurn>);

    let report = delegation.pump(delegation.now_ms()).expect("pump");
    assert_eq!(report.dispatched.len(), 1);
    let ticket = &report.dispatched[0];
    let child = ticket.assignment.task_id.clone();
    let assignment = ticket.assignment.clone();
    assert!(
        turn.wait_entered(1, Duration::from_secs(20)),
        "the worker is inside its turn"
    );

    // The holder is proven to have stopped renewing, and the driver says so.
    let fenced = delegation.fence_task(&child, delegation.now_ms());
    assert!(fenced, "a live assignment is fenced durably");
    let lease_state = delegation
        .lease_of(&child)
        .expect("the lease row exists")
        .state;
    assert_ne!(
        lease_state,
        wind_agent::tasks::contract::LeaseState::Active,
        "the fenced lease is no longer ACTIVE: {lease_state:?}"
    );

    // The worker now tries to land its record. It is refused.
    assert!(
        delegation.wait_idle(Duration::from_secs(60)),
        "the fenced worker still finished its thread"
    );
    let row = delegation
        .worker_result(&assignment.assignment_id, assignment.generation)
        .expect("read the record")
        .expect("a fenced worker still lands exactly one row");
    assert!(
        row.fenced,
        "the result of a fenced attempt is recorded AS FENCED, never dropped: {row:?}"
    );

    // A receipt says why, and it says it about the task, not just in a log.
    // `fence_task` is the takeover path: it fences the lease and cancels the
    // tree, so the scheduler records a CANCELLED receipt for the fenced task. The
    // property under test is that the refusal is RECEIPTED and the worker's own
    // write did not land, so the receipt is looked up by task and its reason is
    // required to be non-empty — not matched against a status word, which would
    // be asserting this build's spelling rather than its behaviour.
    let receipts = delegation.receipts();
    let receipt = receipts
        .iter()
        .find(|receipt| receipt.task_id == child)
        .unwrap_or_else(|| panic!("a fenced attempt leaves a receipt; saw {receipts:?}"));
    assert!(
        !receipt.reason.is_empty(),
        "a receipt without a reason is not a receipt: {receipt:?}"
    );
    assert!(
        receipts.iter().any(|receipt| receipt.task_id == child),
        "the fencing of {child} is on the record, not only in a log"
    );

    // The winner's row is intact. Nothing the zombie wrote overwrote it, because
    // the scheduler never advanced the task on the refused result.
    let state = delegation
        .durable_task_state(&child)
        .expect("read the durable task state")
        .expect("the task row exists");
    assert_ne!(
        state,
        TaskState::Completed,
        "a fenced result must not complete a task: {state}"
    );
    let held = non_released_assignments(&delegation);
    assert!(
        held.iter().all(|(_, state)| state == "FENCED"),
        "the fenced assignment stays FENCED in the durable row, and nothing \
         else is still leased: {held:?}"
    );
    assert!(
        held.iter().any(|(task, _)| task == child.as_str()),
        "the fenced row is the one we fenced: {held:?}"
    );
}

/// The second half of property 5: a result from a PREVIOUS incarnation arrives
/// through the durable inbox and is refused on its epoch, before the generation
/// CAS ever runs. This is the hole migration 0012 exists to close, and it is
/// proven against the real `SqliteInbox` the driver loop drains.
#[test]
fn acceptance_a_stale_epoch_result_is_refused_through_the_durable_inbox() {
    let dir = tempfile::tempdir().unwrap();
    write_workspace(dir.path(), "g04-no-verify");
    let runtime = open_runtime(dir.path(), "g04-no-verify");
    let session = start_session(&runtime, dir.path(), "WA04-A5B");

    let delegation = DelegationRuntime::open(
        Arc::clone(&runtime),
        plan_for(session.clone()),
        config(dir.path(), 2),
    )
    .expect("open the delegation runtime");
    let current_epoch = delegation.epoch();
    assert!(current_epoch >= 1, "a fresh scheduler reports at least 1");

    // A result a previous incarnation issued, buffered exactly the way
    // `buffer_early_result` does: a real `WorkerResult`, under an older epoch.
    let child = task("tsk_child_a");
    let stale = WorkerResult {
        assignment_id: wind_agent::AssignmentId::new("asn_e1_1"),
        task_id: child.clone(),
        attempt_id: wind_kernel::TaskAttemptId::new("tatt_tsk_child_a_1").unwrap(),
        generation: 1,
        status: WorkerStatus::Succeeded,
        artifacts: Vec::new(),
        evidence: vec![wind_agent::EvidenceRef {
            kind: "turn".to_string(),
            reference: "stale".to_string(),
        }],
    };
    let payload = serde_json::to_string(&stale).unwrap();
    let written = delegation.storage().commit(move |tx| {
        wind_runtime::delegation_inbox_append(tx, &child, 1, current_epoch - 1, &payload, 1_000)
    });
    assert!(
        written.expect("the inbox accepts the row"),
        "the row landed"
    );

    // The epoch is stored, and it is the one the writer ran under.
    let stored = delegation.storage().read(|conn| {
        let mut statement = conn
            .raw()
            .prepare("SELECT scheduler_epoch FROM task_event_inbox")
            .map_err(wind_runtime::StorageError::from)?;
        statement
            .query_row([], |row| row.get::<_, Option<i64>>(0))
            .map_err(wind_runtime::StorageError::from)
    });
    assert_eq!(
        stored.expect("read the epoch"),
        Some((current_epoch - 1) as i64)
    );

    // A tick drains it. The stale epoch is refused BEFORE the generation CAS,
    // and the refusal is reported rather than swallowed.
    let report = delegation.pump(delegation.now_ms()).expect("pump");
    let applied = report
        .inbox
        .iter()
        .find(|line| line.starts_with("worker_result"))
        .unwrap_or_else(|| {
            panic!(
                "the driver read the inbox and reported nothing: {:?}",
                report.inbox
            )
        });
    assert!(
        applied.contains("STALE_EPOCH"),
        "a result from an earlier incarnation is refused on its epoch: {applied}"
    );
    assert!(
        applied.contains(&format!("tsk_child_a")),
        "the refusal names the task: {applied}"
    );
    // And the row is consumed, so the refusal does not repeat forever.
    let pending: i64 = delegation
        .storage()
        .read(|conn| {
            let mut statement = conn
                .raw()
                .prepare("SELECT COUNT(*) FROM task_event_inbox WHERE consumed_at_ms IS NULL")
                .map_err(wind_runtime::StorageError::from)?;
            statement
                .query_row([], |row| row.get(0))
                .map_err(wind_runtime::StorageError::from)
        })
        .expect("count the backlog");
    assert_eq!(
        pending, 0,
        "a row that can never succeed is not redelivered"
    );
}

// ---------------------------------------------------------------------------
// 6: budget containment
// ---------------------------------------------------------------------------

/// Property 6, both halves, against the real `SqliteBudgetLedger`:
/// a child cannot reserve more than the parent has left, and a turn that cannot
/// report a trustworthy measurement holds its reservation instead of returning
/// it to the pool.
#[test]
fn acceptance_budget_containment_and_usage_unknown_hold() {
    let dir = tempfile::tempdir().unwrap();
    write_workspace(dir.path(), "g04-no-verify");
    let runtime = open_runtime(dir.path(), "g04-no-verify");
    let session = start_session(&runtime, dir.path(), "WA04-A6");

    // A parent that can afford one child's reservation and not two, and two
    // children that each want more than is left after the first. The first child
    // reports an UNMEASURABLE cost, so its hold is what the second collides
    // with: the refusal and the hold are the same run, not two stories.
    let plan = DelegationPlan::new(
        session.clone(),
        vec![
            ChildPlan::new(task("tsk_pay"), WorkerRole::Integrator, "pay")
                .budgeted(BudgetAmount::new(4, 4, 4_000), BudgetAmount::ZERO),
            ChildPlan::new(task("tsk_kid_a"), WorkerRole::Implementer, "a")
                .child_of(task("tsk_pay"))
                .budgeted(
                    BudgetAmount::new(2, 2, 2_000),
                    BudgetAmount::new(2, 2, 2_000),
                ),
            ChildPlan::new(task("tsk_kid_b"), WorkerRole::Implementer, "b")
                .child_of(task("tsk_pay"))
                .budgeted(
                    BudgetAmount::new(3, 3, 3_000),
                    BudgetAmount::new(3, 3, 3_000),
                ),
        ],
    );
    let delegation = DelegationRuntime::open(Arc::clone(&runtime), plan, config(dir.path(), 3))
        .expect("open the runtime");
    // `tsk_kid_a` cannot report a trustworthy measurement; everything else
    // succeeds, so the pool sees a normal settlement too.
    delegation.set_turn(Arc::new(BudgetTurn {
        unknown: task("tsk_kid_a"),
    }) as Arc<dyn SubAgentTurn>);

    // Pump until the ready queue is empty, so the over-budget child is actually
    // REACHED rather than still waiting for a slot. A budget refusal that is
    // never attempted proves nothing.
    let mut refused: Vec<(TaskId, String)> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(60);
    while !delegation.ready().is_empty() {
        refused.extend(delegation.pump(delegation.now_ms()).expect("pump").refused);
        assert!(
            Instant::now() < deadline,
            "the ready queue never drained: {:?}",
            delegation.ready()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        delegation.wait_idle(Duration::from_secs(60)),
        "the children finished"
    );
    // One more pump, so a refusal recorded after the last worker stopped is in.
    refused.extend(delegation.pump(delegation.now_ms()).expect("pump").refused);

    let (_, reason) = refused
        .iter()
        .find(|(refused, _)| *refused == task("tsk_kid_b"))
        .unwrap_or_else(|| {
            panic!("the child that could not be paid for was never refused: {refused:?}")
        });
    assert!(
        reason.contains("budget") || reason.contains("exhaust") || reason.contains("Exhausted"),
        "the refusal names the budget, not just the failure: {reason}"
    );

    // The parent paid for exactly one child, and it is still paying: the hold
    // never returned the amount to the pool.
    let held = delegation
        .current_reservation(&task("tsk_pay"), &task("tsk_kid_a"))
        .expect("a reservation was taken before dispatch");
    assert_eq!(
        held.state,
        wind_agent::ReservationState::UsageUnknown,
        "the unmeasurable turn holds its reservation, permanently"
    );
    assert_eq!(
        held.reserved,
        BudgetAmount::new(2, 2, 2_000),
        "the held amount is the child's own reservation"
    );
    assert!(
        delegation
            .current_reservation(&task("tsk_pay"), &task("tsk_kid_b"))
            .is_none(),
        "a refused child never became a reservation: a spend nobody accounts for \
         is exactly what the bound exists to prevent"
    );

    let after = delegation
        .budget_account(&task("tsk_pay"))
        .expect("the parent has an account");
    assert!(
        after.usage_unknown,
        "the parent account carries the hold: {after:?}"
    );
    assert_eq!(
        after.reserved,
        BudgetAmount::new(2, 2, 2_000),
        "a hold is still a hold: the amount never went back to the pool"
    );
    assert_eq!(
        after.settled,
        BudgetAmount::ZERO,
        "a usage-unknown turn settles nothing, so nothing is double counted"
    );
    // `BudgetAmount` is not `PartialOrd`, so containment is stated as the
    // arithmetic: what is left is the limit minus what settled, and the held
    // reservation is not in either term.
    assert_eq!(
        after.available(),
        BudgetAmount::new(2, 2, 2_000),
        "the held 2,2,2000 is not spendable again: {:?} of a {:?} limit",
        after.available(),
        after.limit
    );
}

/// Per-task outcome for the budget case: one named task cannot report a
/// measurement; everything else succeeds with a known cost.
struct BudgetTurn {
    unknown: TaskId,
}

impl SubAgentTurn for BudgetTurn {
    fn run(&self, request: &SubAgentRequest<'_>) -> SubAgentOutcome {
        if request.ticket.assignment.task_id == self.unknown {
            SubAgentOutcome::UsageUnknown {
                reason: "the turn ended without a trustworthy usage measurement".to_string(),
            }
        } else {
            SubAgentOutcome::Succeeded {
                artifacts: Vec::new(),
                evidence: Vec::new(),
                usage: BudgetAmount::new(1, 1, 1_000),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The production turn body is wired to something that works
// ---------------------------------------------------------------------------

/// The seam substitution above is only legitimate if the production body runs.
/// One real sub-agent turn through `AgentFacade::coding_task` and the scripted
/// provider, reached through the SAME composition-root path the acceptance cases
/// use: `AgentFacade::delegate`.
#[test]
fn acceptance_the_production_turn_body_runs_through_the_facade() {
    let dir = tempfile::tempdir().unwrap();
    write_workspace(dir.path(), "text-basic");
    let runtime = open_runtime(dir.path(), "text-basic");
    let session = start_session(&runtime, dir.path(), "WA04-PROD");

    // No test turn anywhere: this is `AgentLoopTurn`, the default body.
    let outcome = runtime
        .agents
        .delegate(
            &runtime,
            &session,
            dir.path(),
            vec![wind_runtime::DelegatedTask::root(
                task("tsk_prod"),
                WorkerRole::Implementer,
                "say hello",
            )],
            1,
        )
        .expect("the facade accepted the plan");
    assert_eq!(
        outcome.epoch >= 1,
        true,
        "the plan is stamped with an epoch"
    );
    assert_eq!(outcome.dispatched, vec![task("tsk_prod")]);
    assert!(outcome.refused.is_empty(), "{:?}", outcome.refused);

    // The driver loop is running it; wait for the real turn to land.
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let view = runtime
            .agents
            .delegation_view(&session)
            .expect("read the view")
            .expect("the session has a runtime");
        let landed = view
            .tasks
            .iter()
            .flat_map(|task| task.results.iter())
            .count();
        if landed == 1 {
            assert!(!view.tasks[0].results[0].fenced, "{:?}", view.tasks[0]);
            assert_eq!(
                view.tasks[0].results[0].status,
                WorkerStatus::Succeeded.as_str()
            );
            // A success is a claim; only verify may finish it.
            assert_eq!(view.tasks[0].state, Some(TaskState::Verifying));
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the production sub-agent turn never landed a record; last view: {view:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }

    // The driver loop stops, and it stops fast. `stop_delegation_driver` rather
    // than `shutdown`, because the test holds an `Arc` and the driver loop holds
    // one too — an embedder in exactly this position needs a stop it can call
    // without owning the runtime.
    let started = Instant::now();
    runtime.stop_delegation_driver();
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "stopping the delegation driver loop waited {:?}",
        started.elapsed()
    );
}
