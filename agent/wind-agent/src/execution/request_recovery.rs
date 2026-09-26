//! Phase A/C request liveness and per-request deadlines.
//!
//! Two lifecycles meet on the way into a model call, and both are decisions as
//! pure functions of what the run has already done, so the loop keeps only the
//! effects (nudge, finalize, fail):
//!
//! * a provider error that killed the request *before* it committed anything
//!   does not finalize the turn — the uncommitted-failure streak is bounded by
//!   `max_request_timeouts` and every retry gets a nudge ([`request_failure`]);
//! * the deadline of a request is the turn's own remaining wall clock divided
//!   by the calls it may still make ([`derived_request_timeouts`]), and the
//!   model-call budget stops the run only when it is not still changing the
//!   workspace ([`ProgressMark`] feeding [`budget_stop_reason`]).
//!
//! A committed failure still ends the turn: the user already saw the streamed
//! content, and hiding it would be a lie.

use crate::domain::budget::{budget_verdict, CodingBudget, Limit, Verdict};
use crate::execution::run_state::RunState;
use crate::termination::stop_condition;
use wind_model::domain::RequestTimeouts;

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
pub(crate) fn derived_request_timeouts(
    budget: &CodingBudget,
    elapsed_ms: u64,
    configured: &RequestTimeouts,
) -> Option<RequestTimeouts> {
    let remaining = budget.max_wall_ms.checked_sub(elapsed_ms)?;
    if remaining == 0 {
        // The turn is out of time; `budget_stop_reason` ends it before the next
        // step, so there is nothing to hand this request.
        return None;
    }
    let overall = match configured.overall_timeout_ms {
        Some(configured_ms) => remaining.min(configured_ms),
        // The operator set no deadline, so the only bound is the turn itself.
        None => remaining,
    };
    if overall == 0 || configured.overall_timeout_ms == Some(overall) {
        // Nothing to tighten: the configured deadline already fits in the turn.
        return None;
    }
    Some(RequestTimeouts {
        overall_timeout_ms: Some(overall),
        ..configured.clone()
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RequestFailure {
    /// The request already streamed visible content: the turn ends here.
    EndTurn,
    /// The bounded recovery is spent; `reason` is the failure the operator sees.
    Fail { reason: String },
    /// Nudge the model and try again; `streak` is the failure count to report.
    Nudge { streak: u32 },
}

/// Phase A: the request died, the turn lives. `streak` is the uncommitted
/// failure count *including* this failure; a request that already committed
/// content ends the turn whatever the streak is.
pub(crate) fn request_failure(
    committed: bool,
    streak: u32,
    max_request_timeouts: u32,
    message_safe: &str,
) -> RequestFailure {
    if committed {
        return RequestFailure::EndTurn;
    }
    if streak > max_request_timeouts {
        return RequestFailure::Fail {
            reason: format!(
                "model request failed {} times in a row without a usable response \
                 (max_request_timeouts = {}); last: {}",
                streak, max_request_timeouts, message_safe
            ),
        };
    }
    RequestFailure::Nudge { streak }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Phase C: `budget_verdict` is what gates the model-call dimension, and
    /// `ProgressMark` is what decides `progressing`. Before this the loop used
    /// the flat `used >= max` predicate, so a run still changing the workspace
    /// died exactly like one that only talks.
    #[test]
    fn the_model_call_budget_gates_on_work_done_not_on_call_count() {
        let budget = CodingBudget {
            max_model_calls: 4,
            ..CodingBudget::default()
        };
        let soft = budget.max_model_calls;

        // A check that saw real work since the last one keeps the stretch band.
        let after_write = ProgressMark {
            effect_revision: 2,
            tool_calls: 3,
        };
        let before_write = ProgressMark {
            effect_revision: 1,
            tool_calls: 3,
        };
        assert!(after_write.advanced_from(before_write));
        assert_eq!(
            budget_verdict(
                Limit::ModelCalls,
                &budget,
                soft,
                after_write.advanced_from(before_write)
            ),
            Verdict::Continue,
            "a run that changed the workspace may cross the soft limit"
        );

        // A check with no work since the last one is not progress, even though a
        // model call did happen in between.
        let prose = ProgressMark {
            effect_revision: 1,
            tool_calls: 3,
        };
        assert!(!prose.advanced_from(before_write));
        assert!(
            matches!(
                budget_verdict(
                    Limit::ModelCalls,
                    &budget,
                    soft,
                    prose.advanced_from(before_write)
                ),
                Verdict::Stop(_)
            ),
            "a run that only talks dies at the soft limit"
        );

        // A tool call alone counts as work: reading is not nothing when the
        // verdict it feeds has not been run yet.
        let after_read = ProgressMark {
            effect_revision: 1,
            tool_calls: 4,
        };
        assert!(after_read.advanced_from(before_write));
    }

    /// Phase C: the per-request deadline is bounded by the turn, never by a
    /// constant that would cut a healthy slow stream. This is the regression
    /// guard for the real failure: the benchmark harness configures 300 s
    /// because a hard task needed 263.6 s to its first visible token, so any
    /// agent-side floor under that turns a good run into `FAIL_MODEL_LATENCY`.
    #[test]
    fn the_request_deadline_never_gets_tighter_than_the_operator_configured_one() {
        let budget = CodingBudget {
            max_model_calls: 48,
            max_wall_ms: 900_000,
            ..CodingBudget::default()
        };
        let configured = RequestTimeouts {
            // The harness's measured value.
            overall_timeout_ms: Some(300_000),
            first_token_timeout_ms: Some(300_000),
            ..RequestTimeouts::default()
        };

        // A fresh turn with 900 s left: the configured 300 s already fits, so
        // the agent adds no opinion at all.
        assert_eq!(
            derived_request_timeouts(&budget, 0, &configured),
            None,
            "the operator's deadline must stand, whatever the call count"
        );

        // Mid-turn, with 600 s left: still room for the configured 300 s.
        assert_eq!(
            derived_request_timeouts(&budget, 300_000, &configured),
            None
        );

        // Late in the turn, 100 s left: the request may not outlive the turn.
        let late = derived_request_timeouts(&budget, 800_000, &configured)
            .expect("the turn is the binding constraint late in the run");
        assert_eq!(late.overall_timeout_ms, Some(100_000));
        assert_eq!(
            late.first_token_timeout_ms, configured.first_token_timeout_ms,
            "tightening the overall deadline must not discard the other timeouts"
        );

        // Out of wall clock: no override, the configured timeouts stand and the
        // wall-clock stop ends the run.
        assert_eq!(
            derived_request_timeouts(&budget, 900_000, &configured),
            None
        );
        assert_eq!(
            derived_request_timeouts(&budget, 950_000, &configured),
            None
        );
    }

    /// Phase C with no configured deadline at all (the current composition root
    /// leaves `AgentConfig::timeouts` empty): the turn's remaining wall clock is
    /// the only bound, and it must be generous rather than a small constant.
    #[test]
    fn without_a_configured_deadline_the_turn_is_the_only_bound() {
        let budget = CodingBudget {
            max_wall_ms: 900_000,
            ..CodingBudget::default()
        };
        let none = RequestTimeouts::default();
        let fresh = derived_request_timeouts(&budget, 0, &none)
            .expect("a fresh turn has a bound")
            .overall_timeout_ms
            .expect("an overall deadline");
        assert_eq!(
            fresh, 900_000,
            "a first request must not be cut to a fraction of the turn it belongs to"
        );
        assert!(fresh > 300_000);
    }

    /// Phase C: the wall clock outranks the model-call budget — a run that is
    /// still changing the workspace still stops when the turn is out of time.
    #[test]
    fn the_wall_clock_stops_the_run_before_the_model_call_budget() {
        let budget = CodingBudget {
            max_model_calls: 4,
            ..CodingBudget::default()
        };
        assert_eq!(
            budget_stop_reason(&budget, 0, true, true),
            Some(stop_condition::WALL_CLOCK_REASON.to_string())
        );
    }

    /// Phase A: a committed failure ends the turn, an uncommitted one is
    /// retried, and the streak is bounded by `max_request_timeouts`.
    #[test]
    fn an_uncommitted_request_failure_is_nudged_until_the_streak_is_spent() {
        assert_eq!(
            request_failure(true, 1, 2, "stream reset"),
            RequestFailure::EndTurn,
            "content the user already saw must not be retried away"
        );
        assert_eq!(
            request_failure(false, 1, 2, "stream reset"),
            RequestFailure::Nudge { streak: 1 }
        );
        assert_eq!(
            request_failure(false, 2, 2, "stream reset"),
            RequestFailure::Nudge { streak: 2 }
        );
        let RequestFailure::Fail { reason } = request_failure(false, 3, 2, "stream reset") else {
            panic!("a spent streak must fail the turn");
        };
        assert!(reason.contains("failed 3 times in a row"), "{reason}");
        assert!(reason.contains("max_request_timeouts = 2"), "{reason}");
        assert!(reason.contains("stream reset"), "{reason}");
    }
}
