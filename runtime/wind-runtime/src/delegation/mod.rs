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
//!   Run it by opening a `DelegationRuntime` for the extended plan.

mod core;
mod error;
mod plan;
mod query;
mod report;
mod runtime;
mod tree;

pub mod cancel;
pub mod supervisor;
pub mod worker;

pub use cancel::{CancelReport, DelegationCancels};
pub use error::DelegationError;
pub use plan::{
    ChildPlan, ContextIsolation, DelegationConfig, DelegationPlan, RolePolicy, SubAgentTicket,
    MAX_FAILURE_TEXT, SPAWN_SUBAGENT, TERMINAL_COMMIT_ATTEMPTS,
};
pub use report::{ChildAdmission, PumpReport};
pub use runtime::DelegationRuntime;
pub use supervisor::{HeartbeatReport, LeaseSupervisor, RenewOutcome};
pub use tree::derive_grants;
pub use worker::{AgentLoopTurn, SubAgentOutcome, SubAgentRequest, SubAgentTurn};

pub(crate) use core::DelegationCore;
