//! Hard limits of one coding turn (G04 §10).
//!
//! A turn budget is two-tier. The *soft* limit ([`CodingBudget`]) is the point
//! where the run must either show progress or stop; the *ceiling*
//! ([`BUDGET_CEILING`]) is the point where it stops regardless. A run that has
//! done work since its last budget check may cross the soft limit and keep
//! going, so a long-horizon task is not killed by an arbitrary number while a
//! model that stopped making progress still dies at the configured limit.
//!
//! [`budget_verdict`] is the whole rule. It is pure: no clock, no I/O, so the
//! loop decides what "progressing" means and passes the flag in.
//!
//! ## Not to be confused with `crate::budget`
//!
//! This crate has two unrelated budgets and they live one directory apart:
//!
//! * **this module** — [`CodingBudget`]: "how many model calls, tool calls and
//!   repair rounds may ONE turn spend". Pure data, no I/O, no clock.
//! * [`crate::budget`] — [`BudgetLedger`](crate::budget::BudgetLedger): WA04
//!   delegation money, tracked per node of a parent-child tree across turns.
//!
//! `use crate::domain::budget::CodingBudget` next to
//! `use crate::budget::BudgetAmount` in one file is normal, not a bug.

/// Model/tool/repair/wall-clock budget for a single coding turn.
#[derive(Debug, Clone)]
pub struct CodingBudget {
    pub max_model_calls: u32,
    pub max_tool_calls: u32,
    pub max_repair_rounds: u32,
    pub max_wall_ms: u64,
    /// Phase A: consecutive provider failures (timeout, 5xx, rate limit — a
    /// timeout is only the observed case) that killed a request *before* it
    /// committed anything, after which the turn gives up instead of retrying
    /// forever. It is deliberately NOT `max_model_calls`: sharing that counter
    /// is exactly why a trial could reach 27 model calls and still die on the
    /// next request error.
    pub max_request_timeouts: u32,
}

impl Default for CodingBudget {
    fn default() -> Self {
        Self {
            max_model_calls: 12,
            max_tool_calls: 20,
            max_repair_rounds: 2,
            max_wall_ms: 15 * 60 * 1000,
            max_request_timeouts: 3,
        }
    }
}

/// How far a soft limit may be stretched for a run that still makes progress.
///
/// ponytail: 4x, a fixed multiplier. Terminal-Bench 2.1 killed 4/49 tasks at a
/// flat 60 model calls while the model was still going somewhere (median task
/// 388s, p95 1244s, max 2387s) — a hard call count cannot tell "auditing the
/// remaining NumPy 2 removals" from "repeating itself". 4x is the widest
/// stretch that keeps a hopeless run cheap: soft 12 -> 48 model calls, soft 20
/// -> 80 tool calls. Replace this multiplier with a measured percentile of
/// successful long turns (or a per-task ceiling) once the harness records
/// per-task progress; until then a constant is the only honest number, and it
/// bounds the cost of the runs that never converge.
pub const BUDGET_CEILING: u32 = 4;

/// The ceiling for a soft limit of `soft`.
///
/// Always finite and strictly above `soft`, so a run that keeps progressing
/// gets more room but can never reach `Continue` forever. A zero soft limit
/// still gets one call (stretching it would stop it before it started);
/// `u32::MAX` is its own ceiling, and no `u32` counter can pass it anyway.
pub const fn budget_ceiling(soft: u32) -> u32 {
    let stretched = soft.saturating_mul(BUDGET_CEILING);
    if stretched > soft {
        stretched
    } else {
        soft.saturating_add(1)
    }
}

/// A countable budget dimension. The caller checks one dimension per decision,
/// so the reason it gets back names the dimension that actually ran out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    ModelCalls,
    ToolCalls,
}

impl Limit {
    pub const ALL: [Self; 2] = [Self::ModelCalls, Self::ToolCalls];

    /// The soft limit, read from the budget the turn was configured with — a
    /// `tools.toml` override must not be ignored in favour of a constant here.
    pub const fn soft(self, budget: &CodingBudget) -> u32 {
        match self {
            Self::ModelCalls => budget.max_model_calls,
            Self::ToolCalls => budget.max_tool_calls,
        }
    }

    /// The hard ceiling for this dimension, [`budget_ceiling`] applied to its
    /// soft limit.
    pub const fn ceiling(self, budget: &CodingBudget) -> u32 {
        budget_ceiling(Self::soft(self, budget))
    }

    /// The label the stop reason is written in, so one turn never reports two
    /// dialects for the same dimension.
    pub const fn label(self) -> &'static str {
        match self {
            Self::ModelCalls => "model call",
            Self::ToolCalls => "tool call",
        }
    }
}

/// Which of the two stops a [`Verdict::Stop`] was, because the operator reads
/// the reason and needs to tell a runaway model from a legitimate long task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopCause {
    /// Inside the stretch band, but the run has done no work since the last
    /// check. Stretching for a loop only buys a bigger loop.
    Looping,
    /// The hard ceiling. Progress no longer buys anything; this run was going
    /// somewhere and simply ran out of road.
    Ceiling,
}

/// A terminal budget reason, carrying the numbers that explain it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StopReason {
    pub cause: StopCause,
    pub limit: Limit,
    pub soft: u32,
    pub ceiling: u32,
    pub used: u32,
}

impl std::fmt::Display for StopReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let label = self.limit.label();
        match self.cause {
            StopCause::Looping => write!(
                f,
                "{label} budget exhausted without progress at {}/{} (ceiling {})",
                self.used, self.soft, self.ceiling
            ),
            StopCause::Ceiling => write!(
                f,
                "{label} budget ceiling reached at {}/{} (soft limit {})",
                self.used, self.ceiling, self.soft
            ),
        }
    }
}

/// Whether the turn may take another step on `limit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Continue,
    Stop(StopReason),
}

/// The two-tier budget rule, as a pure function of the counts.
///
/// * `used < soft`: [`Verdict::Continue`], progress is irrelevant — a run below
///   its soft limit is not out of budget yet.
/// * `soft <= used < ceiling`: [`Verdict::Continue`] only while `progressing`,
///   otherwise a [`StopCause::Looping`] stop.
/// * `used >= ceiling`: always a [`StopCause::Ceiling`] stop.
///
/// The ceiling is tested first so a still-progressing run stops *as* the
/// ceiling, not one call later. `used` is the same count the loop keeps, so
/// `used >= soft` is the first stopping point and both call sites (the model
/// step and the tool step) agree on the boundary.
pub fn budget_verdict(
    limit: Limit,
    budget: &CodingBudget,
    used: u32,
    progressing: bool,
) -> Verdict {
    let soft = limit.soft(budget);
    let ceiling = limit.ceiling(budget);
    let stop = |cause| {
        Verdict::Stop(StopReason {
            cause,
            limit,
            soft,
            ceiling,
            used,
        })
    };
    if used < soft {
        Verdict::Continue
    } else if used >= ceiling {
        stop(StopCause::Ceiling)
    } else if progressing {
        Verdict::Continue
    } else {
        stop(StopCause::Looping)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUDGET: CodingBudget = CodingBudget {
        max_model_calls: 12,
        max_tool_calls: 20,
        max_repair_rounds: 2,
        max_wall_ms: 15 * 60 * 1000,
        max_request_timeouts: 3,
    };

    fn reason(verdict: Verdict) -> String {
        match verdict {
            Verdict::Stop(reason) => reason.to_string(),
            Verdict::Continue => panic!("expected a stop, got Continue"),
        }
    }

    #[test]
    fn under_the_soft_limit_progress_does_not_matter() {
        for progressing in [true, false] {
            assert_eq!(
                budget_verdict(
                    Limit::ModelCalls,
                    &BUDGET,
                    BUDGET.max_model_calls - 1,
                    progressing
                ),
                Verdict::Continue
            );
        }
    }

    #[test]
    fn inside_the_stretch_band_only_progress_buys_more_calls() {
        let soft = Limit::ModelCalls.soft(&BUDGET);
        let inside = soft + 1;
        assert_eq!(
            budget_verdict(Limit::ModelCalls, &BUDGET, inside, true),
            Verdict::Continue
        );
        let stopped = budget_verdict(Limit::ModelCalls, &BUDGET, inside, false);
        assert_eq!(
            reason(stopped),
            format!(
                "model call budget exhausted without progress at {inside}/{soft} (ceiling {})",
                Limit::ModelCalls.ceiling(&BUDGET)
            )
        );
    }

    #[test]
    fn a_looping_run_dies_at_the_soft_limit_even_on_its_first_step_over() {
        let soft = Limit::ToolCalls.soft(&BUDGET);
        let stopped = budget_verdict(Limit::ToolCalls, &BUDGET, soft, false);
        assert_eq!(
            reason(stopped),
            format!(
                "tool call budget exhausted without progress at {soft}/{soft} (ceiling {})",
                Limit::ToolCalls.ceiling(&BUDGET)
            ),
            "a run that has done no work must not get the stretch band"
        );
    }

    #[test]
    fn the_ceiling_stops_a_run_that_is_still_progressing() {
        let ceiling = Limit::ModelCalls.ceiling(&BUDGET);
        let stopped = budget_verdict(Limit::ModelCalls, &BUDGET, ceiling, true);
        assert_eq!(
            reason(stopped),
            format!(
                "model call budget ceiling reached at {ceiling}/{ceiling} (soft limit {})",
                Limit::ModelCalls.soft(&BUDGET)
            ),
            "the ceiling reason must not read like the looping one"
        );
        assert_ne!(
            reason(stopped),
            reason(budget_verdict(
                Limit::ModelCalls,
                &BUDGET,
                ceiling - 1,
                false
            )),
            "an operator must be able to tell the two stops apart"
        );
    }

    #[test]
    fn a_run_past_the_ceiling_is_stopped_even_when_progressing() {
        let ceiling = Limit::ModelCalls.ceiling(&BUDGET);
        for used in [ceiling, ceiling + 1, ceiling * 2] {
            match budget_verdict(Limit::ModelCalls, &BUDGET, used, true) {
                Verdict::Stop(reason) => assert_eq!(reason.cause, StopCause::Ceiling),
                Verdict::Continue => panic!("{used} is past the ceiling"),
            }
        }
    }

    #[test]
    fn the_ceiling_is_finite_and_above_the_soft_limit() {
        for limit in Limit::ALL {
            let soft = limit.soft(&BUDGET);
            let ceiling = limit.ceiling(&BUDGET);
            assert!(
                ceiling > soft,
                "{} ceiling {ceiling} must exceed {soft}",
                limit.label()
            );
        }
        // Even a degenerate soft limit gets a band it can cross once.
        assert_eq!(budget_ceiling(0), 1);
        assert_eq!(budget_ceiling(u32::MAX), u32::MAX);
        assert_eq!(budget_ceiling(1), BUDGET_CEILING);
    }

    #[test]
    fn the_soft_limit_comes_from_the_configured_budget() {
        let configured = CodingBudget {
            max_model_calls: 60,
            ..BUDGET
        };
        assert_eq!(Limit::ModelCalls.soft(&configured), 60);
        assert_eq!(Limit::ModelCalls.ceiling(&configured), 240);
        // The reported failure that motivated the ceiling, and the fix.
        assert_eq!(
            budget_verdict(Limit::ModelCalls, &configured, 60, true),
            Verdict::Continue,
            "a run still working at 60 calls must not be stopped by the limit alone"
        );
        assert_eq!(
            budget_verdict(Limit::ModelCalls, &configured, 60, false),
            Verdict::Stop(StopReason {
                cause: StopCause::Looping,
                limit: Limit::ModelCalls,
                soft: 60,
                ceiling: 240,
                used: 60,
            })
        );
    }
}
