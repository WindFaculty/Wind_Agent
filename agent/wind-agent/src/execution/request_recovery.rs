//! Phase A/C request liveness and per-request deadlines.
//!
//! Two lifecycles meet on the way into a model call, and both are decisions as
//! pure functions of what the run has already done, so the loop keeps only the
//! effects (nudge, finalize, fail):
//!
//! * a provider error that killed the request *before* it committed anything
//!   does not finalize the turn — the uncommitted-failure streak is bounded by
//!   `max_request_timeouts` and every retry gets a nudge ([`request_failure`]);
//! * the deadline of a request is the smaller of the turn's remaining wall clock
//!   and the deadline the operator configured ([`derived_request_timeouts`]),
//!   and the model-call budget stops the run only when it is not still changing
//!   the workspace ([`ProgressMark`] feeding [`budget_stop_reason`]).
//!
//! A committed failure still ends the turn: the user already saw the streamed
//! content, and hiding it would be a lie.
//!
//! G3 adds the axis those two lifecycles were missing: *time*. A request that
//! died having occupied 362 s of a 780 s turn is not the same event as a
//! connection error that returned in 200 ms, and a count of failures cannot
//! tell them apart — the measured `a-mimo-10` turn lost 2 446 s of 6 989 s
//! (35.0 %) to requests that returned no answer, with every one of them
//! counting as a single uncommitted failure. So:
//!
//! * the deadline of the attempt *after* a failure decays from what the failed
//!   one actually burned, instead of repeating a number already proven too
//!   generous ([`derived_request_timeouts_after_failure`]);
//! * a failure carries what it cost and why ([`FailureCost`]), and the two
//!   causes get different consequences ([`request_failure_with_cost`]);
//! * the turn's dead request time is accounted per turn in
//!   [`crate::budget::BudgetLedger`] and vetoes the next request
//!   ([`DeadTimeVerdict`]).

use crate::budget::DeadTimeVerdict;
use crate::domain::budget::{budget_verdict, CodingBudget, Limit, Verdict};
use crate::execution::run_state::RunState;
use crate::termination::stop_condition;
use std::fmt;
use wind_model::domain::RequestTimeouts;

/// The wall clock one retry may occupy before its own failure counts as evidence
/// that the deadline is too generous.
///
/// ponytail: measured, not chosen. The harness already prices a dead request
/// with this figure — `recover_s += max(0.0, d - 60.0)`, "time a bound would
/// have handed back" (`benchmark_runs/harness/analyze_run.py:132`) — and the
/// G1+G3 acceptance gate is a median failed request of at most 60 s
/// (`docs/bench-remediation-plan.md:330`), measured at 78.9 s in process today.
///
/// The direction matters as much as the number. A failure that came back
/// *inside* the allowance is not evidence about latency: the provider did not
/// hold the request, it just did not answer, so shrinking the next deadline on
/// that evidence would repeat exactly the mistake documented on
/// [`derived_request_timeouts`].
pub(crate) const RETRY_ALLOWANCE_MS: u64 = 60_000;

/// The elapsed figure a failed request hands the next attempt, or `None` when
/// the failure is not evidence about latency.
const fn decay_evidence_ms(elapsed_ms: u64) -> Option<u64> {
    if elapsed_ms >= RETRY_ALLOWANCE_MS {
        Some(elapsed_ms)
    } else {
        None
    }
}

/// The decayed overall deadline for the next attempt, halved from what the last
/// one burned and never below [`RETRY_ALLOWANCE_MS`].
///
/// Halving rather than a fixed cut is what makes the sequence converge: a
/// request that died holding 362 s gets 181 s, one that dies holding 181 s
/// gets 90 s, and the next one gets the 60 s allowance. A fixed cut would let a
/// turn alternate between 362 s and 181 s indefinitely inside the same streak.
///
/// The acknowledged cost: a request that would have succeeded at 190 s after
/// one that failed at 362 s is now cut at 181 s. That is the trade G3 asks for
/// — the alternative is spending 362 s again to learn the same thing — and
/// [`request_failure_with_cost`] bounds the total with the turn's dead-time
/// ledger, which is the number that actually caps the downside.
const fn decayed_retry_ms(last_failure_elapsed_ms: Option<u64>) -> Option<u64> {
    match last_failure_elapsed_ms {
        Some(last) => match decay_evidence_ms(last) {
            Some(burned) => {
                let halved = burned / 2;
                Some(if halved < RETRY_ALLOWANCE_MS {
                    RETRY_ALLOWANCE_MS
                } else {
                    halved
                })
            }
            None => None,
        },
        None => None,
    }
}

/// The overall deadline the turn would give this request, before any failure
/// evidence: `min(turn wall clock left, configured overall)`. `None` when the
/// turn is out of time and there is nothing left to hand a request.
fn effective_overall_ms(
    budget: &CodingBudget,
    elapsed_ms: u64,
    configured: &RequestTimeouts,
) -> Option<u64> {
    let remaining = budget.max_wall_ms.checked_sub(elapsed_ms)?;
    if remaining == 0 {
        // The turn is out of time; `budget_stop_reason` ends it before the next
        // step, so there is nothing to hand this request.
        return None;
    }
    Some(match configured.overall_timeout_ms {
        Some(configured_ms) => remaining.min(configured_ms),
        // The operator set no deadline, so the only bound is the turn itself.
        None => remaining,
    })
}

/// G3.1: the per-request deadline for an attempt that follows a failed one.
///
/// `last_failure_elapsed_ms` is how long the previous request in this turn
/// burned before it died, and `None` when nothing has failed yet. The deadline
/// it produces is the *decayed* one, `min` the turn's own bound and half of
/// what the last request actually spent, floored at [`RETRY_ALLOWANCE_MS`].
///
/// The reason is arithmetic, not taste: with the harness's 300 s deadline, a
/// turn with 600 s left would otherwise hand the retry the same 300 s, and the
/// measured `a-mimo-10` run contains four requests that ran the full 362 s and
/// returned nothing. A deadline that has already been proven too generous is
/// not evidence to repeat it.
///
/// The no-evidence case is untouched on purpose. With `last_failure_elapsed_ms
/// = None` this is byte-for-byte the pre-G3 derivation, including the rule that
/// a first request keeps the operator's configured deadline.
///
/// Phase C: the per-request deadline may never outlive the turn that contains
/// it, and may never be tighter than the deadline the operator configured for
/// the provider instance.
///
/// The deadline is therefore `min(turn wall clock left, configured overall)`.
/// That is derived from the turn budget rather than hardcoded, which is what
/// Phase C asks for, and it is the *only* honest derivation available: dividing
/// the remaining wall clock by the remaining model-call allowance is not a
/// latency model, it is an artifact of the call ceiling, and it silently
/// collapses a long-horizon turn into unusable slices.
///
/// ponytail: measured evidence, not a guess. TTFT is 2.28 s on a trivial prompt
/// and 263.6 s on a hard task that then streamed to a good result. An earlier
/// version here divided the wall clock by the remaining calls and clamped the
/// result up to 60 s; on the default budget (15 min, 48 allowed calls) that
/// floor binds on every single request, so a healthy 264 s stream was cut at
/// 60 s and reported `FAIL_MODEL_LATENCY` — reproducing the exact failure this
/// phase exists to remove. Never add a floor below a measured latency; add the
/// per-request latency distribution to the harness and derive from that.
pub(crate) fn derived_request_timeouts_after_failure(
    budget: &CodingBudget,
    elapsed_ms: u64,
    configured: &RequestTimeouts,
    last_failure_elapsed_ms: Option<u64>,
) -> Option<RequestTimeouts> {
    let mut overall = effective_overall_ms(budget, elapsed_ms, configured)?;
    if overall == 0 {
        return None;
    }
    if let Some(decayed) = decayed_retry_ms(last_failure_elapsed_ms) {
        // The turn's own bound still wins: decaying a deadline must never
        // *extend* the turn's remaining wall clock.
        overall = overall.min(decayed);
    }
    if configured.overall_timeout_ms == Some(overall) {
        // Nothing to tighten: the resulting deadline already is the configured
        // one, so the agent adds no opinion.
        return None;
    }
    Some(RequestTimeouts {
        overall_timeout_ms: Some(overall),
        ..*configured
    })
}

/// Phase C: what the two-tier budget rule needs to know about "is this run
/// still going somewhere" — a snapshot of the counters that only move when the
/// run did real work. A model call on its own is not progress.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ProgressMark {
    effect_revision: u64,
    tool_calls: u32,
}

impl ProgressMark {
    pub(crate) fn of(state: &RunState) -> Self {
        Self {
            effect_revision: state.effect_revision,
            tool_calls: state.tool_calls_used,
        }
    }

    /// True when the run changed the workspace or executed a tool call since
    /// the previous mark.
    pub(crate) fn advanced_from(self, previous: Self) -> bool {
        self != previous
    }
}

/// The budget reason that ends the run before the next model step, or `None` to
/// keep going. Phase C: the model-call dimension runs through the two-tier
/// [`budget_verdict`], so a run that is still changing the workspace may cross
/// the soft limit and a run that only talks may not. The operator sees the
/// numbers, not a flat "budget exhausted".
pub(crate) fn budget_stop_reason(
    budget: &CodingBudget,
    model_calls: u32,
    wall_clock_exhausted: bool,
    progressing: bool,
) -> Option<String> {
    if wall_clock_exhausted {
        return Some(stop_condition::WALL_CLOCK_REASON.to_string());
    }
    match budget_verdict(Limit::ModelCalls, budget, model_calls, progressing) {
        Verdict::Stop(reason) => Some(reason.to_string()),
        Verdict::Continue => None,
    }
}

/// What one failed model request means for the turn.
///
/// Deliberately unchanged in shape by G3: the time axis travels beside it in
/// [`RequestRecovery`] rather than inside it, so the decision a caller already
/// matches on keeps matching while the loop is migrated to the costed call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RequestFailure {
    /// The request already streamed visible content: the turn ends here.
    EndTurn,
    /// The bounded recovery is spent; `reason` is the failure the operator sees.
    Fail { reason: String },
    /// Nudge the model and try again; `streak` is the failure count to report.
    Nudge { streak: u32 },
}

/// Why a request died. The two cases cost a turn differently, so collapsing
/// them into one failure count throws away the only evidence the turn has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureCause {
    /// The request occupied wall clock and died there: a first-token, idle or
    /// overall timeout, a stream that broke after it had been running, or a
    /// kind the taxonomy cannot rule out as fast. This is evidence about
    /// *latency* — the next attempt will occupy its deadline the same way.
    Deadline,
    /// The request provably never held a deadline: the connection did not
    /// establish, or the provider rejected it before streaming. Cheap in wall
    /// clock, and evidence about *reachability*, not about how long the model
    /// needs to think.
    Refused,
}

impl FailureCause {
    /// Map the taxonomy the repository already speaks.
    ///
    /// `error_kind` is what reaches the coding loop as
    /// `TurnOutcome::Failed::error_kind`, written from
    /// `ProviderErrorKind::as_str` (`execution/failure_commit.rs:51`).
    ///
    /// The provider-side kinds (`SERVICE_UNAVAILABLE`, `PROVIDER_INTERNAL`,
    /// `OVERLOADED`, `MALFORMED_RESPONSE`, `UNKNOWN`) are mapped to
    /// [`FailureCause::Deadline`] even though they look like refusals, because
    /// §3.1 of the plan records that twelve in-process failures carried
    /// `SERVICE_UNAVAILABLE` while having actually run out the 360 s deadline —
    /// `dispatch.rs` fabricated that kind after the budget rejection. Trusting
    /// it to mean "fast" would exempt exactly the failures G3 exists for.
    /// G4.1/G4.2 removes the fabrication; until then the fail-closed reading is
    /// the correct one, and the elapsed time is charged either way.
    ///
    /// An unrecognised kind maps to [`FailureCause::Deadline`] for the same
    /// reason: a smaller deadline spends less of the turn.
    pub fn from_error_kind(error_kind: &str) -> Self {
        match error_kind {
            "CONNECTION"
            | "AUTHENTICATION"
            | "PERMISSION"
            | "RATE_LIMIT"
            | "QUOTA"
            | "INVALID_REQUEST"
            | "CAPABILITY_UNSUPPORTED"
            | "CONTEXT_OVERFLOW"
            | "CANCELLED"
            | "MODEL_UNAVAILABLE"
            | "MODEL_NOT_FOUND"
            | "CONTENT_FILTERED"
            | "PROTOCOL_VIOLATION"
            | "MODEL_ACCESS_DENIED" => Self::Refused,
            _ => Self::Deadline,
        }
    }
}

impl fmt::Display for FailureCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Deadline => "the request held a deadline",
            Self::Refused => "the request was refused before it held a deadline",
        })
    }
}

/// What one dead request cost the turn, in the terms the turn can be charged
/// for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailureCost {
    /// How long this request held the turn before it failed.
    pub elapsed_ms: u64,
    /// The turn's dead request time including this failure — the figure
    /// [`crate::budget::BudgetLedger::charge_dead_time`] charges, repeated here
    /// so the caller passes one number and cannot charge one figure while the
    /// decision reasons about another.
    pub turn_waste_ms: u64,
    /// Why it failed.
    pub cause: FailureCause,
}

impl fmt::Display for FailureCost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "dead time burned in this turn: {} ms (last request: {} ms, {})",
            self.turn_waste_ms, self.elapsed_ms, self.cause
        )
    }
}

/// What the turn does about a failed request, and what the next one may spend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RequestRecovery {
    pub outcome: RequestFailure,
    /// The elapsed figure the next request's deadline decays from, or `None`
    /// when this failure is not evidence about latency and the next attempt
    /// keeps the operator's allowance. Hand this straight to
    /// [`derived_request_timeouts_after_failure`].
    pub decay_from_ms: Option<u64>,
}

/// G3.2: the request died, and the turn has to pay for it.
///
/// Three bounds, checked in this order, and the order is the rule:
///
/// 1. content the user already saw ends the turn, whatever it cost;
/// 2. the turn's dead-time allowance ([`DeadTimeVerdict`]) outranks the streak,
///    because a count cannot see that a turn has already spent 368 900 ms on
///    requests that returned nothing while `max_request_timeouts` says two;
/// 3. the streak is the historical bound and still applies on its own.
///
/// The cause changes the consequence for the *next* attempt rather than for
/// this one. A [`FailureCause::Refused`] request provably never held a
/// deadline, so it says nothing about how long the model needs and the retry
/// keeps the operator's allowance; a [`FailureCause::Deadline`] request burned
/// its allowance doing nothing, so `decay_from_ms` hands
/// [`derived_request_timeouts_after_failure`] the evidence to cut it. Both
/// still count against the streak — a provider that is simply unreachable
/// returns `CONNECTION` forever, and that must not become an unbounded loop.
pub(crate) fn request_failure_with_cost(
    committed: bool,
    streak: u32,
    max_request_timeouts: u32,
    cost: FailureCost,
    dead_time: DeadTimeVerdict,
    message_safe: &str,
) -> RequestRecovery {
    if committed {
        return RequestRecovery {
            outcome: RequestFailure::EndTurn,
            decay_from_ms: None,
        };
    }
    if let Some(veto) = dead_time.veto() {
        return RequestRecovery {
            outcome: RequestFailure::Fail {
                reason: format!(
                    "{veto} (max_request_timeouts = {max_request_timeouts} was not reached \
                     first); last: {message_safe}"
                ),
            },
            decay_from_ms: None,
        };
    }
    if streak > max_request_timeouts {
        // The count alone is what the operator used to get, and it is not
        // enough to act on: "failed 3 times" reads the same whether the three
        // attempts cost 0.6 s or 1 086 s. Report the dead time too, whenever the
        // caller measured it — the pre-G3 path passes zero and must not claim
        // a figure it never had.
        let burned = if cost.turn_waste_ms == 0 {
            String::new()
        } else {
            format!("; {cost} ")
        };
        return RequestRecovery {
            outcome: RequestFailure::Fail {
                reason: format!(
                    "model request failed {streak} times in a row without a usable response \
                     (max_request_timeouts = {max_request_timeouts}{burned}); last: {message_safe}"
                ),
            },
            decay_from_ms: None,
        };
    }
    RequestRecovery {
        outcome: RequestFailure::Nudge { streak },
        decay_from_ms: match cost.cause {
            FailureCause::Refused => None,
            FailureCause::Deadline => decay_evidence_ms(cost.elapsed_ms),
        },
    }
}

/// The pre-G3 view, kept only for the tests that pin the count-only bound: the
/// same rules with the time axis absent, which is what shipped before the loop
/// had a ledger to charge. Production passes a real cost and a real verdict —
/// see the call in `execution_loop.rs`. A test that wants the count-only
/// behaviour says so here rather than getting it by accident.
#[cfg(test)]
pub(crate) fn request_failure(
    committed: bool,
    streak: u32,
    max_request_timeouts: u32,
    message_safe: &str,
) -> RequestFailure {
    request_failure_with_cost(
        committed,
        streak,
        max_request_timeouts,
        FailureCost {
            elapsed_ms: 0,
            turn_waste_ms: 0,
            cause: FailureCause::Deadline,
        },
        DeadTimeVerdict::Proceed,
        message_safe,
    )
    .outcome
}

#[cfg(test)]
mod tests;
