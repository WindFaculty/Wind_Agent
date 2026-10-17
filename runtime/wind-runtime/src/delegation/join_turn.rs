//! The two turn bodies this milestone adds, and what each is actually for.
//!
//! Neither of them does the joining. The join is driven by
//! [`DelegationRuntime::pump`](super::runtime::DelegationRuntime::pump) on the
//! driver thread, and a model call there stalls every delegation runtime in the
//! process, so a turn is always a *worker* thread: `run_sub_agent` starts one per
//! assignment and heartbeats its lease from a supervisor beside it.
//!
//! # [`JoinTurn`] — a parent that is fanning out
//!
//! It exists because `run_sub_agent` is what commits a worker's terminal record
//! and what keeps the lease heartbeat alive, and both of those belong to the
//! PARENT's row while the joining belongs to the pump:
//!
//! 1. **exactly one terminal record** (`worker.rs:375-377`). The parent's row
//!    reaches `VERIFYING` because the parent reported; without a turn there is no
//!    report, and `DelegationWriter::verify_parent` requires
//!    `state = 'VERIFYING'`.
//! 2. **a live lease** (`worker.rs:653-679`). The supervisor stops the moment the
//!    turn returns, so a parent whose turn returned instantly would be fenced on
//!    its own heartbeat cadence long before its children finish.
//!
//! Neither is reachable from `pump`, which holds no worker and no lease. So the
//! body hands the turn straight to the configured one and reports whatever it
//! produced, unchanged.
//!
//! # [`GatedTurn`] — a verifier, which must not answer too early
//!
//! The verifier is a plan task, because `Scheduler` builds its graph once at
//! `open` and exposes no way to add a node, so a child created at
//! `AwaitVerification` could never be dispatched. That leaves the ordering: the
//! verifier must not read its siblings' output before they have produced it.
//!
//! The two gates that were available and why this is the one:
//!
//! * **A required data edge from the children.** `Scheduler::dependencies_satisfied`
//!   wants each producer `Completed`, and the only way a child gets there is
//!   `Scheduler::verify` — which is terminal and one-way. A rejection re-queues
//!   the children afterwards, and a `Completed` child can never be re-queued, so
//!   this gate would make the second round of every fan-out impossible.
//! * **Parking this turn, on the worker's own thread.** The verifier is
//!   dispatched like any other task, with its own lease, its own supervisor and
//!   its own durable record, and it waits on a condvar until the join says the
//!   round is over. The driver thread is not involved at any point.
//!
//! The cost is stated rather than hidden: a parked verifier holds one pool slot
//! for the length of the round, so a pool sized exactly to the fan-out serialises
//! the children behind it.

use std::sync::Arc;
use std::time::{Duration, Instant};

use wind_kernel::TaskId;

use super::worker::{SubAgentOutcome, SubAgentRequest, SubAgentTurn};
use super::DelegationCore;

/// The turn a parent runs while its join is being driven by `pump`.
pub struct JoinTurn {
    /// The configured body. Not wrapped, replaced, or second-guessed: this
    /// decides nothing, so it has nothing to contribute but the work.
    inner: Arc<dyn SubAgentTurn>,
}

impl JoinTurn {
    pub fn new(inner: Arc<dyn SubAgentTurn>) -> Self {
        Self { inner }
    }
}

impl SubAgentTurn for JoinTurn {
    fn run(&self, request: &SubAgentRequest<'_>) -> SubAgentOutcome {
        self.inner.run(request)
    }

    fn teardown(&self, request: &SubAgentRequest<'_>) {
        self.inner.teardown(request);
    }

    fn tears_down(&self) -> bool {
        self.inner.tears_down()
    }
}

/// The turn a verifier runs: it waits for the round to be over, then answers.
pub struct GatedTurn {
    core: Arc<DelegationCore>,
    /// The parent whose join this verifier judges. Its phase is the only thing
    /// that can release the gate.
    parent: TaskId,
    inner: Arc<dyn SubAgentTurn>,
}

impl GatedTurn {
    pub(crate) fn new(
        core: Arc<DelegationCore>,
        parent: TaskId,
        inner: Arc<dyn SubAgentTurn>,
    ) -> Self {
        Self {
            core,
            parent,
            inner,
        }
    }

    /// Block until the join is asking for a verdict, the parent is terminal, or
    /// the operator's run clock has passed.
    ///
    /// The deadline comes from [`DelegationConfig::join_timeouts`](super::DelegationConfig),
    /// which is `UNBOUNDED` by default — so the default is an honest wait for
    /// ever rather than a hidden one. On expiry the turn runs anyway: a verdict
    /// the join is not ready for is read and ignored, which is a wasted turn, and
    /// refusing to answer at all would be the join failing to say what it wants.
    fn await_round(&self) {
        let budget = self
            .core
            .config
            .join_timeouts
            .run_timeout_ms
            .map(Duration::from_millis);
        let deadline = budget.map(|budget| Instant::now() + budget);
        let mut guard = self.core.wait_handle();
        loop {
            if self.core.verification_is_ready(&self.parent) {
                return;
            }
            let remaining = match deadline {
                None => Duration::from_millis(250),
                Some(deadline) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        tracing::warn!(
                            component = "wind-delegation",
                            event = "delegation.verifier.wait_expired",
                            parent = %self.parent,
                            "the verifier's wait hit the join's run clock; it answers \
                             anyway and the join decides whether to read it"
                        );
                        return;
                    }
                    remaining.min(Duration::from_millis(250))
                }
            };
            let (_next, timed_out) = self
                .core
                .wake
                .1
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard = _next;
            if timed_out.timed_out() && deadline.is_none() {
                // The condition is re-checked at the top; this branch only keeps
                // an unbounded wait from becoming a tight loop.
                std::thread::yield_now();
            }
        }
    }
}

impl SubAgentTurn for GatedTurn {
    fn run(&self, request: &SubAgentRequest<'_>) -> SubAgentOutcome {
        self.await_round();
        self.inner.run(request)
    }

    fn teardown(&self, request: &SubAgentRequest<'_>) {
        self.inner.teardown(request);
    }

    fn tears_down(&self) -> bool {
        self.inner.tears_down()
    }
}
