use std::collections::BTreeMap;
use std::path::PathBuf;

use wind_agent::{
    Assignment, BudgetAmount, DagLimits, OutputContract, RecoveryPolicy, ReservationId,
    SchedulerConfig, TaskEdge, TaskSpec, VersionPin, WorkerId, WorkerRole,
};
use wind_kernel::{SessionId, TaskId};

/// Bounded retries for the worker's terminal record. A delivery that cannot be
/// made durable is never silently dropped; three is the same number
/// `control/execution.rs:24` uses for the mission path.
pub const TERMINAL_COMMIT_ATTEMPTS: u32 = 3;

/// How much of a failure reason may become durable state. Provider errors are
/// attacker-influenced text and a `worker_results` row is not a place to keep an
/// unbounded copy of one.
pub const MAX_FAILURE_TEXT: usize = 384;

/// The grant a child must hold, and the role must opt into, before it may spawn
/// a sub-agent of its own. Denied by default: a Verifier that can fork an
/// Implementer bypasses the role separation the whole design exists for.
pub const SPAWN_SUBAGENT: &str = "delegation.spawn_subagent";

/// How much of the parent crosses into the child. A field, not a heuristic: a
/// Verifier needs to see what the Implementer claimed, and nothing else does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ContextIsolation {
    /// Only the [`Assignment`] crosses. The default, and the only one a role
    /// gets without asking for it.
    #[default]
    Fresh,
    /// The parent's claim crosses with the assignment. Opt-in per role.
    Fork,
}

impl ContextIsolation {
    pub const fn as_str(self) -> &'static str {
        match self {
            ContextIsolation::Fresh => "fresh",
            ContextIsolation::Fork => "fork",
        }
    }
}

/// What one role is allowed to do. Deny-by-default: `grants` is a ceiling, not a
/// starting point, and `may_spawn` has to be set explicitly.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RolePolicy {
    /// The grants this role may hold. A grant the parent holds but this role
    /// does not list is dropped from the child.
    pub grants: Vec<String>,
    /// Whether this role may spawn a sub-agent, when the parent also granted
    /// [`SPAWN_SUBAGENT`]. Both halves are required.
    pub may_spawn: bool,
    /// Whether this role sees the parent's claim.
    pub context: ContextIsolation,
}

impl RolePolicy {
    /// No grants, no spawn, fresh context. The default every role gets.
    pub fn read_only() -> Self {
        Self::default()
    }

    pub fn with_grants<I, S>(mut self, grants: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.grants = grants.into_iter().map(Into::into).collect();
        self
    }

    pub fn spawning(mut self) -> Self {
        self.may_spawn = true;
        self
    }

    pub fn forked(mut self) -> Self {
        self.context = ContextIsolation::Fork;
        self
    }
}

/// Delegation bounds and policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelegationConfig {
    /// Pool size, lease TTL, queue capacity. `max_workers` is the concurrency
    /// bound - a full pool *queues*, it never refuses - and `lease_ttl_ms` sets
    /// the heartbeat cadence through
    /// [`SchedulerConfig::effective_heartbeat_interval_ms`].
    pub scheduler: SchedulerConfig,
    /// Per-call node count. A plan larger than this is a hard error naming the
    /// count; a truncated graph is a graph nobody asked for.
    pub max_nodes_per_call: usize,
    /// Lifetime cap for one parent: how many children it may have durably, at
    /// any moment, across every restart. This is the backstop for a loop that
    /// spawns one child at a time, which never saturates a semaphore - the count
    /// comes from the `task_specs` rows, not from memory.
    pub max_children_per_parent: u32,
    /// Grants each role may hold, and whether it may spawn.
    pub role_policies: BTreeMap<WorkerRole, RolePolicy>,
    /// What each ROOT task is allowed to hand down. A child does not appear
    /// here: it receives the intersection its role permits, computed from its
    /// parent's already-derived set, so a capability can never be widened by
    /// being copied one level down. Absent means nothing, which is the
    /// fail-closed answer.
    pub root_grants: BTreeMap<TaskId, Vec<String>>,
    /// The workspace every sub-agent turn runs in. The composition root knows
    /// it; `WindRuntime` does not expose it.
    pub workspace_root: PathBuf,
}

impl Default for DelegationConfig {
    fn default() -> Self {
        Self {
            scheduler: SchedulerConfig::default(),
            max_nodes_per_call: DagLimits::default().max_nodes,
            max_children_per_parent: 8,
            role_policies: BTreeMap::new(),
            root_grants: BTreeMap::new(),
            workspace_root: PathBuf::from("."),
        }
    }
}

impl DelegationConfig {
    /// The policy for a role. A role nobody configured gets
    /// [`RolePolicy::read_only`]: no grants, no spawn, fresh context.
    pub fn policy(&self, role: WorkerRole) -> RolePolicy {
        self.role_policies.get(&role).cloned().unwrap_or_default()
    }

    /// The capability set a root task starts from, and therefore what its whole
    /// subtree can ever be granted.
    pub fn root_grants(&self, task: &TaskId) -> Vec<String> {
        self.root_grants
            .get(task)
            .cloned()
            .unwrap_or_default()
    }
}

/// One task in the plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildPlan {
    pub task_id: TaskId,
    /// The task this one is a sub-agent of. `None` for a root.
    ///
    /// This is the *supervision* edge and it is NOT a data dependency: an
    /// integrator outlives the implementers it forked, so its children have to be
    /// able to run while it is still running. Data dependencies go in
    /// [`DelegationPlan::edges`].
    pub parent: Option<TaskId>,
    pub role: WorkerRole,
    pub goal: String,
    /// Scope strings. Written to `Assignment.scope` and `task_specs.constraints`.
    pub scope: Vec<String>,
    pub artifacts: Vec<OutputContract>,
    pub pins: Vec<VersionPin>,
    /// The grants the parent holds. The child gets the intersection with its
    /// role's policy, never a copy.
    pub grants: Vec<String>,
    /// This task's own limit, written to `task_specs.budget` - which is the
    /// durable home of the budget account, so a restart rebuilds it.
    pub budget: BudgetAmount,
    /// Taken from the parent before dispatch. `ZERO` is refused for a child: a
    /// zero reservation is exactly what lets a one-at-a-time spawn loop run
    /// forever, because the parent never pays for anything.
    pub reservation: BudgetAmount,
    pub deadline_ms: Option<u64>,
    /// Deterministic verification for this role's turn.
    pub verify_command: Option<(String, Vec<String>)>,
}

impl ChildPlan {
    pub fn new(task_id: TaskId, role: WorkerRole, goal: impl Into<String>) -> Self {
        Self {
            task_id,
            parent: None,
            role,
            goal: goal.into(),
            scope: Vec::new(),
            artifacts: Vec::new(),
            pins: Vec::new(),
            grants: Vec::new(),
            budget: BudgetAmount::ZERO,
            reservation: BudgetAmount::ZERO,
            deadline_ms: None,
            verify_command: None,
        }
    }

    pub fn child_of(mut self, parent: TaskId) -> Self {
        self.parent = Some(parent);
        self
    }

    pub fn granted<I, S>(mut self, grants: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.grants = grants.into_iter().map(Into::into).collect();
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

    pub(crate) fn spec(&self, session_id: &SessionId) -> TaskSpec {
        TaskSpec {
            task_id: self.task_id.clone(),
            session_id: session_id.clone(),
            parent_id: self.parent.clone(),
            goal: self.goal.clone(),
            constraints: self.scope.clone(),
            criteria: Vec::new(),
            inputs: Vec::new(),
            resources: Vec::new(),
            budget: self.budget,
            deadline_ms: self.deadline_ms,
            revision: 1,
            release_manifest: None,
            recovery_policy: RecoveryPolicy::default(),
        }
    }
}

/// A whole plan: the tasks plus the data dependencies between them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelegationPlan {
    pub session_id: SessionId,
    pub tasks: Vec<ChildPlan>,
    pub edges: Vec<TaskEdge>,
}

impl DelegationPlan {
    pub fn new(session_id: SessionId, tasks: Vec<ChildPlan>) -> Self {
        Self {
            session_id,
            tasks,
            edges: Vec::new(),
        }
    }

    pub fn with_edges(mut self, edges: Vec<TaskEdge>) -> Self {
        self.edges = edges;
        self
    }
}

/// What a worker is told it is, once the empty assignment has been filled in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubAgentTicket {
    pub assignment: Assignment,
    /// The worker slot the lease was issued against, so the stop is confirmed
    /// against the right slot instead of a name this crate invented.
    pub worker_id: WorkerId,
    pub role: WorkerRole,
    /// The computed child capability set: parent grants INTERSECT role grants.
    /// Never a copy of the parent.
    pub grants: Vec<String>,
    pub context: ContextIsolation,
    /// The parent's claim, present only when `context` is `Fork`.
    pub parent_claim: Option<String>,
    pub goal: String,
    pub session_id: SessionId,
    pub workspace_root: PathBuf,
    pub parent: Option<TaskId>,
    pub verify_command: Option<(String, Vec<String>)>,
    /// The incarnation token every write from this turn must carry.
    pub epoch: u64,
    /// The durable budget hold taken from the parent before dispatch.
    pub reservation_id: Option<ReservationId>,
}
