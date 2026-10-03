//! Sub-agent delegation: the piece that actually **runs** a worker (WA04 M3).
//!
//! `wind_agent::Scheduler` was already handing back an `Assignment` with an
//! empty `scope`, empty `grants` and a `ZERO` reservation, and nothing consumed
//! it. This module is the consumer. It takes a scheduled assignment, computes
//! the child's real capability envelope, writes it durably, runs a sub-agent
//! turn on its own thread, keeps that thread's lease alive from a *different*
//! thread, and lands exactly one `worker_results` record when the turn ends -
//! whatever the turn did.
//!
//! # Threads, not processes
//!
//! `Storage` holds an `OwnershipLock`
//! (`wind-platform/src/database/store.rs:49,62`): one process, one storage root,
//! and a second process opening the same root fails closed. `Storage` is
//! `Send + Sync` and is already shared across every `spawn_execution_worker`
//! thread, so a sub-agent is a thread and the durable writer is the same writer
//! the mission path uses.
//!
//! supervisor  the lease heartbeat, on its own thread (park/unpark, never sleep)
//! cancel      the cancel REQUEST, its fixpoint, and what it does not prove
//! worker      one turn: claim, supervise, tear down, one terminal record
//! plan        the task forest, the role policy and the bounds
//! join_pump   the parent-side join, stepped once per pump and made durable
//! join_turn   the turn a parent runs, and why it is not the joining
//! report      what one pump did and what one spawn admitted
//! error       every way this milestone refuses to do something
//! core        the shared state every worker thread touches
//! runtime     the public face: open, recover, pump, spawn, fence, reap
//! query       the read-only accessors over that state
//! tree        grant derivation and the parent-first walk
//!
//! # What the composition root has to supply
//!
//! Three things, and nothing else:
//!
//! 1. the plan ([`DelegationPlan`]) - the task forest the planner validated;
//! 2. a [`DelegationConfig`] - bounds, role policy, the workspace root;
//! 3. a [`SubAgentTurn`] body, if [`AgentLoopTurn`] is not the one you want.
//!    The default is one real coding turn through `AgentFacade::coding_task`.
//!
//! Who calls [`DelegationRuntime::open`] is
//! `crate::composition::DelegationService`, and the loop that drives it is that
//! service's driver thread. The three honest gaps below are stated there too,
//! next to the code that has to live with them.
//!
//! # Honest gaps
//!
//! * **The durable assignment lease is never extended.** `DelegationWriter` has
//!   no renew for `task_assignments.lease_expires_at_ms` and this module writes
//!   no fenced SQL of its own, so the durable deadline is fixed at dispatch. The
//!   lease that actually fences a write is the in-memory one, renewed every
//!   interval by the supervisor, plus the generation/epoch CAS in
//!   `DelegationWriter::advance_state`, which is durable on its own. Add a renew
//!   to the writer and wire it here when a reaper ships.
//! * **A cancel request is in-process.** 0011 is released (ADR-012) and there is
//!   no `cancelled_at` column to write. A cancelled task with no live worker is
//!   recorded in [`DelegationCancels`] and in its own terminal row; it is not
//!   durable across a restart. Startup recovery reaches the same tasks by a
//!   different route - it requeues everything that held a lease.
//! * **The worker tree is fixed at `open`.** `Scheduler` builds its state from
//!   a `ValidatedDag` and exposes no way to add a node, so a sub-agent spawned
//!   at runtime by [`DelegationRuntime::submit_child`] is admitted durably
//!   (task row, budget, grants, depth) but is not dispatched by this scheduler.
//!   Run it by opening a `DelegationRuntime` for the extended plan. The same
//!   constraint is why the VERIFIER is plan-declared
//!   ([`ChildPlan::verifying`]) rather than created at `AwaitVerification`: what
//!   the join controls is *when* it runs, through a required data edge from every
//!   child, not whether it exists.
//! * **A re-queue's feedback is not durable.** The verifier's words reach the
//!   next dispatch (see [`DelegationCore::rewrite_goal`]) and the join's own
//!   prompt list, but `task_specs.goal` is unchanged: writing it belongs to
//!   `wind-adapters`, and DEP-001 forbids this crate from writing bound SQL.
//! * **The production turn body does not emit a verdict.** A verdict is read
//!   from the verifier task's `evidence` entries, and `AgentLoopTurn` reports its
//!   turn id there. The verifier is dispatched, fenced and read back correctly
//!   today; only the text is missing, and
//!   [`verdict_contract`](crate::delegation::verdict_contract) is the shape it
//!   has to answer in.
//!
//! One design decision is load-bearing and is easier to read here than at its
//! call sites: the [`wind_agent::scheduler::Driver`] OWNS the scheduler. One
//! machine, not two — the inbox can only be applied to the scheduler that holds
//! the leases, and a second scheduler over the same graph is a split brain.
//! Everything else borrows it through one operation at a time
//! (`DelegationCore::with_scheduler`), including the parent-side join table:
//! a [`wind_agent::join::ParentJoin`] holds no scheduler and is handed one per
//! call, so a join and the driver loop are never two machines over one graph.

mod core;
mod error;
mod plan;
mod query;
mod report;
mod runtime;
mod tree;

pub mod cancel;
pub mod join_pump;
pub mod join_turn;
pub mod supervisor;
pub mod worker;

pub use cancel::{CancelReport, DelegationCancels};
pub use error::DelegationError;
pub use join_pump::verdict_contract;
pub use join_turn::JoinTurn;
pub use plan::{
    ChildPlan, ContextIsolation, DelegationConfig, DelegationPlan, RolePolicy, SubAgentTicket,
    MAX_FAILURE_TEXT, SPAWN_SUBAGENT, TERMINAL_COMMIT_ATTEMPTS,
};
pub use report::{ChildAdmission, PumpReport};
pub use runtime::DelegationRuntime;
pub use supervisor::{HeartbeatReport, LeaseSupervisor, RenewOutcome};
pub use tree::derive_grants;
pub use worker::{AgentLoopTurn, SubAgentOutcome, SubAgentRequest, SubAgentTurn};

/// Buffer one early worker result in the durable inbox, exactly the way
/// [`DelegationRuntime`] does when a terminal commit loses a race.
///
/// Exposed so a test (or an out-of-process driver) can put a row where the real
/// one would go and let the driver loop drain it. It is the same repository call
/// [`DelegationRuntime::pump`] reads back, so a row written here is a row the
/// production loop has to answer.
pub fn delegation_inbox_append(
    tx: &wind_platform::database::WriteTx<'_>,
    task_id: &wind_kernel::TaskId,
    generation: u64,
    epoch: u64,
    payload: &str,
    received_at_ms: u64,
) -> Result<bool, wind_platform::database::StorageError> {
    wind_adapters::persistence::TaskEventInboxRepository.append(
        tx,
        task_id,
        generation,
        epoch,
        "worker_result",
        payload,
        received_at_ms,
    )
}

pub(crate) use core::DelegationCore;

/// Thread name of the composition root's delegation driver loop. Named so a
/// thread dump says which loop is spinning without a symbol lookup.
pub const DRIVER_THREAD_NAME: &str = "wind-delegation-driver";

