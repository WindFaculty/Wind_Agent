//! Sub-agent delegation on [`AgentFacade`].
//!
//! Split out of `agents.rs` for the file-size gate, not for cohesion: these are
//! `AgentFacade` methods and belong to the same facade. The shape is the one
//! `accept_coding_execution` already has —
//!
//! ```text
//! 1. resolve + validate against real durable state
//! 2. build the durable command
//! 3. report an outcome; the work itself belongs to a background thread
//! ```
//!
//! The durable command for a delegation plan is `DelegationWriter`'s one
//! transaction (tasks, then specs, then edges, parent-first — the insert-order
//! contract of migration 0011). There is no `CommandKind` for it, and adding one
//! would be a protocol change for a payload only this process writes; the
//! transaction IS the unit of work and it is atomic, which is the property an
//! envelope would have given.
//!
//! Nothing here decides a task's fate. `delegate` opens a plan and the driver
//! thread owns it from that point, exactly as `accept_coding_execution` accepts
//! work and hands it to `spawn_execution_worker`. The view methods return
//! scheduler state and durable rows, never a handle a caller could mutate a
//! lease with.
//!
//! # Why `delegate` takes the runtime it is a method of
//!
//! `DelegationRuntime::open` needs an `Arc<WindRuntime>`, because a sub-agent
//! turn is a real coding turn against this composition root. `AgentFacade` lives
//! *inside* that `WindRuntime` and must not hold a strong reference to its own
//! owner: `Arc<WindRuntime> -> Arc<RuntimeCore> -> Arc<WindRuntime>` is a cycle
//! for a process-lifetime object. The caller has the `Arc` it needs — the host
//! already wraps the runtime to build the control plane — so it is passed in
//! rather than smuggled through a `Weak` that would be unset for every caller
//! that is not the host.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use serde_json::json;

use crate::bootstrap::error::AppError;
use crate::delegation::{
    ChildPlan, DelegationConfig, DelegationError, DelegationPlan, RolePolicy, SPAWN_SUBAGENT,
};
use crate::facade::AgentFacade;
use wind_adapters::persistence::{DelegationRecoveryReport, DelegationSnapshot, WorkerResultRow};
use wind_agent::budget::BudgetAmount;
use wind_agent::{SchedulerConfig, TaskState, WorkerRole};
use wind_kernel::{ErrorCode, RuntimeError, SessionId, TaskId};

/// One task of a delegation plan, as a caller states it.
///
/// `reservation` is what the parent pays before the child is dispatched, and
/// `ZERO` is refused for a child (`DelegationError::ZeroReservation`) — a parent
/// that reserves nothing cannot bound a spawn loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelegatedTask {
    pub task_id: TaskId,
    pub parent: Option<TaskId>,
    pub role: WorkerRole,
    pub goal: String,
    /// This task's own limit, written to `task_specs.budget`.
    pub budget: BudgetAmount,
    /// Taken from the parent before dispatch.
    pub reservation: BudgetAmount,
    pub verify_command: Option<(String, Vec<String>)>,
}

impl DelegatedTask {
    /// A root task: it reserves nothing, because it has no parent to take from.
    pub fn root(task_id: TaskId, role: WorkerRole, goal: impl Into<String>) -> Self {
        Self {
            task_id,
            parent: None,
            role,
            goal: goal.into(),
            budget: BudgetAmount::new(8, 16, 600_000),
            reservation: BudgetAmount::ZERO,
            verify_command: None,
        }
    }

    pub fn child_of(mut self, parent: TaskId) -> Self {
        self.parent = Some(parent);
        self
    }

    pub fn budgeted(mut self, budget: BudgetAmount, reservation: BudgetAmount) -> Self {
        self.budget = budget;
        self.reservation = reservation;
        self
    }

    pub fn verified(mut self, executable: impl Into<String>, args: Vec<String>) -> Self {
        self.verify_command = Some((executable.into(), args));
        self
    }

    fn into_plan(self) -> ChildPlan {
        let mut plan = ChildPlan::new(self.task_id, self.role, self.goal)
            .budgeted(self.budget, self.reservation);
        plan.parent = self.parent;
        plan.verify_command = self.verify_command;
        plan
    }
}

/// What `delegate` reported back. The plan is durable when this returns; the
/// workers are not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelegationOutcome {
    pub session_id: SessionId,
    /// The incarnation token every lease of this run is stamped with.
    pub epoch: u64,
    pub tasks: Vec<TaskId>,
    /// Tasks whose worker thread started before the first pump returned.
    pub dispatched: Vec<TaskId>,
    /// Tasks the pool had no room for. Queued, never refused.
    pub queued: usize,
    /// Tasks the runtime refused, with the reason.
    pub refused: Vec<(TaskId, String)>,
}

/// One task as the outside world sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelegationTaskView {
    pub task_id: TaskId,
    pub parent: Option<TaskId>,
    pub role: WorkerRole,
    /// The scheduler's own state. `Verifying` is where a child's result parks:
    /// only the parent's `verify` moves it on, never a worker's claim.
    pub state: Option<TaskState>,
    pub generation: u64,
    /// A worker thread of this process is inside this task's turn.
    pub live: bool,
    /// The `role` the durable assignment row carries, which is the role the
    /// worker actually ran under.
    pub durable_role: Option<String>,
    /// Every durable `worker_results` row for this task, generation order.
    pub results: Vec<WorkerResultRow>,
}

/// A whole delegation run, read from the scheduler and from SQLite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelegationView {
    pub session_id: SessionId,
    pub epoch: u64,
    /// Worker slots currently held. Two is two sub-agents inside their turns at
    /// the same moment; it is not "two tasks were dispatched".
    pub occupancy: usize,
    pub queued: usize,
    pub tasks: Vec<DelegationTaskView>,
}

/// What durable delegation state says about one session, read straight from
/// SQLite and independent of any live runtime.
///
/// This exists because the interesting question is often asked *after* a
/// restart, when there is no in-memory scheduler left to ask: did the children
/// land their records, which generation and role were they issued under, did
/// every assignment release its lease, and are any attempts still open? A
/// worker's own response answers none of those.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DurableDelegationState {
    pub session_id: SessionId,
    /// One entry per task of the session, each carrying its durable results.
    pub tasks: Vec<DelegationTaskView>,
    /// One entry per `task_assignments` row: the lease state it ended in.
    pub assignments: Vec<(String, String, u64)>,
    /// Attempts left in an open state. Non-zero after a hard stop is what
    /// recovery classifies rather than replays.
    pub open_attempts: i64,
    /// Startup recovery for this process, if it ran.
    pub recovery: Option<wind_adapters::persistence::DelegationRecoveryReport>,
    /// The reason recovery failed, if it did.
    pub recovery_error: Option<String>,
}

impl DurableDelegationState {
    pub fn to_json(&self) -> serde_json::Value {
        json!({
            "session_id": self.session_id.as_str(),
            "tasks": self
                .tasks
                .iter()
                .map(|task| json!({
                    "task_id": task.task_id.as_str(),
                    "role": task.role.as_str(),
                    "durable_role": task.durable_role,
                    "results": task
                        .results
                        .iter()
                        .map(|result| json!({
                            "assignment_id": result.assignment_id.as_str(),
                            "generation": result.generation,
                            "status": result.status,
                            "fenced": result.fenced,
                        }))
                        .collect::<Vec<_>>(),
                }))
                .collect::<Vec<_>>(),
            "assignments": self
                .assignments
                .iter()
                .map(|(task, state, generation)| json!({
                    "task_id": task,
                    "state": state,
                    "generation": generation,
                }))
                .collect::<Vec<_>>(),
            "open_attempts": self.open_attempts,
            "recovery_error": self.recovery_error,
        })
    }
}

/// Budget containment is a property of the *ledger*, not of a view: this reports
/// what the durable `budget_reservations` rows say about a pair, so an operator
/// sees the hold even after the process that took it is gone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelegationBudgetView {
    pub parent: TaskId,
    pub child: TaskId,
    /// `ACTIVE`, `SETTLED`, `USAGE_UNKNOWN` or `RELEASED`.
    pub state: String,
    pub reserved: String,
    pub settled: String,
}

impl AgentFacade {
    /// Open a delegation plan for a session and hand it to the driver loop.
    ///
    /// One logical operation: the plan is written durably, the in-memory
    /// scheduler is built over it, and the first pump starts whatever the pool
    /// has room for. The caller gets an outcome; the workers keep running after
    /// this returns, and after the IPC request that asked for them is gone.
    pub fn delegate(
        &self,
        runtime: &Arc<crate::WindRuntime>,
        session_id: &SessionId,
        workspace_root: &Path,
        tasks: Vec<DelegatedTask>,
        max_workers: usize,
    ) -> Result<DelegationOutcome, AppError> {
        // Resolve before anything durable is written: a path that cannot be
        // resolved must not leave plan rows behind for a worker to pick up.
        self.core.resolve_workspace_context(workspace_root)?;
        if tasks.is_empty() {
            return Err(AppError::Internal(
                "a delegation plan must hold at least one task".to_string(),
            ));
        }
        let declared: Vec<TaskId> = tasks.iter().map(|task| task.task_id.clone()).collect();
        let roots: Vec<TaskId> = tasks
            .iter()
            .filter(|task| task.parent.is_none())
            .map(|task| task.task_id.clone())
            .collect();
        let config = delegation_config(workspace_root, max_workers, &roots);
        let plan = DelegationPlan::new(
            session_id.clone(),
            tasks.into_iter().map(DelegatedTask::into_plan).collect(),
        );
        let delegation = self
            .core
            .delegation
            .open_plan(Arc::clone(runtime), plan, config)
            .map_err(map_delegation_error)?;
        let epoch = delegation.epoch();
        let first = delegation
            .pump(delegation.now_ms())
            .map_err(map_delegation_error)?;
        Ok(DelegationOutcome {
            session_id: session_id.clone(),
            epoch,
            tasks: declared,
            dispatched: first
                .dispatched
                .iter()
                .map(|ticket| ticket.assignment.task_id.clone())
                .collect(),
            queued: first.queued,
            refused: first.refused,
        })
    }

    /// What a session's delegation run looks like right now: scheduler state
    /// plus the durable rows, read independently of any worker's own answer.
    pub fn delegation_view(
        &self,
        session_id: &SessionId,
    ) -> Result<Option<DelegationView>, AppError> {
        let Some(delegation) = self.core.delegation.runtime_for(session_id) else {
            return Ok(None);
        };
        let live = delegation.live_workers();
        let mut tasks = Vec::new();
        for task in delegation.tasks() {
            let plan = delegation.plan_of(&task);
            tasks.push(DelegationTaskView {
                parent: plan.as_ref().and_then(|plan| plan.parent.clone()),
                role: plan
                    .as_ref()
                    .map(|plan| plan.role)
                    .unwrap_or(WorkerRole::Implementer),
                generation: delegation
                    .assignment_of(&task)
                    .map(|assignment| assignment.generation)
                    .unwrap_or(0),
                live: live.contains(&task),
                durable_role: delegation
                    .durable_role(&task)
                    .map_err(map_delegation_error)?,
                results: delegation
                    .worker_results(&task)
                    .map_err(map_delegation_error)?,
                state: delegation.task_state(&task),
                task_id: task,
            });
        }
        Ok(Some(DelegationView {
            session_id: session_id.clone(),
            epoch: delegation.epoch(),
            occupancy: delegation.occupancy(),
            queued: delegation.ready().len(),
            tasks,
        }))
    }

    /// The durable budget hold of one (parent, child) pair, or `None` when the
    /// pair holds nothing.
    pub fn delegation_budget(
        &self,
        session_id: &SessionId,
        parent: &TaskId,
        child: &TaskId,
    ) -> Result<Option<DelegationBudgetView>, AppError> {
        let Some(delegation) = self.core.delegation.runtime_for(session_id) else {
            return Ok(None);
        };
        Ok(delegation
            .current_reservation(parent, child)
            .map(|record| DelegationBudgetView {
                parent: parent.clone(),
                child: child.clone(),
                state: record.state.as_str().to_string(),
                reserved: serde_json::to_string(&record.reserved).unwrap_or_default(),
                settled: serde_json::to_string(&record.settled).unwrap_or_default(),
            }))
    }

    /// Durable delegation state, read from SQLite with no live runtime in the
    /// way. The restart-side question: what actually survived, independent of any
    /// worker's own response.
    pub fn delegation_durable_state(
        &self,
        session_id: &SessionId,
    ) -> Result<DurableDelegationState, AppError> {
        let session = session_id.clone();
        let (tasks, assignments, open_attempts) = self
            .core
            .storage
            .read(move |conn| {
                Ok((
                    DelegationSnapshot.results_for_session(conn, &session)?,
                    DelegationSnapshot.assignments_for_session(conn, &session)?,
                    DelegationSnapshot.open_attempts(conn)?,
                ))
            })
            .map_err(AppError::from)?;
        Ok(DurableDelegationState {
            session_id: session_id.clone(),
            tasks: tasks
                .into_iter()
                .map(|task| DelegationTaskView {
                    parent: None,
                    live: false,
                    generation: 0,
                    state: TaskState::parse(&task.state),
                    task_id: task.task_id,
                    role: task
                        .role
                        .as_deref()
                        .and_then(WorkerRole::parse)
                        .unwrap_or(WorkerRole::Implementer),
                    durable_role: task.role,
                    results: task.results,
                })
                .collect(),
            assignments: assignments
                .into_iter()
                .map(|row| (row.task_id.as_str().to_string(), row.state, row.generation))
                .collect(),
            open_attempts,
            recovery: self.delegation_recovery(),
            recovery_error: self.delegation_recovery_error(),
        })
    }

    /// Startup recovery: what the process requeued before any worker existed.
    /// `None` when recovery has not run or failed; the reason is in
    /// [`AgentFacade::delegation_recovery_error`].
    pub fn delegation_recovery(&self) -> Option<DelegationRecoveryReport> {
        self.core.delegation.recovery().cloned()
    }

    pub fn delegation_recovery_error(&self) -> Option<String> {
        self.core.delegation.recovery_error().map(str::to_string)
    }

    /// Request cancellation of a whole worker tree, to a fixpoint. This signals;
    /// it does not transition — a task with a live worker stays non-terminal
    /// until that worker flushes its own record.
    pub fn cancel_delegation(
        &self,
        session_id: &SessionId,
        root: &TaskId,
    ) -> Result<Vec<TaskId>, AppError> {
        let delegation = self
            .core
            .delegation
            .runtime_for(session_id)
            .ok_or_else(|| {
                AppError::Internal(format!(
                    "session {session_id} has no live delegation runtime in this process"
                ))
            })?;
        Ok(delegation
            .cancel_subtree(root)
            .map_err(map_delegation_error)?
            .requested)
    }
}

/// The [`DelegationConfig`] every `delegate` call opens its plan with.
///
/// `pub` because the choice of roles is a decision an operator reads, and a
/// decision nobody can name is a decision nobody re-checks. The test that
/// proves `submit_child` is reachable uses this function, not a hand-built
/// config, so it tests what production builds.
///
/// `roots` are the tasks of the plan with no parent — the only ones
/// [`DelegationConfig::root_grants`] is ever consulted for.
pub fn delegation_config(
    workspace_root: &Path,
    max_workers: usize,
    roots: &[TaskId],
) -> DelegationConfig {
    let mut root_grants: BTreeMap<TaskId, Vec<String>> = BTreeMap::new();
    for root in roots {
        root_grants.insert(root.clone(), vec![SPAWN_SUBAGENT.to_string()]);
    }
    DelegationConfig {
        scheduler: SchedulerConfig {
            max_workers: max_workers.max(1),
            ..SchedulerConfig::default()
        },
        workspace_root: workspace_root.to_path_buf(),
        role_policies: spawn_capable_roles(),
        root_grants,
        ..DelegationConfig::default()
    }
}

/// Who is allowed to fork a sub-agent of its own.
///
/// `RolePolicy::default()` is `read_only()`, and an absent role resolves to it
/// (`DelegationConfig::policy`), so an EMPTY `role_policies` made
/// [`RolePolicy::may_spawn`] constant-false in production and
/// `DelegationRuntime::submit_child` refused every role. Fail-closed is the
/// right default for a role nobody thought about; a fan-out needs it to stop
/// being the answer for everyone.
///
/// * **Integrator may spawn.** Forking is what an integrator is for: it is the
///   only role that outlives the children it started, so it is the only one
///   whose verdict can be about the whole subtree.
/// * **Implementer may not.** An implementer that forks another implementer puts
///   work in the tree that nobody above it will look at. `max_depth`
///   (`SchedulerConfig::default` = 8) bounds the recursion but is a number, not
///   a judgement, and nothing in production needs an implementer to fork.
/// * **Verifier may not, ever.** A verifier that forks an implementer writes the
///   code it exists to check, and the role separation stops being a boundary.
///
/// `grants` stays empty on every role: `derive_grants` intersects the parent's
/// set with the role's, so an empty list hands down nothing, and
/// `SPAWN_SUBAGENT` survives on the role's own `may_spawn` alone
/// (`delegation/tree.rs:21`) — when the parent granted it, which only roots do.
fn spawn_capable_roles() -> BTreeMap<WorkerRole, RolePolicy> {
    let mut policies = BTreeMap::new();
    policies.insert(WorkerRole::Integrator, RolePolicy::read_only().spawning());
    policies
}

/// A delegation refusal is a rejected command, not an internal fault, and the
/// code says *which* refusal it is. `Storage` is the one exception: a failed
/// durable write is not a decision anybody made, so it stays `AppError::from`.
fn map_delegation_error(error: DelegationError) -> AppError {
    let code = match &error {
        DelegationError::NodeBudgetExceeded { .. }
        | DelegationError::ChildrenBudgetExceeded { .. }
        | DelegationError::DepthExceeded { .. }
        | DelegationError::ZeroReservation { .. } => ErrorCode::PreconditionMismatch,
        DelegationError::Dag(_) | DelegationError::Config(_) => ErrorCode::InvalidCommand,
        // The budget ledger, spawn denial, workers-live and storage all have one
        // honest answer: this command may not run right now.
        DelegationError::Budget(_)
        | DelegationError::SpawnDenied { .. }
        | DelegationError::WorkersLive { .. }
        | DelegationError::Storage(_) => ErrorCode::PreconditionMismatch,
    };
    AppError::Rejected(RuntimeError::new(
        code,
        error.to_string(),
        "wind_delegation",
    ))
}

impl DelegationView {
    /// One place serializes a view, so a field added to it cannot be silently
    /// dropped on the wire.
    pub fn to_json(&self) -> serde_json::Value {
        json!({
            "session_id": self.session_id.as_str(),
            "epoch": self.epoch,
            "occupancy": self.occupancy,
            "queued": self.queued,
            "tasks": self
                .tasks
                .iter()
                .map(|task| json!({
                    "task_id": task.task_id.as_str(),
                    "parent": task.parent.as_ref().map(|id| id.as_str()),
                    "role": task.role.as_str(),
                    "state": task.state.map(|state| state.as_str()),
                    "generation": task.generation,
                    "live": task.live,
                    "durable_role": task.durable_role,
                    "results": task
                        .results
                        .iter()
                        .map(|result| json!({
                            "assignment_id": result.assignment_id.as_str(),
                            "generation": result.generation,
                            "status": result.status,
                            "fenced": result.fenced,
                        }))
                        .collect::<Vec<_>>(),
                }))
                .collect::<Vec<_>>(),
        })
    }
}
