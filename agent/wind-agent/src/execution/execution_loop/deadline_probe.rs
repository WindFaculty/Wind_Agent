//! G5.1/G5.2 — the bounded verification probe a turn runs once its wall
//! clock is gone, and the durable state that probe leaves behind.
//!
//! Split out of the loop on purpose. The `ai-navigation` contract caps the
//! context a reader is handed for one debugging case at 2000 LOC
//! (`tests/architecture/ai_navigation.rs:46`), and `execution_loop.rs` is on
//! the navigation path for "the model keeps calling the same tool". A deadline
//! probe is a different question, so leaving it there pushes that reader past
//! the budget for code they would never open.

use super::*;
use crate::domain::state::VerificationState;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

/// G5.1: the wall clock the deadline probe may occupy after the turn's own
/// budget is gone.
///
/// The probe runs *past* `max_wall_ms`, so this slice is extra time no
/// configured deadline accounts for and nothing downstream can bound. It has
/// to be fixed and small for that reason: a probe that is itself unbounded
/// turns "the turn ran out of time" into "the turn never ends", which is the
/// failure G5 exists to remove. 90 s fits the 120 s teardown margin the bench
/// adapter needs between the agent finishing and harbor killing the trial
/// (`docs/bench-remediation-plan.md`, G6.2), and is long enough for one
/// deterministic check to say something.
pub(super) const DEADLINE_PROBE_BUDGET_MS: u64 = 90_000;

/// How often the probe watchdog re-reads the two conditions that end it. Small
/// enough that a finished probe does not keep a thread parked, large enough
/// that polling is not a cost.
const PROBE_WATCHDOG_TICK: Duration = Duration::from_millis(25);

impl CodingLoop {
    /// G5.1: the turn is out of wall clock, and the workspace may already hold
    /// a finished result. Spend one bounded verification probe to find out
    /// which of the two it is, instead of reporting FAILED and throwing the
    /// evidence away.
    ///
    /// Returns the completed report when the probe proves the turn, and `None`
    /// in every other case — the caller then fails with the wall-clock reason,
    /// which stays the operator-visible reason either way.
    ///
    /// The probe runs once: every arm here leaves `execute`, so a turn can
    /// never spend the same wall clock twice. It also runs *outside* any
    /// storage transaction (G03 §49): `verifier.run` is a plain port call, and
    /// the loop holds no write transaction while it executes.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn probe_deadline(
        &self,
        turn_id: &TurnId,
        session_id: &SessionId,
        correlation_id: &CorrelationId,
        workspace: &dyn WorkspaceContext,
        cancel: &CancelToken,
        verification: Option<&VerificationRequest>,
        state: &mut RunState,
        tracker: &mut WorkingSetTracker,
        started: Instant,
    ) -> Result<Option<CodingReport>, AgentError> {
        // A cancelled turn is not a completed turn, whatever the workspace
        // holds. The loop checks cancellation before the budget, so this arm
        // only fires if the token moved underneath the probe decision.
        if cancel.is_cancelled() {
            return Ok(None);
        }
        let Some(verifier) = self.verifier.as_ref() else {
            tracing::warn!(
                component = "wind-agent",
                event = "verification.deadline_probe_inconclusive",
                turn_id = turn_id.as_str(),
                cause = "no verifier configured",
                "the turn ran out of wall clock; no probe could run"
            );
            return Ok(None);
        };
        let Some(request) = self.completion_plan(session_id, turn_id, verification, state, tracker)
        else {
            tracing::warn!(
                component = "wind-agent",
                event = "verification.deadline_probe_inconclusive",
                turn_id = turn_id.as_str(),
                cause = "no verification plan available",
                "the turn ran out of wall clock; no probe could run"
            );
            return Ok(None);
        };

        // The probe gets its own token so a hung check cannot outlive the turn,
        // and a watchdog so a hung check cannot outlive its budget either. The
        // caller's token is watched too: a turn cancelled mid-probe must not
        // sit out the remaining slice.
        let probe_cancel = CancelToken::new();
        let finished = Arc::new(AtomicBool::new(false));
        let watchdog = {
            let caller = cancel.clone();
            let probe = probe_cancel.clone();
            let finished = Arc::clone(&finished);
            let budget = self.deadline_probe_budget;
            thread::spawn(move || watch_deadline_probe(caller, probe, finished, budget))
        };

        // Deliberately not the P15.3 cache: a cached verdict is evidence about
        // an earlier moment, and the whole point of the probe is evidence about
        // the workspace as it stands at the deadline.
        let run = verifier.run(&request, workspace, &probe_cancel);
        finished.store(true, Ordering::Release);
        // The watchdog leaves within one tick of `finished`, so this is a short
        // park rather than a wait out of the budget.
        let _ = watchdog.join();

        let probe = classify_probe(match run {
            Ok(result) => Some(result),
            Err(error) => {
                // Never swallowed: the probe failing is not the turn failing,
                // but an operator still has to be able to see that no verdict
                // was available and why.
                tracing::warn!(
                    component = "wind-agent",
                    event = "verification.deadline_probe_inconclusive",
                    turn_id = turn_id.as_str(),
                    error = %error.message_safe,
                    "the turn ran out of wall clock; the probe could not run"
                );
                None
            }
        });

        // A verdict is working-set state like any other (P19.3), and the probe
        // counts as a verification run so a report can prove it happened.
        if let Some(result) = probe.result() {
            state.verification_runs += 1;
            let passed = result.is_pass();
            let detail = serde_json::to_string(&result.results).unwrap_or_default();
            tracker.observe_verification(passed, &result.verification_id, &detail);
            self.persist_working_set(turn_id, tracker, state.effect_revision)?;
        }
        tracing::info!(
            component = "wind-agent",
            event = "verification.deadline_probe_finished",
            turn_id = turn_id.as_str(),
            verification_state = probe.state().as_str(),
            "the deadline probe finished"
        );

        match probe {
            DeadlineProbe::Complete(result) => {
                // A turn cancelled while the probe was running is a cancelled
                // turn. `VerifierPort::run` is handed the probe's token, not the
                // caller's, and a verifier that ignored the cancellation would
                // otherwise hand back a passing verdict for a turn nobody is
                // waiting for any more.
                if cancel.is_cancelled() {
                    tracing::warn!(
                        component = "wind-agent",
                        event = "verification.deadline_probe_discarded",
                        turn_id = turn_id.as_str(),
                        "the turn was cancelled while the probe ran; the verdict is \
                         not a completion"
                    );
                    return Ok(None);
                }
                self.finalize(turn_id, TurnState::Completed, None, correlation_id)?;
                Ok(Some(self.report(
                    turn_id,
                    CodingOutcome::Completed {
                        verification: Some(result),
                        tool_calls: state.tool_calls_used,
                        model_calls: state.model_calls,
                    },
                    state,
                    started,
                )))
            }
            DeadlineProbe::Failed(_) | DeadlineProbe::Inconclusive => Ok(None),
        }
    }
}

/// G5.1/G5.2: what one deadline probe established about the turn.
///
/// The `Inconclusive` arm is [`VerificationState::Inconclusive`] — a variant
/// that already exists in the durable vocabulary. It is deliberately *not* a
/// new `UNVERIFIED`: `verification_runs.state` carries a CHECK constraint
/// (`migrations/sqlite/0004_tool_runtime.sql:113-114`) listing the five
/// allowed strings, so a sixth variant needs a migration to say what the
/// existing one already says.
enum DeadlineProbe {
    /// The plan passed at the deadline: the workspace already holds a complete
    /// result and the turn is genuinely finished.
    Complete(VerificationResult),
    /// The plan ran at the deadline and did not pass.
    Failed(VerificationResult),
    /// No verdict was possible — no verifier, no plan, or the verifier itself
    /// failed. The turn still fails for the wall clock, and this is what the
    /// durable verification state records.
    Inconclusive,
}

impl DeadlineProbe {
    /// The verdict the probe carries, when it got one.
    fn result(&self) -> Option<&VerificationResult> {
        match self {
            Self::Complete(result) | Self::Failed(result) => Some(result),
            Self::Inconclusive => None,
        }
    }

    /// G5.2: the durable state this probe leaves behind.
    fn state(&self) -> VerificationState {
        match self {
            Self::Complete(_) => VerificationState::Passed,
            Self::Failed(_) => VerificationState::Failed,
            Self::Inconclusive => VerificationState::Inconclusive,
        }
    }
}

/// The probe's decision, as a pure function of what the verifier handed back.
/// `None` is a verifier that returned no verdict at all, which is the only way
/// to reach [`DeadlineProbe::Inconclusive`].
fn classify_probe(result: Option<VerificationResult>) -> DeadlineProbe {
    match result {
        Some(result) if result.is_pass() => DeadlineProbe::Complete(result),
        Some(result) => DeadlineProbe::Failed(result),
        None => DeadlineProbe::Inconclusive,
    }
}

/// G5.1: the probe's own bound. The loop cannot wait on a verification that
/// never returns, and it must not wait out the full budget after the turn was
/// cancelled underneath it either, so both conditions end the probe through the
/// same token the verifier already watches.
fn watch_deadline_probe(
    caller: CancelToken,
    probe: CancelToken,
    finished: Arc<AtomicBool>,
    budget: Duration,
) {
    let deadline = Instant::now() + budget;
    while !finished.load(Ordering::Acquire) {
        if caller.is_cancelled() || Instant::now() >= deadline {
            probe.cancel();
            return;
        }
        thread::sleep(PROBE_WATCHDOG_TICK);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::verification::VerificationCheckResult;

    fn verdict(state: VerificationState, passed: bool) -> VerificationResult {
        VerificationResult {
            verification_id: "ver_probe".to_string(),
            state,
            results: vec![VerificationCheckResult {
                criterion_id: "tests".to_string(),
                required: true,
                passed,
                executed: true,
                detail: "fixture".to_string(),
                evidence: Vec::new(),
                artifact_refs: Vec::new(),
            }],
            started_at: wind_kernel::Timestamp::from_unix_seconds(0).expect("timestamp"),
            finished_at: wind_kernel::Timestamp::from_unix_seconds(1).expect("timestamp"),
        }
    }

    /// G5.2: a probe that got no verdict records the `INCONCLUSIVE` variant
    /// that already exists. `agent-optimization-plan.md` proposed a new
    /// `UNVERIFIED`, which the persisted `CHECK` constraint
    /// (`migrations/sqlite/0004_tool_runtime.sql:113-114`) does not allow — a
    /// sixth variant buys a migration and says nothing the fifth does not.
    #[test]
    fn a_probe_without_a_verdict_is_inconclusive_and_invents_no_new_state() {
        let names: Vec<&str> = VerificationState::ALL
            .iter()
            .map(|state| state.as_str())
            .collect();
        assert_eq!(
            names,
            vec!["NOT_STARTED", "RUNNING", "PASSED", "FAILED", "INCONCLUSIVE"],
            "G5.2: the durable verification vocabulary must not grow a variant \
             for the deadline probe"
        );
        assert_eq!(
            classify_probe(None).state(),
            VerificationState::Inconclusive
        );
    }

    /// The other two arms, and the one that must not be confused with a pass:
    /// a check that never executed leaves the run inconclusive, so it fails the
    /// turn rather than completing it.
    #[test]
    fn only_a_fully_executed_passing_probe_completes_the_turn() {
        assert!(matches!(
            classify_probe(Some(verdict(VerificationState::Passed, true))),
            DeadlineProbe::Complete(_)
        ));
        assert!(matches!(
            classify_probe(Some(verdict(VerificationState::Failed, false))),
            DeadlineProbe::Failed(_)
        ));
        assert!(matches!(
            classify_probe(Some(verdict(VerificationState::Inconclusive, false))),
            DeadlineProbe::Failed(_)
        ));
    }

    /// `is_pass` is stricter than the state string: a required check that never
    /// executed is not a pass even when the runner wrote `PASSED`. The probe
    /// decides completion, so it must not read the state alone.
    #[test]
    fn a_probe_that_never_executed_its_required_check_does_not_complete_the_turn() {
        let mut result = verdict(VerificationState::Passed, true);
        result.results[0].executed = false;
        assert!(matches!(
            classify_probe(Some(result)),
            DeadlineProbe::Failed(_)
        ));
    }

    /// The watchdog is the only thing that keeps a hung check from hanging the
    /// turn, and the only thing that stops the loop waiting out the full slice
    /// after the caller cancelled. Both conditions reach the same token.
    #[test]
    fn the_probe_watchdog_cancels_the_probe_when_its_budget_is_gone() {
        let probe = CancelToken::new();
        let finished = Arc::new(AtomicBool::new(false));
        watch_deadline_probe(
            CancelToken::new(),
            probe.clone(),
            Arc::clone(&finished),
            Duration::from_millis(0),
        );
        assert!(
            probe.is_cancelled(),
            "an exhausted budget must end the probe"
        );
    }

    #[test]
    fn the_probe_watchdog_leaves_a_finished_probe_alone() {
        let probe = CancelToken::new();
        let finished = Arc::new(AtomicBool::new(true));
        watch_deadline_probe(
            CancelToken::new(),
            probe.clone(),
            finished,
            Duration::from_secs(3_600),
        );
        assert!(
            !probe.is_cancelled(),
            "a probe that already returned must not be reported as cancelled"
        );
    }

    /// The other end of the watchdog's condition: a turn cancelled underneath
    /// the probe must end it long before the slice is spent.
    #[test]
    fn the_probe_watchdog_cancels_the_probe_when_the_caller_cancels() {
        let caller = CancelToken::new();
        let probe = CancelToken::new();
        let finished = Arc::new(AtomicBool::new(false));
        let canceller = caller.clone();
        let started = Instant::now();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(10));
            canceller.cancel();
        });
        watch_deadline_probe(caller, probe.clone(), finished, Duration::from_secs(3_600));
        assert!(
            probe.is_cancelled(),
            "the caller's cancellation must reach it"
        );
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the budget must not be what ended the probe: {:?}",
            started.elapsed()
        );
    }
}
