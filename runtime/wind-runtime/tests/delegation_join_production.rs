//! The parent-side join, in production shape (milestone M6).
//!
//! Every case runs the real composition root: one `Storage` with its ownership
//! lock, the real `DelegationWriter`, the real `SqliteBudgetLedger`, the real
//! `wind_agent::Scheduler`, the real driver tick and the real worker thread with
//! its supervisor. One seam is substituted and only one â€” the turn body, because
//! a model call inside these assertions would make them a second subject. The
//! clock is the real one and the pump is called from the test's own thread, which
//! is exactly what the composition root's driver loop does.
//!
//! The claims, one per test:
//!
//! 1. a fan-out whose verifier accepts ends with the parent `COMPLETED` **in
//!    SQLite, read back over a connection this test opened itself, after the
//!    delegation runtime and the composition root were dropped** â€” the milestone's
//!    headline, and the only one an in-memory assertion could fake;
//! 2. a required child that dies takes the parent down durably, not just in the
//!    join's own bookkeeping;
//! 3. a verdict issued under a superseded generation does not complete a parent
//!    that has since been re-dispatched;
//! 4. the driver thread never blocks on verification: the verifier is dispatched
//!    like any other task, on its own thread, and the pump returns long before
//!    the verdict exists;
//! 5. a rejection re-queues with feedback that reaches the child's NEXT prompt,
//!    asserted on the ticket, not on a receipt;
//! 6. a parent that may not spawn is not a fan-out parent: no join, plain turn;
//! 7. a Verifier cannot spawn, so the recursion terminates.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use wind_adapters::persistence::{DelegationWriter, DispatchRequest};
use wind_agent::join::{JoinPhase, FEEDBACK_HEADER};
use wind_agent::{
    BudgetAmount, EvidenceRef, OutputContract, SchedulerConfig, TaskEdge, TaskState, WorkerOutput,
    WorkerRole,
};
use wind_fixtures::{DeterministicIds, FakeClock};
use wind_kernel::{ArtifactId, SessionId, TaskId};
use wind_platform::database::{OwnerInfo, OwnershipLock};
use wind_runtime::delegation::{
    ChildPlan, DelegationConfig, DelegationError, DelegationPlan, DelegationRuntime, RolePolicy,
    SubAgentOutcome, SubAgentRequest, SubAgentTurn, SPAWN_SUBAGENT,
};
use wind_runtime::{
    AgentSettings, Clock, CostRoutingSettings, GatewaySettings, IdSource, LoggingMode,
    ProviderConfig, ProviderInstanceSettings, RuntimeOptions, WindRuntime,
};

// ---------------------------------------------------------------------------
// The plan
// ---------------------------------------------------------------------------

const PARENT: &str = "tsk_parent";
const CHILD_A: &str = "tsk_child_a";
const CHILD_B: &str = "tsk_child_b";
const VERIFIER: &str = "tsk_verify";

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

fn edge(from: &str, to: &str, output: &str) -> TaskEdge {
    TaskEdge {
        from: task(from),
        to: task(to),
        // Optional, and it has to be: a REQUIRED parent -> child edge means "this
        // task cannot start until its producer Completed", which would make every
        // child wait for a parent that is itself waiting for them. What the edge
        // buys is the topological order, so the parent dispatches first and a
        // join has a `RUNNING` parent to attach to.
        optional: true,
        output: contract(output),
        input: contract("unused-input"),
    }
}

/// The fan-out: a parent, two required children, and the verifier that judges
/// them.
///
/// The verifier's ORDER in this vector is load-bearing and is why the runtime
/// sorts the plan (see `DelegationRuntime::open`): it is a task like any other,
/// so it is dispatched like any other, and the only thing keeping it from judging
/// an unfinished round is that its turn parks until the join is asking. Listing it
/// last is what lets the children run first when the pool is small.
fn fanout(session: SessionId) -> DelegationPlan {
    let tasks = vec![
        ChildPlan::new(
            task(PARENT),
            WorkerRole::Integrator,
            "integrate the fan-out",
        )
        .budgeted(BudgetAmount::new(20, 20, 20_000), BudgetAmount::ZERO),
        ChildPlan::new(task(CHILD_A), WorkerRole::Implementer, "write the change")
            .child_of(task(PARENT))
            .budgeted(
                BudgetAmount::new(4, 4, 4_000),
                BudgetAmount::new(2, 2, 2_000),
            ),
        ChildPlan::new(
            task(CHILD_B),
            WorkerRole::Implementer,
            "write the other change",
        )
        .child_of(task(PARENT))
        .budgeted(
            BudgetAmount::new(4, 4, 4_000),
            BudgetAmount::new(2, 2, 2_000),
        ),
        // `.verifying()` is the one thing that says which child carries the
        // verdict, and it also makes the child optional so a slow human cannot
        // take the parent down. `WorkerRole::Verifier` is a capability label and
        // a plan is free to hire one for ordinary work, so the role cannot say it.
        ChildPlan::new(task(VERIFIER), WorkerRole::Verifier, "judge the work")
            .child_of(task(PARENT))
            .verifying()
            .budgeted(
                BudgetAmount::new(2, 2, 2_000),
                BudgetAmount::new(1, 1, 1_000),
            ),
    ];
    DelegationPlan::new(session, tasks).with_edges(vec![
        edge(PARENT, CHILD_A, "out_a"),
        edge(PARENT, CHILD_B, "out_b"),
        edge(PARENT, VERIFIER, "verdict"),
    ])
}

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

struct Harness {
    dir: tempfile::TempDir,
    runtime: Arc<WindRuntime>,
    session: SessionId,
}

fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let mut options = RuntimeOptions::new(dir.path());
    options.logging_mode = LoggingMode::External;
    options.artifact_grace = Some(Duration::from_millis(0));
    options.provider_config = Some(scripted_config());
    options.env = Some(BTreeMap::new());
    options.clock = Some(Arc::new(FakeClock::at_epoch()) as Arc<dyn Clock>);
    options.id_source = Some(Arc::new(DeterministicIds::new()) as Arc<dyn IdSource>);
    let runtime = Arc::new(WindRuntime::open(options).expect("runtime opens"));
    let receipt = runtime
        .sessions
        .create_for_workspace(dir.path(), "new", Some("join-production"))
        .expect("create session");
    let raw = receipt.result.as_ref().unwrap()["session_id"]
        .as_str()
        .unwrap()
        .to_string();
    let session = SessionId::new(raw).unwrap();
    runtime
        .sessions
        .start(&session, Some("join-production-start"))
        .expect("activate session");
    Harness {
        dir,
        runtime,
        session,
    }
}

fn scripted_config() -> ProviderConfig {
    ProviderConfig {
        config_version: 1,
        default_instance: Some("scripted-main".to_string()),
        instances: vec![ProviderInstanceSettings {
            id: "scripted-main".to_string(),
            provider: "scripted".to_string(),
            protocol: "scripted".to_string(),
            endpoint: None,
            credential_ref: None,
            model: "scripted/main".to_string(),
            scenario: Some("g04-no-verify".to_string()),
            fallback_models: Vec::new(),
            connect_timeout_ms: None,
            first_token_timeout_ms: None,
            idle_timeout_ms: None,
            overall_timeout_ms: None,
            max_output_tokens: None,
        }],
        gateway: GatewaySettings::default(),
        agent: AgentSettings {
            model: Some("scripted/main".to_string()),
            ..AgentSettings::default()
        },
        cost: CostRoutingSettings::default(),
        loaded_files: Vec::new(),
    }
}

/// The production-shaped config: an integrator may fan out, a verifier may not,
/// and the root is the only place the capability enters the tree â€” the same shape
/// `facade::delegation::delegation_config` builds, spelled out so the plan is the
/// only variable.
fn config(workspace: &Path, max_workers: usize) -> DelegationConfig {
    let mut role_policies = BTreeMap::new();
    role_policies.insert(WorkerRole::Integrator, RolePolicy::read_only().spawning());
    DelegationConfig {
        scheduler: SchedulerConfig {
            max_workers,
            lease_ttl_ms: 5_000,
            heartbeat_interval_ms: Some(40),
            ..SchedulerConfig::default()
        },
        role_policies,
        root_grants: BTreeMap::from([(task(PARENT), vec![SPAWN_SUBAGENT.to_string()])]),
        workspace_root: workspace.to_path_buf(),
        ..DelegationConfig::default()
    }
}

// ---------------------------------------------------------------------------
// The turn body
// ---------------------------------------------------------------------------

type Body = Arc<dyn Fn(&TaskId) -> SubAgentOutcome + Send + Sync>;

/// What each task's turn does, plus what the test can watch while it happens.
struct Scripted {
    bodies: BTreeMap<String, Body>,
    /// Task ids currently inside a turn body, and a signal for each arrival.
    inside: Mutex<Vec<TaskId>>,
    entered: Condvar,
    /// The thread each task's turn ran on. "The driver thread does not block on
    /// verification" is a claim about threads, so it is measured with thread ids
    /// rather than inferred from timing.
    threads: Mutex<BTreeMap<TaskId, ThreadId>>,
    /// One-shot gate the verifier's inner turn parks on, so a test can look at the
    /// runtime while the verdict does not exist yet.
    gate: (Mutex<bool>, Condvar),
    entered_count: AtomicUsize,
}

impl Scripted {
    fn new(bodies: BTreeMap<String, Body>) -> Arc<Self> {
        Arc::new(Self {
            bodies,
            inside: Mutex::new(Vec::new()),
            entered: Condvar::new(),
            threads: Mutex::new(BTreeMap::new()),
            gate: (Mutex::new(false), Condvar::new()),
            entered_count: AtomicUsize::new(0),
        })
    }

    fn body(outcome: impl Fn(&TaskId) -> SubAgentOutcome + Send + Sync + 'static) -> Body {
        Arc::new(outcome)
    }

    fn wait_inside(&self, ids: &[&str], timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut guard = self.inside.lock().unwrap();
        while !ids.iter().all(|id| guard.contains(&task(id))) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (next, _) = self.entered.wait_timeout(guard, remaining).unwrap();
            guard = next;
        }
        true
    }

    fn open_gate(&self) {
        *self.gate.0.lock().unwrap() = true;
        self.gate.1.notify_all();
    }

    fn wait_gate(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut guard = self.gate.0.lock().unwrap();
        while !*guard {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (next, _) = self.gate.1.wait_timeout(guard, remaining).unwrap();
            guard = next;
        }
        true
    }

    fn thread_of(&self, id: &TaskId) -> Option<ThreadId> {
        self.threads.lock().unwrap().get(id).copied()
    }

    fn turns_run(&self) -> usize {
        self.entered_count.load(Ordering::SeqCst)
    }
}

impl SubAgentTurn for Scripted {
    fn run(&self, request: &SubAgentRequest<'_>) -> SubAgentOutcome {
        let id = request.ticket.assignment.task_id.clone();
        self.threads
            .lock()
            .unwrap()
            .insert(id.clone(), std::thread::current().id());
        self.entered_count.fetch_add(1, Ordering::SeqCst);
        {
            let mut guard = self.inside.lock().unwrap();
            guard.push(id.clone());
            self.entered.notify_all();
        }
        if id.as_str() == VERIFIER {
            // Only the verifier's ANSWER parks. Its turn has already parked on the
            // join, and this second gate is what makes claim 4 measurable: the
            // driver thread has to return while the verdict does not exist.
            self.wait_gate(Duration::from_secs(60));
        }
        let outcome = match self.bodies.get(id.as_str()) {
            Some(body) => body(&id),
            None => panic!("no scripted outcome for {id}"),
        };
        self.inside.lock().unwrap().retain(|seen| seen != &id);
        outcome
    }

    fn tears_down(&self) -> bool {
        true
    }
}

fn artifact(name: &str) -> SubAgentOutcome {
    SubAgentOutcome::Succeeded {
        artifacts: vec![WorkerOutput {
            name: name.to_string(),
            artifact_id: ArtifactId::new(format!("art_{name}")).unwrap(),
            kind: "patch".to_string(),
            content_hash: format!("hash_{name}"),
            bytes: 1,
        }],
        evidence: vec![EvidenceRef {
            kind: "turn".to_string(),
            reference: format!("evidence-{name}"),
        }],
        usage: BudgetAmount::new(1, 0, 5),
    }
}

fn failed(reason: &str) -> SubAgentOutcome {
    SubAgentOutcome::Failed {
        reason: reason.to_string(),
        usage: BudgetAmount::new(1, 0, 5),
    }
}

/// A verifier that answers in the shape `wind_agent::join::parse_verdict`
/// accepts. The verdict rides on `evidence`, because a `WorkerOutput` carries a
/// hash and a byte count and never the bytes.
fn verdict(answer: &str) -> SubAgentOutcome {
    SubAgentOutcome::Succeeded {
        artifacts: Vec::new(),
        evidence: vec![EvidenceRef {
            kind: "verdict".to_string(),
            reference: answer.to_string(),
        }],
        usage: BudgetAmount::new(1, 0, 5),
    }
}

/// The default fan-out: children produce the contract their own edge names, the
/// parent reports success (a claim, never a completion), and the verifier answers
/// `verdict_line`.
fn accepting(verdict_line: &str) -> BTreeMap<String, Body> {
    let line = verdict_line.to_string();
    BTreeMap::from([
        (PARENT.to_string(), Scripted::body(|_| artifact("parent"))),
        (CHILD_A.to_string(), Scripted::body(|_| artifact("out_a"))),
        (CHILD_B.to_string(), Scripted::body(|_| artifact("out_b"))),
        (
            VERIFIER.to_string(),
            Scripted::body(move |_| verdict(&line)),
        ),
    ])
}

// ---------------------------------------------------------------------------
// Pump loop
// ---------------------------------------------------------------------------

/// Pump until `done` or the deadline, and return every join note seen on the way.
///
/// The driver's real loop, minus its thread: it sleeps only when a tick proved it
/// did nothing, and so does this.
fn drive_until(
    delegation: &DelegationRuntime,
    mut done: impl FnMut(&DelegationRuntime) -> bool,
    timeout: Duration,
) -> (Vec<String>, bool) {
    let deadline = Instant::now() + timeout;
    let mut notes = Vec::new();
    loop {
        let report = match delegation.pump(delegation.now_ms()) {
            Ok(report) => report,
            Err(error) => panic!("pump failed: {error}"),
        };
        notes.extend(report.joins);
        if done(delegation) {
            return (notes, true);
        }
        assert!(
            Instant::now() < deadline,
            "the fan-out never finished; join notes so far: {notes:#?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn durable_state(delegation: &DelegationRuntime, id: &str) -> Option<TaskState> {
    delegation
        .durable_task_state(&task(id))
        .expect("read the durable row")
}

// ---------------------------------------------------------------------------
// 1. The headline: the parent is COMPLETED in SQLite, read back after the
//    runtime is dropped.
// ---------------------------------------------------------------------------

#[test]
fn the_durable_parent_completes_after_the_runtime_is_dropped() {
    let harness = harness();
    let workspace = harness.dir.path().to_path_buf();
    let (database, ownership) = {
        let delegation = DelegationRuntime::open(
            Arc::clone(&harness.runtime),
            fanout(harness.session.clone()),
            config(&workspace, 3),
        )
        .expect("open the delegation runtime");
        delegation.set_turn(Scripted::new(accepting(
            "answer=PASSED; reason=both children reported what they owed",
        )) as Arc<dyn SubAgentTurn>);

        // The join is seeded by the pump, not at `open`, and only for a task that
        // may fan out. The reason nothing is seeded yet is the precondition in
        // `ParentJoin::new`, not a bug: a freshly built scheduler has every node
        // Pending, and only `dispatch` makes a parent `Running`.
        assert_eq!(
            delegation.join_phase(&task(PARENT)),
            None,
            "nothing is seeded before the first tick, and the reason is the \
             precondition rather than a defect"
        );

        let (notes, settled) = drive_until(
            &delegation,
            |runtime| durable_state(runtime, PARENT) == Some(TaskState::Completed),
            Duration::from_secs(90),
        );
        assert!(settled, "the parent reached COMPLETED durably");
        assert!(
            !notes
                .iter()
                .any(|note| note.contains("REQUEUED") || note.contains("FAILED")),
            "the round had no rejection, so a requeue note would be a lie: {notes:?}"
        );
        assert!(
            delegation.wait_idle(Duration::from_secs(30)),
            "every worker thread finished"
        );
        // A finished join is dropped, so a later pump cannot re-walk it and a
        // second `spawn` cannot keep answering `Finished` forever.
        assert_eq!(delegation.join_phase(&task(PARENT)), None);
        // Both halves of the milestone, in memory and on disk, agreeing.
        assert_eq!(
            delegation.task_state(&task(PARENT)),
            Some(TaskState::Completed)
        );
        assert_eq!(
            durable_state(&delegation, PARENT),
            Some(TaskState::Completed)
        );
        // The verifier really ran as a task, under its own role, and it is not a
        // second state machine over the parent's row.
        assert_eq!(
            delegation.durable_role(&task(VERIFIER)).unwrap().as_deref(),
            Some("VERIFIER")
        );
        assert_eq!(
            delegation.issued_grants(&task(VERIFIER)),
            Vec::<String>::new(),
            "a verifier is handed nothing, spawn capability included"
        );
        let paths = delegation.storage().paths().clone();
        (paths.database_path(), paths.ownership_path())
    };

    // Everything above is gone: the delegation runtime (its scheduler, its join
    // table, its workers) and the composition root. The workspace directory
    // itself stays alive - `TempDir` deletes on drop, and the file this test
    // reads back lives inside it. What is left for the readback is the file.
    let Harness {
        dir: _workspace,
        runtime,
        ..
    } = harness;
    drop(runtime);

    // Machine evidence that the runtime really was dropped rather than merely
    // forgotten: nothing owns the storage root any more, so a fresh ownership
    // lock acquires where it would have reported `Busy` a line ago.
    let _owner = OwnershipLock::acquire(&ownership, OwnerInfo::new("readback"))
        .expect("the runtime released the storage root when it was dropped");

    // A connection this test opened itself â€” not the runtime's pool, not a
    // scheduler, not a join. The only thing that can answer is the committed row.
    let connection = rusqlite::Connection::open(&database).expect("open the database file");
    let state: String = connection
        .query_row(
            "SELECT state FROM tasks WHERE task_id = ?1",
            [PARENT],
            |row| row.get(0),
        )
        .expect("read the parent's row");
    assert_eq!(
        state, "COMPLETED",
        "the parent is COMPLETED in SQLite, read back over an independent \
         connection after the runtime was dropped. This is the milestone: a \
         completion nobody can read back is not one"
    );
}

// ---------------------------------------------------------------------------
// 2. A required child that dies takes the parent down durably.
// ---------------------------------------------------------------------------

#[test]
fn a_dead_required_child_fails_the_parent_durably() {
    let harness = harness();
    let workspace = harness.dir.path().to_path_buf();
    let plan = fanout(harness.session.clone());
    let delegation =
        DelegationRuntime::open(Arc::clone(&harness.runtime), plan, config(&workspace, 3))
            .expect("open the delegation runtime");

    let mut bodies = accepting("answer=PASSED; reason=this verdict must never be read");
    // A child that fails on EVERY attempt. Attempt 1 is a retry (a Signal), and
    // the second failure with the default `max_attempts = 2` is `FailParent` â€” the
    // only class that names a root cause, and therefore the only one that fails a
    // parent.
    bodies.insert(
        CHILD_B.to_string(),
        Scripted::body(|_| failed("never wrote the change")),
    );
    let script = Scripted::new(bodies);
    delegation.set_turn(Arc::clone(&script) as Arc<dyn SubAgentTurn>);

    let (notes, settled) = drive_until(
        &delegation,
        |runtime| durable_state(runtime, PARENT) == Some(TaskState::Failed),
        Duration::from_secs(90),
    );
    assert!(settled, "the parent reached FAILED durably");
    assert!(
        notes.iter().any(|note| note.contains("FAILED")),
        "the join said why, in the report an operator reads: {notes:?}"
    );

    // In memory too, and by the same route: the join asked the scheduler and the
    // scheduler decided.
    assert_eq!(
        delegation.task_state(&task(PARENT)),
        Some(TaskState::Failed)
    );
    // The sibling was stopped, not left holding a lease.
    assert!(
        delegation.task_state(&task(CHILD_A)) == Some(TaskState::Cancelled),
        "the sibling is cancelled, not still running: {:?}",
        delegation.task_state(&task(CHILD_A))
    );
    // And the parent is dead in SQLite, which is the part an in-memory join
    // could have got wrong.
    assert_eq!(durable_state(&delegation, PARENT), Some(TaskState::Failed));
}

// ---------------------------------------------------------------------------
// 3. A verdict from a superseded generation does not complete a re-dispatched
//    parent.
// ---------------------------------------------------------------------------

#[test]
fn a_superseded_verdict_does_not_complete_a_re_dispatched_parent() {
    let harness = harness();
    let workspace = harness.dir.path().to_path_buf();
    let script = Scripted::new(accepting("answer=PASSED; reason=stale verdict"));
    let delegation = DelegationRuntime::open(
        Arc::clone(&harness.runtime),
        fanout(harness.session.clone()),
        config(&workspace, 3),
    )
    .expect("open the delegation runtime");
    delegation.set_turn(Arc::clone(&script) as Arc<dyn SubAgentTurn>);

    // Pump until the verifier is a real task inside its turn: the join is
    // asking, and the verdict is the one thing still missing. The script's gate
    // keeps the answer out of the world until this test opens it, so "the
    // verdict has not been read yet" is a fact rather than a race.
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline && script.thread_of(&task(VERIFIER)).is_none() {
        delegation.pump(delegation.now_ms()).expect("pump");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        script.thread_of(&task(VERIFIER)).is_some(),
        "the verifier was dispatched and is inside its turn"
    );
    assert_eq!(
        durable_state(&delegation, PARENT),
        Some(TaskState::Verifying),
        "the parent is still asking, so nothing has completed it yet"
    );

    // The row a post-restart dispatch leaves behind: the same task, a NEWER
    // generation, written by a `DelegationWriter::dispatch` this in-memory
    // scheduler never saw. `MAX(generation)` is now 2 while the join still holds
    // the assignment it was issued under, which is exactly the shape
    // `verify_parent` refuses.
    let previous = delegation
        .assignment_of(&task(PARENT))
        .expect("the parent was dispatched");
    let redispatch = DispatchRequest {
        assignment: wind_agent::Assignment {
            assignment_id: wind_agent::AssignmentId::new("asn_stale_readback"),
            task_id: task(PARENT),
            attempt_id: wind_kernel::TaskAttemptId::new("tatt_tsk_parent_9").unwrap(),
            generation: previous.generation + 1,
            role: WorkerRole::Integrator,
            scope: Vec::new(),
            artifacts: Vec::new(),
            grants: Vec::new(),
            deadline_ms: None,
            reservation: BudgetAmount::ZERO,
            pins: Vec::new(),
        },
        attempt_number: previous.generation + 1,
        lease_expires_at: wind_kernel::Timestamp::now_utc(),
        from: TaskState::Verifying,
        now: wind_kernel::Timestamp::now_utc(),
    };
    delegation
        .storage()
        .commit(move |tx| DelegationWriter.dispatch(tx, &redispatch))
        .expect("write the re-dispatch");

    // One more pump: the join reads the verdict, `Scheduler::verify` moves the
    // parent in memory, and the durable write is fenced. The gate above is what
    // makes the ordering deterministic: the verdict cannot land before this
    // test lets it.
    script.open_gate();
    let mut notes = Vec::new();
    for _ in 0..200 {
        notes.extend(delegation.pump(delegation.now_ms()).expect("pump").joins);
        if notes.iter().any(|note| note.contains("REFUSED")) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        notes.iter().any(|note| note.contains("REFUSED")),
        "a superseded verification is SURFACED, not swallowed: {notes:?}"
    );
    assert!(
        durable_state(&delegation, PARENT) != Some(TaskState::Completed),
        "the row belongs to the newer attempt and a stale verdict must not complete \
         it: {:?}",
        durable_state(&delegation, PARENT)
    );
}

// ---------------------------------------------------------------------------
// 4. The driver thread never blocks on verification.
// ---------------------------------------------------------------------------

#[test]
fn the_driver_thread_returns_before_the_verdict_exists() {
    let harness = harness();
    let workspace = harness.dir.path().to_path_buf();
    let script = Scripted::new(accepting("answer=PASSED; reason=late"));
    let delegation = DelegationRuntime::open(
        Arc::clone(&harness.runtime),
        fanout(harness.session.clone()),
        config(&workspace, 3),
    )
    .expect("open the delegation runtime");
    delegation.set_turn(Arc::clone(&script) as Arc<dyn SubAgentTurn>);

    // Pump until the verifier is inside its turn - parked, with no verdict.
    // There is no driver thread in this harness; the pump calls below are the
    // driver, and the verifier cannot be reached without them.
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut inside = false;
    while Instant::now() < deadline && !inside {
        delegation.pump(delegation.now_ms()).expect("pump");
        inside = script.wait_inside(&[VERIFIER], Duration::from_millis(0));
        if !inside {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    assert!(
        inside,
        "the verifier was dispatched like any other task and is inside its turn"
    );
    // This pump RAN to completion on this thread while the verifier is parked.
    // If the verification ran on the driver thread this line would not be reached
    // at all.
    let pump_started = Instant::now();
    let report = delegation.pump(delegation.now_ms()).expect("pump");
    assert!(
        pump_started.elapsed() < Duration::from_secs(5),
        "the pump returned in {:?} while the verifier had no verdict",
        pump_started.elapsed()
    );
    assert!(
        report.joins.iter().all(|note| !note.contains("REQUEUED")),
        "nothing was settled while the verdict was still missing: {:?}",
        report.joins
    );
    assert_ne!(
        durable_state(&delegation, PARENT),
        Some(TaskState::Completed),
        "a missing verdict can never complete a parent"
    );
    assert_eq!(
        delegation.join_phase(&task(PARENT)),
        Some(JoinPhase::Verifying),
        "the join is asking and waiting, which is the honest state"
    );

    // The verifier ran on a WORKER thread, and it is not this one.
    let verifier_thread = script
        .thread_of(&task(VERIFIER))
        .expect("the verifier turn recorded its own thread");
    assert_ne!(
        verifier_thread,
        std::thread::current().id(),
        "the verification must not be the thread that drives the pump"
    );
    assert_eq!(
        delegation.heartbeat_report(&task(VERIFIER)),
        None,
        "its lease is still being heartbeated, because its turn has not returned"
    );

    // Let it answer, and the fan-out finishes the ordinary way.
    script.open_gate();
    let (_, settled) = drive_until(
        &delegation,
        |runtime| durable_state(runtime, PARENT) == Some(TaskState::Completed),
        Duration::from_secs(60),
    );
    assert!(settled, "the run completes once the verdict lands");
    assert!(delegation.wait_idle(Duration::from_secs(30)));
}

// ---------------------------------------------------------------------------
// 5. A rejection re-queues with feedback that reaches the child's next prompt.
// ---------------------------------------------------------------------------

#[test]
fn a_rejection_re_queues_with_feedback_in_the_next_prompt() {
    const REASON: &str = "tsk_child_a never wrote the migration";
    let harness = harness();
    let workspace = harness.dir.path().to_path_buf();
    let script = Scripted::new(accepting(&format!("answer=FAILED; reason={REASON}")));
    let delegation = DelegationRuntime::open(
        Arc::clone(&harness.runtime),
        fanout(harness.session.clone()),
        config(&workspace, 3),
    )
    .expect("open the delegation runtime");
    delegation.set_turn(Arc::clone(&script) as Arc<dyn SubAgentTurn>);

    // Pump until one of the children is dispatched a SECOND time, and read the
    // feedback off the ticket it was built from.
    let deadline = Instant::now() + Duration::from_secs(90);
    let mut retried: Option<wind_runtime::delegation::SubAgentTicket> = None;
    let mut notes = Vec::new();
    while Instant::now() < deadline && retried.is_none() {
        let report = delegation.pump(delegation.now_ms()).expect("pump");
        notes.extend(report.joins.clone());
        retried = report
            .dispatched
            .iter()
            .find(|ticket| {
                ticket.assignment.task_id.as_str() != VERIFIER
                    && ticket.assignment.task_id.as_str() != PARENT
                    && ticket.goal.contains(REASON)
            })
            .cloned();
        if retried.is_none() {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let ticket = retried
        .expect("a rejected child is re-queued with the verifier's words in its NEXT prompt");
    assert_eq!(
        delegation.join_phase(&task(PARENT)),
        Some(JoinPhase::WaitingChildren),
        "a rejection reopens the fan-out instead of ending the run: {:?}",
        delegation.join_phase(&task(PARENT))
    );
    assert!(
        notes.iter().any(|note| note.contains("REQUEUED")),
        "the join said it re-queued: {notes:?}"
    );
    // The feedback is in the PROMPT, under the header that says what it is.
    assert!(
        ticket.goal.contains(FEEDBACK_HEADER),
        "the message must be in the prompt the child reads, not in a receipt \
         nobody re-reads: {:?}",
        ticket.goal
    );
    assert!(
        ticket.goal.contains(REASON),
        "the verifier's own words, verbatim: {:?}",
        ticket.goal
    );
    // And the child's own task survived the rewrite, because "do it again" with
    // no task is a worse retry than the one that was rejected.
    assert!(
        ticket.goal.contains("PREVIOUS TASK:"),
        "the prompt names what the child was asked the first time: {:?}",
        ticket.goal
    );
    // A retry is a new attempt, at a strictly newer generation, so a late result
    // from the rejected one is fenced.
    assert!(
        ticket.assignment.generation > 1,
        "the re-queued child runs on a newer generation: {}",
        ticket.assignment.generation
    );
    assert!(delegation.wait_idle(Duration::from_secs(30)));
}

// ---------------------------------------------------------------------------
// 6. A parent that may not spawn is not a fan-out parent.
// ---------------------------------------------------------------------------

#[test]
fn a_parent_that_may_not_spawn_runs_as_a_plain_turn() {
    let harness = harness();
    let workspace = harness.dir.path().to_path_buf();
    // The same four tasks with the parent declared an Implementer: no role opt-in,
    // so no fan-out and no join, however many children it has.
    let mut tasks = fanout(harness.session.clone()).tasks;
    tasks[0] = ChildPlan::new(task(PARENT), WorkerRole::Implementer, "just do the work")
        .budgeted(BudgetAmount::new(20, 20, 20_000), BudgetAmount::ZERO);
    let plan = DelegationPlan::new(harness.session.clone(), tasks).with_edges(vec![
        edge(PARENT, CHILD_A, "out_a"),
        edge(PARENT, CHILD_B, "out_b"),
        edge(PARENT, VERIFIER, "verdict"),
    ]);
    let settings = config(&workspace, 3);
    assert!(
        !settings.policy(WorkerRole::Implementer).may_spawn,
        "the role under test does not opt into spawning"
    );

    let script = Scripted::new(accepting("answer=PASSED; reason=never read"));
    let delegation = DelegationRuntime::open(Arc::clone(&harness.runtime), plan, settings)
        .expect("open the delegation runtime");
    delegation.set_turn(Arc::clone(&script) as Arc<dyn SubAgentTurn>);

    // Pump long enough that a join would have been seeded, stepped and reported.
    let mut notes = Vec::new();
    for _ in 0..40 {
        notes.extend(delegation.pump(delegation.now_ms()).expect("pump").joins);
        if script.turns_run() >= 4 {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // The verifier's answer parks on the script's gate; nothing reads it (there
    // is no join), so the test releases it itself before waiting for the pool.
    script.open_gate();
    assert!(delegation.wait_idle(Duration::from_secs(30)));
    assert!(
        notes.is_empty(),
        "a parent that may not spawn has no join, so the join reported nothing: \
         {notes:?}"
    );
    assert_eq!(
        delegation.join_phase(&task(PARENT)),
        None,
        "no join is seeded for a task that cannot fan out"
    );
    // No regression: every task still ran its turn and landed its one record.
    for id in [PARENT, CHILD_A, CHILD_B, VERIFIER] {
        assert!(script.thread_of(&task(id)).is_some(), "{id} ran a turn");
        let rows = delegation
            .worker_results(&task(id))
            .expect("read the durable records");
        assert_eq!(rows.len(), 1, "{id} landed exactly one record: {rows:?}");
    }
    // A success is a claim: without a join and without a verifier driving it, the
    // parent is still waiting, which is the state a plain turn is supposed to end
    // in.
    assert_eq!(
        durable_state(&delegation, PARENT),
        Some(TaskState::Verifying),
        "a plain turn reports a claim and nothing completes it"
    );
}

// ---------------------------------------------------------------------------
// 7. A verifier cannot spawn, and the recursion stops there.
// ---------------------------------------------------------------------------

#[test]
fn a_verifier_cannot_fork_and_the_recursion_stops_there() {
    let harness = harness();
    let workspace = harness.dir.path().to_path_buf();
    let settings = config(&workspace, 3);
    assert!(
        !settings.policy(WorkerRole::Verifier).may_spawn,
        "a verifier that forks an implementer writes the code it exists to check"
    );
    let script = Scripted::new(accepting("answer=PASSED; reason=role check"));
    let delegation = DelegationRuntime::open(
        Arc::clone(&harness.runtime),
        fanout(harness.session.clone()),
        settings,
    )
    .expect("open the delegation runtime");
    delegation.set_turn(Arc::clone(&script) as Arc<dyn SubAgentTurn>);

    // Pump until the verifier is a real task with a real issued assignment, so the
    // refusal below is the ROLE refusing and not a task that never started. There
    // is no driver thread in this harness; the pump calls are the driver.
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut inside = false;
    while Instant::now() < deadline && !inside {
        delegation.pump(delegation.now_ms()).expect("pump");
        inside = script.wait_inside(&[VERIFIER], Duration::from_millis(0));
        if !inside {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    assert!(inside, "the verifier was dispatched");
    script.open_gate();
    let (_, settled) = drive_until(
        &delegation,
        |runtime| durable_state(runtime, PARENT) == Some(TaskState::Completed),
        Duration::from_secs(60),
    );
    assert!(settled, "the fan-out finished");
    assert!(delegation.wait_idle(Duration::from_secs(30)));

    assert_eq!(
        delegation.issued_grants(&task(VERIFIER)),
        Vec::<String>::new(),
        "it is handed nothing at all, the spawn capability included"
    );
    let refused = delegation
        .submit_child(
            &task(VERIFIER),
            ChildPlan::new(
                task("tsk_grandchild"),
                WorkerRole::Implementer,
                "do the work",
            )
            .child_of(task(VERIFIER))
            .budgeted(
                BudgetAmount::new(2, 2, 2_000),
                BudgetAmount::new(1, 1, 1_000),
            ),
        )
        .expect_err("a verifier must never fork an implementer");
    assert!(
        matches!(&refused, DelegationError::SpawnDenied { role, .. } if *role == WorkerRole::Verifier),
        "unexpected refusal: {refused}"
    );
    // The refusal wrote nothing.
    let children: i64 = delegation
        .storage()
        .read(|conn| {
            conn.raw()
                .query_row(
                    "SELECT COUNT(*) FROM task_specs WHERE parent_task_id = ?1",
                    [VERIFIER],
                    |row| row.get(0),
                )
                .map_err(wind_runtime::StorageError::from)
        })
        .expect("count the verifier's durable children");
    assert_eq!(children, 0, "a refused spawn leaves no task row behind");
}
