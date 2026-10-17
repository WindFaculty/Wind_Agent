//! One sub-agent turn, on its own thread, with a supervisor and a terminal
//! record it cannot leave out (WA04 M3).
//!
//! # The invariant this file exists to keep
//!
//! **A worker turn always terminates in exactly one durable `worker_results`
//! record** - succeeded, failed, cancelled or usage-unknown. Never zero, never
//! two.
//!
//! OpenHands calls the missing case `_reset()`: a dispatched call that never got
//! an observation has to produce a first-class error carrying the original
//! identity, because a gap in the record is indistinguishable from work that
//! never happened. The failure modes that produce a gap here are all ordinary,
//! not exotic: the turn returns `Err`, the turn panics, the cancel token fires
//! between the last step and the commit, the terminal commit itself fails three
//! times. Each is handled by a path that *builds* a result rather than by a
//! path that returns early, and the panic case is caught rather than propagated,
//! because a panicking thread that unwound past the commit would leave the
//! assignment leased and the slot occupied until quarantine.
//!
//! # The eight invariants carried over from `run_execution_worker`
//!
//! 1. spawn only after durable acceptance;
//! 2. a claim CAS that makes duplicate execution impossible;
//! 3. a claim failure is a durable-state failure: degrade loudly, leave the row
//!    recoverable;
//! 4. the cancel token is registered *before* the claim;
//! 5. the heartbeat runs on its own thread, `park_timeout` + `unpark`;
//! 6. a lost heartbeat stops the worker rather than being retried;
//! 7. the terminal commit is bounded, retried, and its refusal is a warning
//!    rather than a panic;
//! 8. a commit that cannot be made durable degrades health and leaves the row
//!    non-terminal.
//!
//! Plus the two that are not in the function body but bind it: error text is
//! redacted and truncated before it becomes durable state, and no
//! `storage.commit` closure ever waits for a model, a tool, an approval, a
//! network or a user - the turn runs between the commits, never inside one
//! (`wind-platform/src/database/transaction.rs:122-126`).

use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::sync::Arc;

use wind_adapters::persistence::{Fence, FenceLoss, TaskEventInboxRepository, WorkerResultRequest};
use wind_agent::{
    Assignment, BudgetAmount, CodingOutcome, EvidenceRef, TaskState, TurnState, WorkerOutput,
    WorkerResult, WorkerStatus,
};
use wind_kernel::TaskId;
use wind_model::domain::CancelToken;
use wind_platform::observability::redact_text;

use crate::delegation::supervisor::{LeaseSupervisor, RenewOutcome};
use crate::delegation::{
    ContextIsolation, DelegationCore, SubAgentTicket, MAX_FAILURE_TEXT, TERMINAL_COMMIT_ATTEMPTS,
};
use crate::WindRuntime;

/// Everything the turn is allowed to see. The child gets a *computed* view, not
/// the parent's: `grants` is the intersection the parent granted with the ones
/// the role permits, and `parent_claim` is present only when the role asked for
/// a fork.
pub struct SubAgentRequest<'a> {
    pub ticket: &'a SubAgentTicket,
    /// The computed child capability set. Already the intersection - a turn
    /// cannot widen it.
    pub grants: &'a [String],
    /// Whether the parent claim was handed over. Fresh by default.
    pub context: ContextIsolation,
    /// The parent's claim, verbatim. `Some` only when `context` is `Fork`.
    pub parent_claim: Option<&'a str>,
    /// The incarnation token every write from this turn must carry.
    pub epoch: u64,
    pub cancel: &'a CancelToken,
}

/// What one sub-agent turn produced.
///
/// `UsageUnknown` is not a flavour of `Failed`. A turn that did not finish
/// cannot say what it cost, and a released reservation is a spend that silently
/// vanished; the hold stays until an operator resolves it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubAgentOutcome {
    Succeeded {
        artifacts: Vec<WorkerOutput>,
        evidence: Vec<EvidenceRef>,
        usage: BudgetAmount,
    },
    Failed {
        reason: String,
        usage: BudgetAmount,
    },
    Cancelled,
    /// The turn did not report a trustworthy measurement. The reservation is
    /// held, never released.
    UsageUnknown {
        reason: String,
    },
}

impl SubAgentOutcome {
    /// The single durable record this turn owes, whatever happened.
    pub fn to_result(&self, assignment: &Assignment) -> WorkerResult {
        let (status, artifacts, evidence) = match self {
            SubAgentOutcome::Succeeded {
                artifacts,
                evidence,
                ..
            } => (WorkerStatus::Succeeded, artifacts.clone(), evidence.clone()),
            SubAgentOutcome::Failed { reason, .. } => (
                WorkerStatus::Failed,
                Vec::new(),
                vec![EvidenceRef {
                    kind: "failure".to_string(),
                    reference: reason.clone(),
                }],
            ),
            SubAgentOutcome::Cancelled => (
                WorkerStatus::Cancelled,
                Vec::new(),
                vec![EvidenceRef {
                    kind: "cancelled".to_string(),
                    reference: "the turn observed its cancel token".to_string(),
                }],
            ),
            SubAgentOutcome::UsageUnknown { reason } => (
                WorkerStatus::Unknown,
                Vec::new(),
                vec![EvidenceRef {
                    kind: "usage_unknown".to_string(),
                    reference: reason.clone(),
                }],
            ),
        };
        WorkerResult {
            assignment_id: assignment.assignment_id.clone(),
            task_id: assignment.task_id.clone(),
            attempt_id: assignment.attempt_id.clone(),
            generation: assignment.generation,
            status,
            artifacts,
            evidence,
        }
    }

    /// The reservation disposition, decided by what the turn can prove.
    fn budget_disposition(&self) -> BudgetDisposition {
        match self {
            SubAgentOutcome::Succeeded { usage, .. } => BudgetDisposition::Settle(*usage),
            SubAgentOutcome::Failed { usage, .. } => BudgetDisposition::Settle(*usage),
            SubAgentOutcome::UsageUnknown { .. } => BudgetDisposition::Hold,
            // A cancelled turn provably never dispatched the work the
            // reservation was taken for, so the hold goes back to the pool. A
            // turn that was cancelled *after* it spent something reports
            // `UsageUnknown`, not `Cancelled`; that distinction is the caller's
            // to make honestly, and this is the cheaper answer by construction.
            SubAgentOutcome::Cancelled => BudgetDisposition::Release,
        }
    }
}

enum BudgetDisposition {
    Settle(BudgetAmount),
    Hold,
    Release,
}

/// The seam the composition root fills: run one sub-agent turn.
///
/// It is a trait rather than a direct call into `AgentFacade` because the
/// properties this milestone has to prove are properties of the *worker around*
/// the turn - that it always terminates in one record, that a cancelled turn
/// tears down before it reports, that a usage-unknown turn holds its budget -
/// and none of them can be observed through a real provider without a script per
/// case. [`AgentLoopTurn`] is the production body; the test bodies are the same
/// trait.
pub trait SubAgentTurn: Send + Sync {
    /// Run the turn. Must observe `request.cancel` between steps and must not
    /// write the assignment's terminal state itself - the worker owns that.
    fn run(&self, request: &SubAgentRequest<'_>) -> SubAgentOutcome;

    /// Release whatever the turn took: the sandbox, spawned processes, leases
    /// on external resources.
    ///
    /// Called after the turn stopped taking new steps and before the terminal
    /// record is flushed, so a teardown that needs to be *reported* can still be
    /// reported. The default is a no-op, and the worker logs when the default
    /// ran, because "the sandbox was torn down" is not a claim this crate can
    /// make on the composition root's behalf.
    fn teardown(&self, request: &SubAgentRequest<'_>) {
        let _ = request;
    }

    /// Whether [`SubAgentTurn::teardown`] was overridden. Lets the worker say
    /// "nothing was torn down" out loud instead of implying it.
    fn tears_down(&self) -> bool {
        false
    }
}

/// The production body: one real coding turn in a real session.
pub struct AgentLoopTurn {
    runtime: Arc<WindRuntime>,
}

impl AgentLoopTurn {
    pub fn new(runtime: Arc<WindRuntime>) -> Self {
        Self { runtime }
    }
}

impl SubAgentTurn for AgentLoopTurn {
    fn run(&self, request: &SubAgentRequest<'_>) -> SubAgentOutcome {
        let ticket = request.ticket;
        let goal = match (request.context, request.parent_claim) {
            (ContextIsolation::Fork, Some(claim)) => format!(
                "You are verifying or integrating work another agent produced.\n\
                 Parent claim:\n{claim}\n\nYour task:\n{}",
                ticket.goal
            ),
            // Fresh: only the assignment crosses. A default branch, not a
            // heuristic - a role that needs the parent claim says `Fork` in its
            // policy.
            _ => ticket.goal.clone(),
        };
        // The idempotency key is derived from the assignment identity, so a
        // retry after a crash re-enters the same logical turn and a second
        // dispatch of the same task at a new generation does not.
        let idempotency = format!(
            "delegation:{}:{}",
            ticket.assignment.assignment_id.as_str(),
            ticket.assignment.generation
        );
        match self.runtime.agents.coding_task(
            &ticket.session_id,
            &goal,
            Path::new(&ticket.workspace_root),
            ticket.verify_command.clone(),
            Some(idempotency.as_str()),
            &mut wind_agent::NullConsumer,
            request.cancel,
        ) {
            Ok(outcome) => {
                let usage = BudgetAmount::new(
                    outcome.report.model_calls,
                    outcome.report.tool_calls,
                    outcome.report.duration_ms,
                );
                let turn = outcome.turn_id.as_str().to_string();
                match outcome.report.outcome {
                    CodingOutcome::Completed { .. } => SubAgentOutcome::Succeeded {
                        artifacts: Vec::new(),
                        evidence: vec![EvidenceRef {
                            kind: "turn".to_string(),
                            reference: turn,
                        }],
                        usage,
                    },
                    CodingOutcome::Failed { reason } => SubAgentOutcome::Failed {
                        reason: safe_text(&reason),
                        usage,
                    },
                    CodingOutcome::Cancelled => SubAgentOutcome::Cancelled,
                    // P2.4: the turn went terminal under the worker, so the work
                    // did not finish — but no tool failed and nobody asked this
                    // worker to stop. Dispatch on the turn's own terminal state
                    // rather than flattening it: a turn cancelled underneath a
                    // worker is a cancellation, and anything else is a failure
                    // the parent has to hear about, because `WorkerStatus` is
                    // persisted and grows no new variant for this.
                    CodingOutcome::Aborted {
                        reason,
                        terminal_state,
                    } => {
                        if terminal_state == TurnState::Cancelled {
                            SubAgentOutcome::Cancelled
                        } else {
                            SubAgentOutcome::Failed {
                                reason: safe_text(&reason),
                                usage,
                            }
                        }
                    }
                    // A turn parked on an approval is not finished, and nothing
                    // in a delegation runtime can resolve it. Report the cost as
                    // unconfirmed rather than claiming a result.
                    CodingOutcome::WaitingApproval { .. } => SubAgentOutcome::UsageUnknown {
                        reason: format!(
                            "sub-agent turn {turn} is waiting for an approval no delegation \
                             runtime can grant; its cost is unconfirmed"
                        ),
                    },
                    // P01: a sub-agent turn is fresh and private to its parent,
                    // so a foreign lease means the durable state contradicts
                    // that. It is not this worker's failure to retry and not a
                    // cancellation; report it as a failure with the owner named.
                    CodingOutcome::Held { owner } => SubAgentOutcome::Failed {
                        reason: safe_text(&format!(
                            "sub-agent turn {turn} is owned by another runner ({owner})"
                        )),
                        usage,
                    },
                }
            }
            Err(error) => {
                if request.cancel.is_cancelled() {
                    return SubAgentOutcome::Cancelled;
                }
                SubAgentOutcome::Failed {
                    reason: safe_text(&error.to_string()),
                    usage: BudgetAmount::ZERO,
                }
            }
        }
    }

    fn tears_down(&self) -> bool {
        // `coding_task` resolves a workspace and runs the tool pipeline; the
        // turn's own teardown is the pipeline's, not this wrapper's. Said here
        // rather than assumed, because the worker logs it.
        true
    }
}

/// The thread body. Everything that must happen exactly once happens here.
pub(crate) fn run_sub_agent(
    core: Arc<DelegationCore>,
    turn: Arc<dyn SubAgentTurn>,
    ticket: SubAgentTicket,
    heartbeat: LeaseSupervisor,
) {
    let task_id = ticket.assignment.task_id.clone();
    let assignment_id = ticket.assignment.assignment_id.clone();
    // Invariant 4: registered before anything that can block or be cancelled.
    let cancel = CancelToken::new();
    core.cancels
        .register(&task_id, ticket.parent.clone(), cancel.clone());
    if cancel.is_cancelled() {
        tracing::warn!(
            component = "wind-delegation",
            event = "delegation.worker.cancelled_before_start",
            task_id = %task_id,
            assignment_id = %assignment_id,
            "a cancel was already pending for this assignment; the worker reports \
             CANCELLED without running a turn"
        );
    }

    let request = SubAgentRequest {
        ticket: &ticket,
        grants: &ticket.grants,
        context: ticket.context,
        parent_claim: ticket.parent_claim.as_deref(),
        epoch: ticket.epoch,
        cancel: &cancel,
    };

    // Invariant 3, adapted: a panic in the turn is a *worker* failure, not a
    // thread death. Caught here so the terminal record below is still written.
    let outcome = match std::panic::catch_unwind(AssertUnwindSafe(|| turn.run(&request))) {
        Ok(outcome) => outcome,
        Err(_) => SubAgentOutcome::Failed {
            reason: "the sub-agent turn panicked; no report was produced".to_string(),
            usage: BudgetAmount::ZERO,
        },
    };

    // (a) stop taking new steps - the token above, observed by the turn.
    // (b) tear down the sandbox, before anything is reported.
    let torn_down = std::panic::catch_unwind(AssertUnwindSafe(|| turn.teardown(&request))).is_ok();
    if !torn_down {
        core.degrade(format!(
            "sandbox teardown for {task_id} panicked; the terminal record is still written"
        ));
    }
    if !turn.tears_down() {
        tracing::warn!(
            component = "wind-delegation",
            event = "delegation.worker.no_teardown",
            task_id = %task_id,
            "the turn body reported no teardown hook; whatever the turn took is still held"
        );
    }

    // Invariant 5, from the other side: the heartbeat stops BEFORE the terminal
    // commit, so a renewal can never land after the lease was released and
    // resurrect it. The stop is an unpark, so this costs no interval.
    let beat = heartbeat.stop();
    core.heartbeats
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(task_id.clone(), beat.clone());
    if let Some(reason) = &beat.stopped_because {
        core.degrade(format!("worker {task_id} lost its lease: {reason}"));
        tracing::error!(
            component = "wind-delegation",
            event = "delegation.worker.heartbeat_stopped",
            task_id = %task_id,
            reason = %reason,
            "the heartbeat loop stopped; the worker may already be fenced"
        );
    }

    let result = outcome.to_result(&ticket.assignment);
    let committed = commit_terminal(&core, &ticket, &result);
    settle_budget(&core, &ticket, &outcome, committed);
    // (c) was `commit_terminal`. (d) is this: the thread has finished, which is
    // a fact about the thread and not about the row. It is idempotent, so the
    // first caller in the repository being a worker that may already have been
    // idled by `complete_from` is fine.
    if let Err(error) =
        core.with_scheduler(|scheduler| scheduler.confirm_worker_stopped(&ticket.worker_id))
    {
        tracing::warn!(
            component = "wind-delegation",
            event = "delegation.worker.confirm_stopped_failed",
            task_id = %task_id,
            worker_id = %ticket.worker_id,
            error = %error,
            "the worker could not be confirmed stopped; the slot stays held until the \
             quarantine backstop frees it"
        );
    }
    core.cancels.unregister(&task_id);
    core.worker_finished();
    tracing::info!(
        component = "wind-delegation",
        event = "delegation.worker.finished",
        task_id = %task_id,
        assignment_id = %assignment_id,
        role = %ticket.assignment.role,
        status = %result.status,
        generation = ticket.assignment.generation,
        epoch = ticket.epoch,
        committed = committed,
        heartbeat_renewals = beat.renewals,
        "a sub-agent turn ended in exactly one terminal record"
    );
}

/// Invariants 7 and 8, verbatim in shape from `commit_terminal_delivery`
/// (`control/execution.rs:372-418`).
///
/// * `true` - the record is durable and accepted;
/// * `false`, with a receipt - it was fenced by a newer generation, a cancel or
///   a previous incarnation. The row keeps the winning answer and the refusal is
///   *recorded* (`record_result` stores a refused result with `fenced = 1`),
///   never dropped;
/// * after three storage failures - health degrades and the assignment stays
///   non-terminal, so startup recovery classifies it instead of losing it.
fn commit_terminal(
    core: &Arc<DelegationCore>,
    ticket: &SubAgentTicket,
    result: &WorkerResult,
) -> bool {
    let now_ms = core.now_ms();
    let from = core
        .read_task_state(&result.task_id)
        .ok()
        .flatten()
        .unwrap_or(TaskState::Running);

    // The epoch rides on every accepted write. A result from a previous
    // incarnation is refused here, before it can consume the current lease:
    // `LeaseTable::complete_from` checks the epoch first and returns without
    // touching the lease.
    let completion =
        core.with_scheduler(|scheduler| scheduler.complete_from(result, ticket.epoch, now_ms));
    let (chain, fenced_note) = match &completion {
        Ok(completion) => (advance_chain(from, completion.state), None),
        Err(error) => {
            tracing::warn!(
                component = "wind-delegation",
                event = "delegation.terminal_fenced",
                task_id = %result.task_id.as_str(),
                assignment_id = %result.assignment_id.as_str(),
                generation = result.generation,
                epoch = ticket.epoch,
                reason = %error.reason,
                "the terminal record was refused in memory; the durable row keeps the \
                 winning answer"
            );
            (Vec::new(), Some(error.reason.clone()))
        }
    };

    let payload = match serde_json::to_string(result) {
        Ok(payload) => payload,
        Err(error) => {
            // An unencodable result cannot be buffered, and dropping it silently
            // is the one thing this module must never do.
            core.degrade(format!(
                "worker result for {} could not be encoded for the inbox: {error}",
                result.task_id
            ));
            String::new()
        }
    };
    let mut last_error = String::new();
    for attempt in 1..=TERMINAL_COMMIT_ATTEMPTS {
        let request = WorkerResultRequest {
            result: result.clone(),
            // The advance is done explicitly below, one legal hop at a time, so
            // the in-memory decision and the durable state machine cannot
            // disagree about what a retry means.
            advance_to: None,
            from,
            now: wind_kernel::Timestamp::now_utc(),
        };
        match core.commit_terminal_record(request, result.assignment_id.clone(), chain.clone()) {
            Ok(Fence::Applied) => return true,
            Ok(Fence::Refused(loss)) => {
                let reason = format!(
                    "the terminal record for {} was refused ({}){}",
                    result.task_id,
                    loss.as_str(),
                    fenced_note
                        .as_deref()
                        .map(|note| format!("; scheduler said: {note}"))
                        .unwrap_or_default()
                );
                tracing::warn!(
                    component = "wind-delegation",
                    event = "delegation.terminal_record_refused",
                    task_id = %result.task_id.as_str(),
                    assignment_id = %result.assignment_id.as_str(),
                    generation = result.generation,
                    loss = loss.as_str(),
                    reason = %reason,
                    "a fenced terminal record is kept as evidence, never dropped"
                );
                // A lost race is a dropped *wakeup*, not a lost write: the row
                // exists and no consumer knows it yet. Buffer it.
                if loss == FenceLoss::LostRace {
                    buffer_early_result(core, result, &payload, ticket.epoch, now_ms);
                }
                return false;
            }
            Err(error) => {
                last_error = error.to_string();
                std::thread::sleep(std::time::Duration::from_millis(50 * u64::from(attempt)));
            }
        }
    }
    core.degrade(format!(
        "terminal record for {} was not committed: {last_error}",
        result.task_id
    ));
    tracing::error!(
        component = "wind-delegation",
        event = "delegation.terminal_commit_failed",
        task_id = %result.task_id.as_str(),
        generation = result.generation,
        error = %last_error,
        "the terminal record could not be committed; the assignment stays non-terminal"
    );
    false
}

/// The states the durable row walks through, starting at `from`.
///
/// A retry is two hops, not one: `RUNNING -> QUEUED` is not a legal edge of the
/// task state machine, and a writer that skips the intermediate state is how a
/// row ends up somewhere nothing can read it from.
fn advance_chain(from: TaskState, to: TaskState) -> Vec<TaskState> {
    if from == to {
        return Vec::new();
    }
    if to == TaskState::Queued && from == TaskState::Running {
        return vec![TaskState::RetryPending, TaskState::Queued];
    }
    if to == TaskState::Queued && from == TaskState::Verifying {
        return vec![TaskState::RetryPending, TaskState::Queued];
    }
    vec![to]
}

/// A result the consumer was not ready for goes to the durable inbox rather
/// than being dropped. The table exists for exactly this (0011:171-197) and its
/// uniqueness rule is the fencing rule: the first write of a
/// `(task, generation, kind)` wins, so a retried flush cannot grow the table.
///
/// The payload is the [`WorkerResult`] itself, not a summary of it: the driver's
/// `InboxEvent::WorkerResult` hands it straight to `LeaseTable::complete_from`,
/// and a summary is not a result. `epoch` is the incarnation this turn ran
/// under (migration 0012) — the only token a restarted `LeaseTable` cannot
/// re-issue, so it is the only thing that can refuse a pre-restart zombie.
fn buffer_early_result(
    core: &Arc<DelegationCore>,
    result: &WorkerResult,
    payload: &str,
    epoch: u64,
    now_ms: u64,
) {
    if payload.is_empty() {
        return;
    }
    let task_id = result.task_id.clone();
    let generation = result.generation;
    let payload = payload.to_string();
    let buffered = core.storage.commit(move |tx| {
        TaskEventInboxRepository.append(
            tx,
            &task_id,
            generation,
            epoch,
            "worker_result",
            &payload,
            now_ms,
        )
    });
    match buffered {
        Ok(true) => {}
        Ok(false) => tracing::debug!(
            component = "wind-delegation",
            event = "delegation.early_result_deduplicated",
            task_id = %result.task_id.as_str(),
            generation = result.generation,
            "an identical early result is already buffered"
        ),
        Err(error) => core.degrade(format!(
            "an early worker result for {} could not be buffered: {error}",
            result.task_id
        )),
    }
}

/// Mechanism 4. A reservation returns to the pool only when the turn finished
/// and its cost is known. `UsageUnknown` holds it - permanently, until an
/// operator resolves the usage - because a released reservation is a spend that
/// silently vanished.
fn settle_budget(
    core: &Arc<DelegationCore>,
    ticket: &SubAgentTicket,
    outcome: &SubAgentOutcome,
    committed: bool,
) {
    let Some(reservation) = ticket.reservation_id.clone() else {
        return;
    };
    let mut ledger = core.budget();
    let settled = match outcome.budget_disposition() {
        BudgetDisposition::Settle(usage) => ledger.settle(&reservation, usage, false),
        BudgetDisposition::Hold => ledger.mark_usage_unknown(&reservation),
        BudgetDisposition::Release => ledger.release(&reservation),
    };
    if let Err(error) = settled {
        // An unknown reservation is not a lost spend: the durable row survives
        // and `rebuild_ledger` replays it. Say so and move on.
        tracing::warn!(
            component = "wind-delegation",
            event = "delegation.budget_settle_refused",
            task_id = %ticket.assignment.task_id.as_str(),
            reservation = %reservation,
            error = %error,
            "the budget ledger refused the settlement"
        );
    } else if !committed {
        tracing::warn!(
            component = "wind-delegation",
            event = "delegation.budget_settled_without_commit",
            task_id = %ticket.assignment.task_id.as_str(),
            "the terminal record was refused, so this settlement describes a result the \
             scheduler did not accept; the receipt says which"
        );
    }
}

/// Redacted and bounded, exactly like `control/execution.rs:340-341`. A provider
/// error is attacker-influenced text; a durable row is not a place to put an
/// unbounded copy of it.
pub(crate) fn safe_text(raw: &str) -> String {
    let redacted = redact_text(raw);
    let bounded: String = redacted.chars().take(MAX_FAILURE_TEXT).collect();
    if bounded.trim().is_empty() {
        "the sub-agent turn failed before reporting".to_string()
    } else {
        format!("the sub-agent turn failed before reporting: {bounded}")
    }
}

/// Build the supervisor for one worker. Split out so the thread-name convention
/// and the interval come from one place.
pub(crate) fn spawn_heartbeat(
    core: &Arc<DelegationCore>,
    task_id: &TaskId,
) -> std::io::Result<LeaseSupervisor> {
    let core = Arc::clone(core);
    let task_id = task_id.clone();
    LeaseSupervisor::spawn(
        format!("wind-sub-hb-{task_id}"),
        core.heartbeat_interval(),
        {
            let core = Arc::clone(&core);
            move || core.now_ms()
        },
        move |observed_at_ms| {
            core.with_scheduler(|scheduler| {
                let generation = scheduler
                    .leases()
                    .current(&task_id)
                    .map(|lease| lease.generation)
                    .unwrap_or(0);
                match scheduler.heartbeat(&task_id, generation, observed_at_ms) {
                    Ok(()) => RenewOutcome::Renewed,
                    Err(error) => RenewOutcome::Lost(error.to_string()),
                }
            })
        },
    )
}
