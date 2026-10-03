use std::collections::BTreeMap;
use std::path::PathBuf;

use wind_agent::{
    Assignment, BudgetAmount, DagLimits, JoinTimeouts, OutputContract, RecoveryAction,
    RecoveryPolicy, ReservationId, SchedulerConfig, TaskEdge, TaskSpec, VersionPin, WorkerId,
    WorkerRole,
};
use wind_agent::join::{ChildSlot, JoinSpec};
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
    /// The two clocks every parent-side join runs under.
    ///
    /// Unbounded by default, and that is the honest default rather than a
    /// convenient one: the alternative is a fan-out that waits forever for a
    /// child that will never answer, and this milestone has no reaper that
    /// would notice. An operator who wants a bound sets one here rather than
    /// discovering a hidden default later. `idle` longer than `run` is refused by
    /// `JoinSpec::validate`, not silently clamped.
    pub join_timeouts: JoinTimeouts,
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
            join_timeouts: JoinTimeouts::UNBOUNDED,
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
    /// Whether a parent may go on without this child.
    ///
    /// `false` — required — is the fail-closed default, and it is the only value
    /// that means anything before a caller asks for the other one: a required
    /// child that dies takes the parent down with it. This is the supervision
    /// sense of "optional", and it is NOT the same thing as an optional
    /// [`TaskEdge`], which says a *consumer* may run without an input.
    pub optional: bool,
    /// This child is its parent's VERIFIER: the task that answers the join's
    /// `AwaitVerification`.
    ///
    /// Not a role. `WorkerRole::Verifier` is a capability label and a plan is
    /// free to hire one for ordinary work — the acceptance plan has a verifier
    /// child that owes an artifact like any other — so the role cannot say which
    /// child carries the verdict. This says it, and [`ChildPlan::verifying`]
    /// sets it together with `optional`, because a verdict that never arrives
    /// must not take the parent down with it.
    ///
    /// A verifier child belongs in the join's roster, because the join has to
    /// wait for it before it can ask anybody; it is just never a required
    /// contract.
    pub verifier: bool,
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
            optional: false,
            verifier: false,
        }
    }

    pub fn child_of(mut self, parent: TaskId) -> Self {
        self.parent = Some(parent);
        self
    }

    /// A parent may finish without this child. Opt-in, because the default
    /// answer has to be the one that fails closed.
    pub fn optional(mut self) -> Self {
        self.optional = true;
        self
    }

    /// This child is the parent's verifier, and nothing else in the plan can
    /// say so. One builder for both halves because getting one without the other
    /// is a mistake with two bad outcomes: a verifier that is also required
    /// takes the parent down when the human it asked is slow.
    pub fn verifying(mut self) -> Self {
        self.verifier = true;
        self.optional = true;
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

    /// The child that carries this parent's verdict, if the plan declares one.
    ///
    /// A pure read of the plan, like [`DelegationPlan::join_specs`]: a plan that
    /// names no verifier produces a parent that reaches `AwaitVerification` and
    /// waits there, which is the honest outcome and not an error — the join has
    /// no verdict to apply and must not invent one.
    pub fn verifier_of(&self, parent: &TaskId) -> Option<&ChildPlan> {
        self.tasks
            .iter()
            .find(|task| task.verifier && task.parent.as_ref() == Some(parent))
    }

    /// One [`JoinSpec`] per parent that has children, keyed by that parent.
    ///
    /// This is the whole translation from "a plan" to "a parent that waits":
    ///
    /// a child is `required` unless its [`ChildPlan::optional`] says otherwise,
    ///   and a required child that fails takes the parent down with it;
    /// * a [`ChildPlan::verifying`] child is NOT a roster slot at all — the
    ///   verifier is what the roster is verified BY, so listing it would make the
    ///   join wait for the task its own `AwaitVerification` releases;
    /// * the contracts a child owes are the outputs of the edges that run
    ///   `parent -> that child` — filtered to the child, because a roster slot
    ///   that owed its sibling's contract would report a gap nobody can close;
    /// * `max_in_flight` is the pool size, because a fan-out wider than the pool
    ///   asks it to hold more leases than it has slots;
    /// * the two clocks come from [`DelegationConfig::join_timeouts`], unbounded
    ///   unless an operator said otherwise.
    ///
    /// It lives on [`DelegationPlan`] rather than beside `parent_first` in
    /// `tree.rs` because it reads the plan, the plan's edges and the config, and
    /// `tree.rs` deliberately knows about none of the third.
    ///
    /// # Orphans, self-parents and cycles
    ///
    /// **Skipped, not defaulted and not refused.** A task whose declared parent
    /// is not in `tasks` is nobody's roster entry: it is not waiting on anything
    /// and nothing is waiting on it, and inventing a parent for it would be a
    /// graph the caller never described. A task declared its own parent is
    /// skipped for the same reason — a parent that is also its own child would
    /// wait for itself forever — even though `validate` already refuses both
    /// shapes before this function is reached in production. A parent cycle does
    /// produce a spec per node, because each of them really does declare the
    /// other as a child; `wind_agent::validate` is what refuses the plan, and
    /// this function is a pure read that must not panic on any input at all.
    pub fn join_specs(&self, config: &DelegationConfig) -> BTreeMap<TaskId, JoinSpec> {
        // The pool size, floored at 1: `JoinSpec::validate` refuses a width of
        // zero, and a config that would build one has already been rejected by
        // `Scheduler::try_new` before this runs in production.
        let width = config.scheduler.max_workers.max(1);
        // The set of tasks that could be a parent at all. A child that names a
        // parent outside this set is an orphan, and an orphan gets no roster:
        // inventing the missing parent would be a graph nobody described.
        let declared: std::collections::BTreeSet<&TaskId> =
            self.tasks.iter().map(|task| &task.task_id).collect();
        let mut rosters: BTreeMap<TaskId, Vec<ChildSlot>> = BTreeMap::new();
        for child in &self.tasks {
            let Some(parent) = child.parent.clone() else {
                continue;
            };
            if parent == child.task_id || !declared.contains(&parent) {
                continue;
            }
            // A verifier is the CONSUMER of this fan-out, not another producer:
            // the join has to wait for it and refuse to wait for it in the same
            // breath, because it can only run once the children it checks are
            // done. Listing it in the roster would make `all_terminal` wait for a
            // task that `AwaitVerification` is what releases.
            if child.verifier {
                continue;
            }
            // An edge `parent -> child` names the contract the hop carries.
            let contracts: Vec<OutputContract> = self
                .edges
                .iter()
                .filter(|edge| edge.from == parent && edge.to == child.task_id)
                .map(|edge| edge.output.clone())
                .collect();
            rosters
                .entry(parent)
                .or_default()
                .push(ChildSlot {
                    task_id: child.task_id.clone(),
                    required: !child.optional,
                    contracts,
                    absent: false,
                    on_failure: if child.optional {
                        RecoveryAction::SkipOptional
                    } else {
                        RecoveryAction::FailParent
                    },
                });
        }
        rosters
            .into_iter()
            .map(|(parent, children)| {
                let spec = JoinSpec::new(parent.clone(), children)
                    .with_width(width)
                    .with_timeouts(config.join_timeouts);
                (parent, spec)
            })
            .collect()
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
