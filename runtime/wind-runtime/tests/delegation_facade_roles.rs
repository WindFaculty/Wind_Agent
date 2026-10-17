//! Which role the FACADE lets fork a sub-agent.
//!
//! `AgentFacade::delegate` used to build its `DelegationConfig` with
//! `role_policies` empty, and an absent role resolves to
//! `RolePolicy::read_only()` — so `RolePolicy::may_spawn` was constant-false in
//! production and `DelegationRuntime::submit_child`, the only consumer, refused
//! every role. That is fail-closed for a role nobody thought about and a broken
//! fan-out for the one role a fan-out is named after.
//!
//! Both cases below go through `facade::delegation::delegation_config`, the
//! function production builds its config with. Nothing re-builds a config here:
//! a test that hand-assembles the policies it is testing proves nothing about
//! the ones that ship.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use wind_agent::{BudgetAmount, WorkerRole};
use wind_fixtures::{DeterministicIds, FakeClock};
use wind_kernel::{SessionId, TaskId};
use wind_runtime::delegation::{
    derive_grants, ChildPlan, DelegationError, DelegationPlan, DelegationRuntime, RolePolicy,
    SubAgentOutcome, SubAgentRequest, SubAgentTurn, SPAWN_SUBAGENT,
};
use wind_runtime::facade::delegation::delegation_config;
use wind_runtime::{Clock, IdSource, LoggingMode, RuntimeOptions, WindRuntime};

fn task(id: &str) -> TaskId {
    TaskId::new(id).unwrap()
}

/// The config half, with no runtime at all: it is a pure function of the roots,
/// and the properties that matter are properties of the policy table.
#[test]
fn only_an_integrator_may_fork_and_only_a_root_is_granted_the_capability() {
    let dir = tempfile::tempdir().unwrap();
    let root = task("tsk_root");
    let config = delegation_config(dir.path(), 2, std::slice::from_ref(&root));

    // The choice, stated once and visible rather than buried in a map literal.
    assert!(
        config.policy(WorkerRole::Integrator).may_spawn,
        "fan-out is what an integrator is for: it outlives the children it forked"
    );
    assert!(
        !config.policy(WorkerRole::Verifier).may_spawn,
        "a verifier that forks an implementer writes the code it exists to check"
    );
    assert!(
        !config.policy(WorkerRole::Implementer).may_spawn,
        "an implementer that forks another implementer puts work in the tree that \
         nobody above it will look at"
    );

    // Both halves of `submit_child`, and neither is sufficient alone: the role
    // must opt in AND the parent must hold the grant.
    assert_eq!(
        config.root_grants(&root),
        vec![SPAWN_SUBAGENT.to_string()],
        "the root is where the capability enters the tree"
    );
    let granted = vec![SPAWN_SUBAGENT.to_string()];
    assert_eq!(
        derive_grants(&granted, &config.policy(WorkerRole::Integrator)),
        vec![SPAWN_SUBAGENT.to_string()],
        "an opted-in role keeps the spawn grant its parent handed down"
    );
    assert!(
        derive_grants(&granted, &config.policy(WorkerRole::Verifier)).is_empty(),
        "a role's opt-in is not the grant: a verifier is handed nothing"
    );
    assert!(
        derive_grants(&granted, &RolePolicy::read_only()).is_empty(),
        "and a role nobody configured holds nothing, not a copy of its parent"
    );

    // A task the facade was not told is a root starts from nothing. `max_workers`
    // is still floored, which is the other half of what `delegate` passes in.
    assert!(config.root_grants(&task("tsk_stranger")).is_empty());
    assert_eq!(
        delegation_config(dir.path(), 0, &[]).scheduler.max_workers,
        1,
        "a pool of zero is floored to one, not passed through"
    );
}

/// The runtime half: the facade's own config, a real `DelegationRuntime`, a real
/// pump, and the real `submit_child`.
#[test]
fn a_spawning_integrator_is_admitted_end_to_end_and_a_verifier_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (runtime, session) = harness(dir.path());

    // Two roots in one pool of two: the role a fan-out needs, and the role that
    // must never fork. Both are dispatched, so both hold issued grants, so the
    // refusal below is the ROLE refusing and not a task that was never started.
    let integrator = ChildPlan::new(task("tsk_int"), WorkerRole::Integrator, "integrate")
        .budgeted(BudgetAmount::new(10, 10, 10_000), BudgetAmount::ZERO);
    let verifier = ChildPlan::new(task("tsk_ver"), WorkerRole::Verifier, "check the work")
        .budgeted(BudgetAmount::new(10, 10, 10_000), BudgetAmount::ZERO);
    let plan = DelegationPlan::new(session, vec![integrator, verifier]);
    let roots = vec![task("tsk_int"), task("tsk_ver")];

    let delegation = DelegationRuntime::open(
        Arc::clone(&runtime),
        plan,
        delegation_config(dir.path(), 2, &roots),
    )
    .expect("open the delegation runtime");
    delegation.set_turn(Arc::new(Immediate));

    let report = delegation.pump(delegation.now_ms()).expect("pump");
    assert_eq!(
        report.dispatched.len(),
        2,
        "both roots were dispatched: {:?}",
        report.refused
    );
    assert!(
        delegation.wait_idle(Duration::from_secs(30)),
        "every worker finished"
    );

    let admission = delegation
        .submit_child(&task("tsk_int"), grandchild_of("tsk_int"))
        .expect("an integrator that was granted the capability may fork");
    assert_eq!(admission.task_id, task("tsk_grandchild"));
    assert!(
        admission.reservation_id.is_some(),
        "the child reserves from its parent before it is ever dispatched"
    );
    assert!(!admission.dispatched, "stated, not implied");
    assert!(
        !admission.grants.contains(&SPAWN_SUBAGENT.to_string()),
        "and the child is an implementer: it is handed nothing its role does not \
         list, spawn included, so the recursion stops here. grants={:?}",
        admission.grants
    );

    let refused = delegation
        .submit_child(&task("tsk_ver"), grandchild_of("tsk_ver"))
        .expect_err("a verifier must never fork an implementer");
    assert!(
        matches!(&refused, DelegationError::SpawnDenied { role, .. } if *role == WorkerRole::Verifier),
        "unexpected refusal: {refused}"
    );

    // The refusal wrote nothing: the verifier's subtree is still empty in SQLite.
    let children = delegation
        .storage()
        .read(|conn| {
            conn.raw()
                .query_row(
                    "SELECT COUNT(*) FROM task_specs WHERE parent_task_id = ?1",
                    rusqlite::params!["tsk_ver"],
                    |row| row.get::<_, i64>(0),
                )
                .map_err(wind_runtime::StorageError::from)
        })
        .expect("count the verifier's durable children");
    assert_eq!(children, 0, "a refused spawn leaves no task row behind");
}

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

/// A grandchild of `parent`: a non-zero reservation and a budget the parent can
/// pay. `submit_child` refuses a zero reservation (`runtime.rs:581-585`) and the
/// ledger refuses a child past its parent's account, so both numbers are here.
fn grandchild_of(parent: &str) -> ChildPlan {
    ChildPlan::new(
        task("tsk_grandchild"),
        WorkerRole::Implementer,
        "do the work",
    )
    .child_of(task(parent))
    .budgeted(
        BudgetAmount::new(2, 2, 2_000),
        BudgetAmount::new(1, 1, 1_000),
    )
}

/// A turn that answers immediately. The claims under test are about who is
/// ALLOWED to fork, not about what a turn does, and a real coding turn would
/// make the test a second subject.
struct Immediate;

impl SubAgentTurn for Immediate {
    fn run(&self, _request: &SubAgentRequest<'_>) -> SubAgentOutcome {
        SubAgentOutcome::Succeeded {
            artifacts: Vec::new(),
            evidence: Vec::new(),
            usage: BudgetAmount::new(1, 0, 5),
        }
    }
}

/// The real composition root on a temp workspace, with a deterministic clock and
/// id source so a re-run reads the same ids.
fn harness(workspace: &Path) -> (Arc<WindRuntime>, SessionId) {
    let mut options = RuntimeOptions::new(workspace);
    options.logging_mode = LoggingMode::External;
    options.env = Some(BTreeMap::new());
    options.clock = Some(Arc::new(FakeClock::at_epoch()) as Arc<dyn Clock>);
    options.id_source = Some(Arc::new(DeterministicIds::new()) as Arc<dyn IdSource>);
    let runtime = Arc::new(WindRuntime::open(options).expect("runtime opens"));
    let receipt = runtime
        .sessions
        .create_for_workspace(workspace, "new", Some("facade-roles"))
        .expect("create session");
    let raw = receipt.result.as_ref().unwrap()["session_id"]
        .as_str()
        .unwrap()
        .to_string();
    let session = SessionId::new(raw).unwrap();
    runtime
        .sessions
        .start(&session, Some("facade-roles-start"))
        .expect("activate session");
    (runtime, session)
}
