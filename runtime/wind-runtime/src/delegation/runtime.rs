use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use wind_adapters::persistence::{
    DelegatedTaskRow, DelegationRecovery, DelegationRecoveryReport, DelegationWriter,
    SqliteBudgetLedger, SqliteInbox,
};
use wind_agent::scheduler::{Driver, DriverConfig};
use wind_agent::{
    Assignment, AssignmentId, DagError, DagLimits, ReservationId, Scheduler, TaskNode, TaskState,
    WorkerId, WorkerRole,
};
use wind_kernel::{TaskId, Timestamp};
use wind_platform::database::Storage;

use crate::delegation::worker::{run_sub_agent, spawn_heartbeat, AgentLoopTurn};
use crate::WindRuntime;

use super::tree::{durable_child_count, durable_children, parent_first};
use super::{
    derive_grants, join_pump, CancelReport, ChildAdmission, ChildPlan, DelegationCancels,
    DelegationConfig, DelegationCore, DelegationError, DelegationPlan, PumpReport, SubAgentTicket,
    SubAgentTurn, SPAWN_SUBAGENT,
};

/// The public face. Construct it once from the composition root and share the
/// `Arc`.
pub struct DelegationRuntime {
    pub(super) core: Arc<DelegationCore>,
}

impl DelegationRuntime {
    /// Open a delegation runtime for one plan.
    ///
    /// Writes the plan durably - tasks, then specs, then edges, parent-first, in
    /// ONE transaction, which is the insert-order contract of migration
    /// 0011:28-37 - reads the durable `scheduler_epoch`, and builds the
    /// in-memory scheduler stamped with it.
    ///
    /// This does NOT run startup recovery. [`DelegationRuntime::recover`] is
    /// separate on purpose: recovery requeues everything that held a lease and
    /// bumps the epoch, so calling it while workers are live would fence all of
    /// them.
    pub fn open(
        runtime: Arc<WindRuntime>,
        plan: DelegationPlan,
        config: DelegationConfig,
    ) -> Result<Arc<Self>, DelegationError> {
        let mut plan = plan;
        // The verifier is dispatched LAST, whatever order the caller wrote. It is
        // a task like any other, so it competes for a pool slot, and the one
        // guarantee it has is that its turn parks until the join is asking — which
        // is only useful if the children got to run first. A stable sort keeps
        // every other declaration order exactly as written.
        plan.tasks.sort_by_key(|child| child.verifier);
        // Bound 2 of 3: the per-call node cap, checked before a single row is
        // written. A hard error naming the count, never a truncation.
        if plan.tasks.len() > config.max_nodes_per_call {
            return Err(DelegationError::NodeBudgetExceeded {
                requested: plan.tasks.len(),
                max: config.max_nodes_per_call,
            });
        }
        let nodes: Vec<TaskNode> = plan
            .tasks
            .iter()
            .map(|child| {
                let mut node = TaskNode::new(child.task_id.clone());
                node.parent_id = child.parent.clone();
                node
            })
            .collect();
        let dag = wind_agent::validate(
            &nodes,
            &plan.edges,
            DagLimits {
                max_depth: config.scheduler.max_depth,
                max_nodes: config.max_nodes_per_call,
            },
        )
        .map_err(DelegationError::Dag)?;

        let storage: Arc<Storage> = Arc::clone(&runtime.core.storage);
        let session_id = plan.session_id.clone();
        let now = Timestamp::now_utc();
        let rows: Vec<DelegatedTaskRow> = plan
            .tasks
            .iter()
            .map(|child| DelegatedTaskRow {
                spec: child.spec(&session_id),
                turn_id: None,
                state: TaskState::Pending,
                dispatch_at_ms: None,
                now,
            })
            .collect();
        let edges = plan.edges.clone();
        storage.commit(move |tx| {
            for row in &rows {
                DelegationWriter.create_task(tx, row)?;
            }
            for edge in &edges {
                DelegationWriter.put_edge(tx, edge, now)?;
            }
            Ok(())
        })?;

        // The durable incarnation token. `LeaseTable` restarts generations at 1
        // in every fresh table, so this is the only thing that can refuse a
        // pre-restart zombie.
        let epoch = storage.read(|conn| DelegationWriter.scheduler_epoch(conn))?;
        let scheduler =
            Scheduler::try_new(dag, config.scheduler, epoch).map_err(DelegationError::Config)?;
        // The driver owns the scheduler from here on: it is the only place the
        // four phases (reap, drain the durable inbox, self-fence, dispatch) are
        // ordered correctly, and a second scheduler over this graph would be a
        // split brain. The inbox is this process's shared `task_event_inbox`,
        // so a result buffered for one task is drained by the tick that owns it.
        let driver = Driver::new(
            scheduler,
            SqliteInbox::new(Arc::clone(&storage)),
            DriverConfig::default(),
        )
        .map_err(|error| DelegationError::Storage(error.to_string()))?;

        let mut budget = SqliteBudgetLedger::open(Arc::clone(&storage))?;
        let mut plans: BTreeMap<TaskId, ChildPlan> = BTreeMap::new();
        let mut depth: BTreeMap<TaskId, u32> = BTreeMap::new();
        // Parent-first, so a child's capability set is computed from its
        // parent's ALREADY-DERIVED set. Walking the children first would let a
        // root's own grants leak past the role that was supposed to narrow them.
        for child in parent_first(&plan.tasks) {
            budget.register(child.task_id.clone(), child.budget);
            let mut child = child.clone();
            if child.grants.is_empty() {
                child.grants = match child.parent.clone() {
                    Some(parent) => match plans.get(&parent) {
                        Some(parent_plan) => {
                            let policy = config.policy(parent_plan.role);
                            derive_grants(&parent_plan.grants, &policy)
                        }
                        None => Vec::new(),
                    },
                    None => config.root_grants(&child.task_id),
                };
            }
            let d = match &child.parent {
                Some(parent) => depth.get(parent).copied().unwrap_or(0) + 1,
                None => 0,
            };
            depth.insert(child.task_id.clone(), d);
            plans.insert(child.task_id.clone(), child);
        }

        let turn: Arc<dyn SubAgentTurn> = Arc::new(AgentLoopTurn::new(Arc::clone(&runtime)));
        // The parent-side join specs, read off the plan BEFORE `config` moves
        // into the core. This is the only place a plan becomes join state, and
        // it is a pure read of the plan plus the bounds.
        let specs = plan.join_specs(&config);
        let core = Arc::new(DelegationCore {
            runtime,
            storage,
            scheduler: Mutex::new(driver),
            joins: Mutex::new(BTreeMap::new()),
            specs: Mutex::new(specs),
            budget: Mutex::new(budget),
            cancels: Arc::new(DelegationCancels::new()),
            config,
            turn: Mutex::new(turn),
            session: session_id,
            plans: Mutex::new(plans),
            issued_grants: Mutex::new(BTreeMap::new()),
            issued_ids: Mutex::new(BTreeMap::new()),
            depth: Mutex::new(depth),
            heartbeats: Mutex::new(BTreeMap::new()),
            live: (Mutex::new(0), Condvar::new()),
            wake: (Mutex::new(()), Condvar::new()),
        });
        // Seed the join table through the core, so the scheduler borrow is
        // taken and released here and nowhere else. The count is normally zero:
        // a join attaches to a `RUNNING` parent and nothing has been dispatched
        // yet, which is exactly why the pump seeds it again after its tick.
        core.seed_joins(
            &core.specs.lock().unwrap_or_else(|p| p.into_inner()).clone(),
            core.now_ms(),
        );
        Ok(Arc::new(Self { core }))
    }

    /// Replace the turn body. The default is [`AgentLoopTurn`].
    pub fn set_turn(&self, turn: Arc<dyn SubAgentTurn>) {
        *self.core.turn.lock().unwrap_or_else(|p| p.into_inner()) = turn;
    }

    /// The incarnation token this runtime stamps on every lease and requires on
    /// every accepted write.
    pub fn epoch(&self) -> u64 {
        self.core.scheduler_epoch()
    }

    /// The storage handle, for the composition root's own queries.
    pub fn storage(&self) -> &Arc<Storage> {
        &self.core.storage
    }

    /// The observed clock, shared by the runtime and every supervisor thread.
    pub fn now_ms(&self) -> u64 {
        self.core.now_ms()
    }

    pub fn config(&self) -> &DelegationConfig {
        &self.core.config
    }

    /// Startup recovery. Requeues every task that held a lease, closes its
    /// attempt as `INTERRUPTED -> FAILED` and hands back the epoch the next
    /// incarnation must use.
    ///
    /// Refused while a worker of THIS runtime is live: recovery releases every
    /// lease and requeues every task, so calling it on a running process fences
    /// its own healthy workers. The composition root therefore calls the
    /// recovery pass once, from the constructor of the delegation service, before
    /// any runtime — and therefore any worker — exists; this method is the
    /// reachable form of the same statement and says no rather than doing it.
    pub fn recover(&self) -> Result<DelegationRecoveryReport, DelegationError> {
        let live = self.core.cancels.live_tasks();
        if !live.is_empty() {
            return Err(DelegationError::WorkersLive { tasks: live });
        }
        let dispatch_at_ms = self.now_ms();
        let now = Timestamp::now_utc();
        self.core
            .storage
            .commit(move |tx| DelegationRecovery.recover(tx, dispatch_at_ms, now))
            .map_err(DelegationError::from)
    }

    /// Dispatch everything the pool has room for, and start one worker thread
    /// per assignment.
    ///
    /// One driver tick, not a bare `dispatch_batch`: the tick also reaps expired
    /// leases, drains the durable inbox (a result that arrived early is applied
    /// before the readiness walk, so the consumer it unblocks is visible in this
    /// same tick) and tells holders that stopped proving they are alive to stop.
    /// Bound 1 of 3 is here: a full pool returns `queued`, it never refuses —
    /// whatever the pool could not take stays in the driver's ready queue and the
    /// next tick drains it.
    ///
    /// The tick and its dispatch loop are deliberately the FIRST thing here, and
    /// the parent-side joins are stepped only after: `ParentJoin::new` needs a
    /// `RUNNING` parent, and only `dispatch` makes one.
    pub fn pump(&self, now_ms: u64) -> Result<PumpReport, DelegationError> {
        let mut report = PumpReport::default();
        let tick = self
            .core
            .tick(now_ms)
            .map_err(|error| DelegationError::Storage(error.to_string()))?;

        // A holder that stopped renewing is told to stop, durably and in memory.
        // The lease is NOT released here: the self-fence deliberately leaves the
        // expiry running so the quarantine backstop still has a clock to watch
        // (`driver.rs`, "This is NOT the quarantine backstop").
        for notice in &tick.fence_notices {
            report.fenced_workers.push(notice.task_id.clone());
            self.fence_task(&notice.task_id, now_ms);
        }
        for applied in &tick.applied {
            report.inbox.push(format!(
                "{} {} {}: {}",
                applied.kind,
                applied.task_id,
                applied.outcome.as_str(),
                applied.reason
            ));
        }

        // One durable read for the whole batch: the lifetime backstop counts
        // children in the `task_specs` rows, not in memory.
        let tree = self.core.read_task_tree()?;
        let dispatched_ids: Vec<TaskId> = tick
            .dispatched
            .iter()
            .map(|assignment| assignment.task_id.clone())
            .collect();

        // Persist this tick's dispatches BEFORE the join phase, and start their
        // workers only after it. Two ordering facts decide the split:
        //
        // * `ParentJoin::new` attaches to a RUNNING parent, and the parent's own
        //   turn reports `Succeeded -> VERIFYING` the moment it returns. A worker
        //   started first can leave RUNNING before the join is ever seeded (an
        //   instant scripted body does exactly that), which is the race this
        //   removes.
        // * `is_fan_out` reads the grants the ticket was issued with, and those
        //   are installed while the dispatch is persisted - so the join can only
        //   see a fan-out parent after its dispatch row exists.
        //
        // Nothing is spawned until every ticket for this tick exists and the
        // join has been advanced once. The join block never blocks on a model:
        // the verifier is a TASK, started below like any other, and the pump
        // returns before its answer exists.
        let mut pending: Vec<(SubAgentTicket, Arc<dyn SubAgentTurn>)> = Vec::new();
        for assignment in tick.dispatched {
            self.start_one(&assignment, &tree, now_ms, &mut report, &mut pending)?;
        }
        let advanced = join_pump::advance(&self.core, now_ms, &dispatched_ids)?;
        report.joins.extend(advanced.notes);
        for assignment in advanced.extra {
            self.start_one(&assignment, &tree, now_ms, &mut report, &mut pending)?;
        }
        for (ticket, turn) in pending {
            self.start_worker(ticket, turn);
        }

        report.queued = self
            .core
            .with_scheduler(|scheduler| scheduler.ready_queue().len());
        Ok(report)
    }

    /// Turn one dispatched assignment into a lease, a persisted dispatch and a
    /// report entry, or refuse it and say why. The worker itself is queued on
    /// `pending`: the caller decides when this tick's workers may start, so the
    /// join phase can seed against a parent that is still `RUNNING`.
    ///
    /// Split out of [`DelegationRuntime::pump`] because the join phase leases
    /// work of its own, and a second copy of "reserve, persist, start" would be a
    /// second place for the budget and the fence to drift.
    fn start_one(
        &self,
        assignment: &Assignment,
        tree: &BTreeMap<TaskId, Option<TaskId>>,
        now_ms: u64,
        report: &mut PumpReport,
        pending: &mut Vec<(SubAgentTicket, Arc<dyn SubAgentTurn>)>,
    ) -> Result<(), DelegationError> {
        let task_id = assignment.task_id.clone();
        let (ticket, durable) = match self.build_ticket(assignment, tree, now_ms) {
            Ok(pair) => pair,
            Err(error) => {
                report.refused.push((task_id, error.to_string()));
                return Ok(());
            }
        };
        if self.core.cancels.is_requested(&task_id) {
            // Cancelled before it ever started. Nothing is acting on the critical
            // path, so fencing now is the vacuous case Kubernetes describes - and
            // it is the only way a cancel request stops a task that has not
            // started yet.
            self.fence_task(&task_id, now_ms);
            report.cancelled_before_start.push(task_id);
            return Ok(());
        }
        match self.persist_dispatch(&ticket, durable) {
            Ok(()) => {}
            Err(DispatchRefusal::Fenced(reason)) => {
                self.return_reservation(ticket.reservation_id.clone());
                report.refused.push((task_id, reason));
                return Ok(());
            }
            Err(DispatchRefusal::Storage(error)) => {
                self.return_reservation(ticket.reservation_id.clone());
                return Err(DelegationError::Storage(error));
            }
        }
        pending.push((
            ticket.clone(),
            self.turn_for(&task_id, ticket.role, ticket.parent.as_ref()),
        ));
        report.dispatched.push(ticket);
        Ok(())
    }

    /// Which BODY runs one task's turn.
    ///
    /// Three shapes, and nothing else decides it:
    ///
    /// * a plan's VERIFIER gets [`GatedTurn`](super::join_turn::GatedTurn), which
    ///   parks on its own worker thread until the join is asking for a verdict —
    ///   the driver thread never waits on one;
    /// * a task that may fan out gets
    ///   [`JoinTurn`](super::join_turn::JoinTurn), which is not the joining
    ///   ([`DelegationRuntime::pump`] is) but is the two things a parent needs
    ///   from a turn and cannot get without one: the single terminal record that
    ///   carries its row to `VERIFYING`, and the lease heartbeat that keeps that
    ///   row alive while its children run;
    /// * everyone else gets the configured body, unchanged.
    fn turn_for(
        &self,
        task: &TaskId,
        role: WorkerRole,
        parent: Option<&TaskId>,
    ) -> Arc<dyn SubAgentTurn> {
        let configured = Arc::clone(&self.core.turn.lock().unwrap_or_else(|p| p.into_inner()));
        if self.core.plan_of(task).is_some_and(|plan| plan.verifier) {
            if let Some(parent) = parent {
                return Arc::new(super::join_turn::GatedTurn::new(
                    Arc::clone(&self.core),
                    parent.clone(),
                    configured,
                ));
            }
        }
        if self.core.is_fan_out(task) && self.core.config.policy(role).may_spawn {
            return Arc::new(super::join_turn::JoinTurn::new(configured));
        }
        configured
    }

    fn persist_dispatch(
        &self,
        ticket: &SubAgentTicket,
        from: TaskState,
    ) -> Result<(), DispatchRefusal> {
        let writer = DelegationWriter;
        let assignment = ticket.assignment.clone();
        let assignment_id = assignment.assignment_id.clone();
        let generation = assignment.generation;
        // `UNIQUE(task_id, attempt_number)` on `task_attempts` (0002) is
        // satisfied by any strictly increasing per-task number, and the
        // generation is exactly that: monotonic per task, starting at 1. No
        // second counter, and no read to keep it honest.
        let attempt_number = generation;
        let now = Timestamp::now_utc();
        let lease_expires_at = now
            .plus_millis(i64::try_from(self.core.config.scheduler.lease_ttl_ms).unwrap_or(i64::MAX))
            .unwrap_or(now);
        let request = wind_adapters::persistence::DispatchRequest {
            assignment,
            attempt_number,
            lease_expires_at,
            from,
            now,
        };
        let advance_id = assignment_id.clone();
        self.core
            .storage
            .commit(move |tx| {
                let fence = writer.dispatch(tx, &request)?;
                if fence.is_applied() {
                    // CLAIMED -> RUNNING in the same transaction, so the row is
                    // never readable as claimed-and-abandoned.
                    writer.advance_state(
                        tx,
                        &advance_id,
                        generation,
                        TaskState::Claimed,
                        TaskState::Running,
                        now,
                    )?;
                }
                Ok(fence)
            })
            .map(|fence| {
                if fence.is_applied() {
                    Ok(())
                } else {
                    Err(DispatchRefusal::Fenced(
                        fence
                            .loss()
                            .map(|l| l.as_str().to_string())
                            .unwrap_or_default(),
                    ))
                }
            })
            .map_err(|error| DispatchRefusal::Storage(error.to_string()))?
    }

    fn return_reservation(&self, reservation: Option<ReservationId>) {
        if let Some(reservation) = reservation {
            if let Err(error) = self.core.budget().release(&reservation) {
                tracing::warn!(
                    component = "wind-delegation",
                    event = "delegation.reservation_release_failed",
                    reservation = %reservation,
                    error = %error,
                    "a dispatch that never started could not return its reservation"
                );
            }
        }
    }

    /// Start one worker thread and its supervisor.
    fn start_worker(&self, ticket: SubAgentTicket, turn: Arc<dyn SubAgentTurn>) {
        let core = Arc::clone(&self.core);
        let task_id = ticket.assignment.task_id.clone();
        {
            let (lock, _) = &core.live;
            *lock.lock().unwrap_or_else(|p| p.into_inner()) += 1;
        }
        let heartbeat = match spawn_heartbeat(&core, &task_id) {
            Ok(heartbeat) => heartbeat,
            Err(error) => {
                core.worker_finished();
                core.degrade(format!(
                    "a supervisor thread for {task_id} could not start: {error}"
                ));
                return;
            }
        };
        let worker_core = Arc::clone(&core);
        let name = format!("wind-sub-{}", ticket.assignment.assignment_id.as_str());
        let spawned = std::thread::Builder::new()
            .name(name)
            .spawn(move || run_sub_agent(worker_core, turn, ticket, heartbeat));
        if let Err(error) = spawned {
            core.worker_finished();
            core.degrade(format!(
                "a worker thread for {task_id} could not start: {error}"
            ));
        }
    }

    /// Fill in everything `Scheduler::dispatch` leaves empty, take the budget
    /// hold, and name the durable state the dispatch may start from.
    fn build_ticket(
        &self,
        scheduled: &Assignment,
        tree: &BTreeMap<TaskId, Option<TaskId>>,
        now_ms: u64,
    ) -> Result<(SubAgentTicket, TaskState), DelegationError> {
        let task_id = scheduled.task_id.clone();
        let plan = self
            .core
            .plans
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&task_id)
            .cloned()
            .ok_or_else(|| DelegationError::Dag(vec![DagError::UnknownNode(task_id.clone())]))?;
        let parent = plan.parent.clone();

        // Bound 3 of 3: the durable per-parent lifetime cap. Checked after the
        // structural refusals below, because "this request is malformed" is a
        // more actionable answer than "you are at a cap" and the caller cannot
        // fix the second one by editing the request.
        if plan.reservation.is_zero() && plan.parent.is_some() {
            return Err(DelegationError::ZeroReservation { task: task_id });
        }
        if let Some(parent) = &parent {
            let spawned = durable_child_count(tree, parent);
            if spawned >= self.core.config.max_children_per_parent {
                return Err(DelegationError::ChildrenBudgetExceeded {
                    parent: parent.clone(),
                    spawned,
                    max: self.core.config.max_children_per_parent,
                });
            }
        }

        let policy = self.core.config.policy(plan.role);
        let grants = derive_grants(&plan.grants, &policy);
        let mut assignment = scheduled.clone();
        assignment.role = plan.role;
        assignment.scope = plan.scope.clone();
        assignment.artifacts = plan.artifacts.clone();
        assignment.pins = plan.pins.clone();
        assignment.grants = grants.clone();
        assignment.reservation = plan.reservation;
        assignment.deadline_ms = plan.deadline_ms.or(Some(
            now_ms.saturating_add(self.core.config.scheduler.lease_ttl_ms),
        ));
        // Re-stamp the assignment identity with the incarnation. `LeaseTable`
        // restarts `next_generation` at 0 in every fresh table, so a restarted
        // scheduler re-mints `asn_1` - and `task_assignments.assignment_id` is a
        // primary key. Without the epoch prefix a restart collides with a row
        // the previous incarnation wrote. One prefix, no new column.
        assignment.assignment_id = AssignmentId::new(format!(
            "asn_e{}_{}",
            self.epoch(),
            scheduled.assignment_id.as_str()
        ));

        // A parent reserves before the child is dispatched, never after.
        let reservation_id = match &parent {
            None => None,
            Some(parent) => Some(
                self.core
                    .budget()
                    .reserve(parent, &task_id, plan.reservation)
                    .map_err(|error| DelegationError::Storage(error.to_string()))?,
            ),
        };
        self.core
            .issued_grants
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(task_id.clone(), grants.clone());
        self.core
            .issued_ids
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(task_id.clone(), assignment.assignment_id.clone());

        let worker_id = self
            .core
            .with_scheduler(|scheduler| {
                scheduler
                    .leases()
                    .current(&task_id)
                    .map(|lease| lease.holder.clone())
            })
            .unwrap_or_else(|| WorkerId::new("w0"));
        let durable = self
            .core
            .read_task_state(&task_id)?
            .unwrap_or(TaskState::Pending);
        let ticket = SubAgentTicket {
            assignment,
            worker_id,
            role: plan.role,
            grants,
            context: policy.context,
            parent_claim: None,
            goal: plan.goal.clone(),
            session_id: self.core.session.clone(),
            workspace_root: self.core.config.workspace_root.clone(),
            parent: plan.parent.clone(),
            verify_command: plan.verify_command.clone(),
            epoch: self.epoch(),
            reservation_id,
        };
        Ok((ticket, durable))
    }

    /// Mechanism 5's runtime half: admit a sub-agent of a live worker.
    ///
    /// Denied unless BOTH hold: the parent's role opted in with
    /// [`RolePolicy::spawning`](super::plan::RolePolicy::spawning) and the parent's *issued* grants carry
    /// [`SPAWN_SUBAGENT`]. A copy of the parent's grants is never consulted -
    /// the parent's own parent does not get a vote.
    pub fn submit_child(
        &self,
        parent: &TaskId,
        child: ChildPlan,
    ) -> Result<ChildAdmission, DelegationError> {
        let parent_role = self
            .core
            .plans
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(parent)
            .map(|plan| plan.role)
            .unwrap_or(WorkerRole::Implementer);
        let parent_grants = self
            .core
            .issued_grants
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(parent)
            .cloned()
            .ok_or_else(|| DelegationError::SpawnDenied {
                task: parent.clone(),
                role: parent_role,
                reason: "the parent holds no issued assignment".to_string(),
            })?;
        let policy = self.core.config.policy(parent_role);
        if !policy.may_spawn {
            return Err(DelegationError::SpawnDenied {
                task: parent.clone(),
                role: parent_role,
                reason: format!("role {parent_role} did not opt into spawning"),
            });
        }
        if !parent_grants.iter().any(|grant| grant == SPAWN_SUBAGENT) {
            return Err(DelegationError::SpawnDenied {
                task: parent.clone(),
                role: parent_role,
                reason: format!("the parent was not granted {SPAWN_SUBAGENT}"),
            });
        }

        let depth = self
            .core
            .depth
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(parent)
            .copied()
            .unwrap_or(0)
            + 1;
        if depth > self.core.config.scheduler.max_depth {
            return Err(DelegationError::DepthExceeded {
                task: child.task_id.clone(),
                depth,
                max: self.core.config.scheduler.max_depth,
            });
        }

        let tree = self.core.read_task_tree()?;
        if child.reservation.is_zero() {
            return Err(DelegationError::ZeroReservation {
                task: child.task_id.clone(),
            });
        }
        let spawned = durable_child_count(&tree, parent);
        if spawned >= self.core.config.max_children_per_parent {
            return Err(DelegationError::ChildrenBudgetExceeded {
                parent: parent.clone(),
                spawned,
                max: self.core.config.max_children_per_parent,
            });
        }

        let policy = self.core.config.policy(child.role);
        let mut child = child;
        child.grants = derive_grants(&parent_grants, &policy);
        let grants = child.grants.clone();
        let row = DelegatedTaskRow {
            spec: child.spec(&self.core.session),
            turn_id: None,
            state: TaskState::Pending,
            dispatch_at_ms: None,
            now: Timestamp::now_utc(),
        };
        // The child's row first, then the hold: `budget_reservations` has a
        // foreign key on `tasks(task_id)` for the child, so the row cannot
        // precede it. The hold still lands before anything is DISPATCHED, which
        // is the rule the ledger states - not before the child is a row.
        self.core
            .storage
            .commit(move |tx| DelegationWriter.create_task(tx, &row))?;
        self.core
            .budget()
            .register(child.task_id.clone(), child.budget);
        let reservation_id = self
            .core
            .budget()
            .reserve(parent, &child.task_id, child.reservation)
            .map_err(|error| DelegationError::Budget(error.to_string()))?;
        self.core
            .plans
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(child.task_id.clone(), child.clone());
        self.core
            .depth
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(child.task_id.clone(), depth);
        Ok(ChildAdmission {
            task_id: child.task_id,
            grants,
            reservation_id: Some(reservation_id),
            dispatched: false,
        })
    }

    /// Mechanism 7: request cancellation of a whole worker tree, to a fixpoint.
    ///
    /// This signals; it does not transition. A task with a live worker stays
    /// non-terminal until that worker flushes its own record, which is the
    /// Kubernetes rule: *"you must ensure all code guarded by this lease has
    /// successfully completed prior to cancelling the context, or you may have
    /// two processes simultaneously acting on the critical path."*
    pub fn cancel_subtree(&self, root: &TaskId) -> Result<CancelReport, DelegationError> {
        let tree = self.core.read_task_tree()?;
        Ok(self
            .core
            .cancels
            .cancel_fixpoint(root, |task| durable_children(&tree, task)))
    }

    /// Fence a task's assignment, durably and in memory, without asking it to
    /// stop politely.
    ///
    /// This is the takeover path: the worker is told nothing, its terminal
    /// record is refused, and the row is stored anyway with `fenced = 1` so a
    /// zombie stays visible. It is NOT the cancel path - a cancel leaves the
    /// lease alone precisely so the worker's own final record is accepted.
    pub fn fence_task(&self, task: &TaskId, now_ms: u64) -> bool {
        self.core.fence(task, now_ms)
    }

    /// Expire due leases and force-free the slots that were never confirmed
    /// stopped. Runs on every pump, exactly like `Scheduler::dispatch` runs it.
    pub fn reap(&self, now_ms: u64) -> Result<usize, DelegationError> {
        Ok(self.core.with_scheduler(|scheduler| {
            let before = scheduler.receipts().len();
            let _ = scheduler.reap_due(now_ms);
            scheduler.receipts().len() - before
        }))
    }

    /// Where a parent's join is, if this runtime holds one.
    ///
    /// A read, so a caller can see whether the table is populated without
    /// borrowing the machine: `None` means either "no children" or "not seeded
    /// yet", and only the join itself can tell those apart.
    pub fn join_phase(&self, parent: &TaskId) -> Option<wind_agent::join::JoinPhase> {
        self.core
            .join_of(parent, |join| join.map(|join| join.phase()))
    }

    /// Drive one parent's join for exactly one operation, with the machine in
    /// hand.
    ///
    /// The whole point of the design: the driver keeps the scheduler and a join
    /// borrows it, so the two can never be two machines over one graph. Locks are
    /// taken `joins` then `scheduler` and released before this returns — see
    /// [`DelegationCore::join_of`] for why that order is total.
    ///
    /// `None` when this runtime holds no join for `parent`.
    pub fn with_join<R>(
        &self,
        parent: &TaskId,
        f: impl FnOnce(&mut wind_agent::join::ParentJoin, &mut Scheduler) -> R,
    ) -> Option<R> {
        self.core.join_mut(parent, |join| {
            join.map(|join| self.core.with_scheduler(|scheduler| f(join, scheduler)))
        })
    }

    /// Block until no worker thread is running, or the timeout expires.
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        let (lock, cvar) = &self.core.live;
        let deadline = std::time::Instant::now() + timeout;
        let mut live = lock.lock().unwrap_or_else(|p| p.into_inner());
        while *live > 0 {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (guard, timed_out) = cvar
                .wait_timeout(live, remaining)
                .unwrap_or_else(|p| p.into_inner());
            live = guard;
            if timed_out.timed_out() && *live > 0 {
                return false;
            }
        }
        true
    }
}

enum DispatchRefusal {
    Fenced(String),
    Storage(String),
}
