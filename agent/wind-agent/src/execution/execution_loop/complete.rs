//! The completion decision: a coding turn becomes `COMPLETED` only after a
//! deterministic verification plan passes (G04-12).
//!
//! Split out of `execution_loop.rs` by behaviour branch. `step.rs` asks
//! "is the turn done?"; the answer and every branch of it are here, so a
//! reader auditing the G04-12 gate never has to walk the model/tool loop.

use super::*;

impl CodingLoop {
    /// P20.4/P20.5: the plan a completion attempt would run. An explicit plan
    /// always wins; otherwise, once effects were observed, the configured mode
    /// derives targeted checks from the changed files through the
    /// composition-root planner. An empty derivation is `None`, which keeps the
    /// pre-P20 failure path (never a silent pass).
    ///
    /// Shared with the G5.1 deadline probe on purpose: a probe that ran a
    /// *different* plan than the turn would have completed with would be
    /// answering a question nobody asked.
    pub(super) fn completion_plan(
        &self,
        session_id: &SessionId,
        turn_id: &TurnId,
        verification: Option<&VerificationRequest>,
        state: &RunState,
        tracker: &WorkingSetTracker,
    ) -> Option<VerificationRequest> {
        let derived = if verification.is_none() && state.effects_observed {
            let changed_paths: Vec<String> = tracker
                .working_set(state.effect_revision)
                .changed_files
                .iter()
                .map(|file| file.path.clone())
                .collect();
            resolve_verification(
                self.verification_mode,
                None,
                self.verification_targets.as_deref(),
                &changed_paths,
                session_id,
                turn_id,
            )
        } else {
            None
        };
        verification.cloned().or(derived)
    }

    /// Deterministic verification decides completion. A result is reused while
    /// no effectful action happened since it ran (P15.3 early completion): a
    /// passing result completes without re-executing the checks, a failing
    /// result goes straight to the repair round.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn try_complete(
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
        let request = self.completion_plan(session_id, turn_id, verification, state, tracker);

        if let (Some(verifier), Some(request)) = (self.verifier.as_ref(), request.as_ref()) {
            let cached = if self.policy.verification_cache {
                state.last_verification.clone().filter(|_| {
                    state.verification_revision == Some(state.effect_revision)
                        && state.verification_plan_id.as_deref()
                            == Some(request.verification_id.as_str())
                })
            } else {
                None
            };
            // A reused verdict means nothing changed in the workspace since it
            // ran. That distinction is what separates "the model tried again
            // and it still fails" (a repair round) from "the model is only
            // talking" (a stalled round).
            let reused = cached.is_some();
            let plan_id = request.verification_id.clone();
            let run = match cached {
                Some(result) => {
                    state.verification_cache_hits += 1;
                    Ok(result)
                }
                None => {
                    state.verification_runs += 1;
                    verifier.run(request, workspace, cancel).inspect(|result| {
                        state.last_verification = Some(result.clone());
                        state.verification_revision = Some(state.effect_revision);
                        state.verification_plan_id = Some(plan_id.clone());
                    })
                }
            };
            match run {
                Ok(result) => {
                    let verdict = verdict_of(&result);
                    // P19.3: failing verification is first-class working-set
                    // state and survives a restart; the detail is persisted
                    // with it. A run that proved nothing is still recorded —
                    // it is not a pass, so the working set must not treat the
                    // workspace as verified.
                    let detail = serde_json::to_string(&result.results).unwrap_or_default();
                    tracker.observe_verification(
                        verdict == VerificationVerdict::Pass,
                        &result.verification_id,
                        &detail,
                    );
                    self.persist_working_set(turn_id, tracker, state.effect_revision)?;
                    if verdict == VerificationVerdict::Pass {
                        self.finalize(turn_id, TurnState::Completed, None, correlation_id)?;
                        return Ok(Some(self.report(
                            turn_id,
                            CodingOutcome::Completed {
                                verification: Some(result),
                                tool_calls: state.tool_calls_used,
                                model_calls: state.model_calls,
                            },
                            state,
                            started,
                        )));
                    }
                    if verdict == VerificationVerdict::Inconclusive {
                        // A check that never ran proves nothing about the work.
                        // Reporting it as a failed check sends the model to
                        // repair something that may not be broken and, once the
                        // repair budget is gone, fails the turn with a reason
                        // that misdescribes what happened. Same repair
                        // accounting, honest reason.
                        let unrun = unexecuted_summary(&result);
                        if state.repairs >= self.budget.max_repair_rounds {
                            let reason = format!("verification could not run: {unrun}");
                            return self
                                .fail(turn_id, reason, correlation_id, state, started)
                                .map(Some);
                        }
                        state.repairs += 1;
                        self.runtime.append_instruction_message(
                            turn_id,
                            "user",
                            &format!(
                                "Verification could not run (repair round {}). Checks that did \
                                 not run: {unrun}. Nothing was proven to fail; make the check \
                                 runnable, then continue.",
                                state.repairs
                            ),
                        )?;
                        return Ok(None);
                    }
                    match failed_verdict(
                        reused,
                        state.repairs,
                        state.stalled_rounds,
                        self.budget.max_repair_rounds,
                    ) {
                        FailedVerdict::Stalled => {
                            state.stalled_rounds += 1;
                            self.runtime.append_instruction_message(
                                turn_id,
                                "user",
                                &stalled_verification_feedback(state.stalled_rounds),
                            )?;
                            return Ok(None);
                        }
                        FailedVerdict::NoRepairBudget => {
                            let reason =
                                "verification failed and repair budget exhausted".to_string();
                            return self
                                .fail(turn_id, reason, correlation_id, state, started)
                                .map(Some);
                        }
                        FailedVerdict::NoProgressBudget => {
                            let reason = format!(
                                "verification failed and the run made no progress after {} attempts",
                                state.stalled_rounds
                            );
                            return self
                                .fail(turn_id, reason, correlation_id, state, started)
                                .map(Some);
                        }
                        FailedVerdict::Repair => {}
                    }
                    state.repairs += 1;
                    state.stalled_rounds = 0;
                    self.runtime.append_instruction_message(
                        turn_id,
                        "user",
                        &format!(
                            "Verification failed (repair round {}). Evidence: {}",
                            state.repairs,
                            serde_json::to_string(&result.results).unwrap_or_default()
                        ),
                    )?;
                    return Ok(None);
                }
                Err(error) => {
                    if state.repairs >= self.budget.max_repair_rounds {
                        let reason = format!("verification could not run: {error}");
                        return self
                            .fail(turn_id, reason, correlation_id, state, started)
                            .map(Some);
                    }
                    state.repairs += 1;
                    // The model must see why the verification could not run;
                    // otherwise the repair round is blind and burns budget.
                    self.runtime.append_instruction_message(
                        turn_id,
                        "user",
                        &format!(
                            "Verification could not run (repair round {}). Error: {}. Fix the \
                             environment or command, then continue.",
                            state.repairs, error.message_safe
                        ),
                    )?;
                    return Ok(None);
                }
            }
        }
        if request.is_some() && self.verifier.is_none() {
            let reason = "verification plan provided but no verifier is configured".to_string();
            return self
                .fail(turn_id, reason, correlation_id, state, started)
                .map(Some);
        }
        if state.effects_observed {
            // G04-12: COMPLETED requires execution finished + verification
            // passed + evidence persisted. A task that touched files or
            // processes without a verification plan is FAILED, never
            // COMPLETED.
            let reason = "task performed side-effecting operations but no verification plan was \
                          provided; a coding task cannot be COMPLETED without deterministic \
                          verification"
                .to_string();
            return self
                .fail(turn_id, reason, correlation_id, state, started)
                .map(Some);
        }
        self.finalize(turn_id, TurnState::Completed, None, correlation_id)?;
        Ok(Some(self.report(
            turn_id,
            CodingOutcome::Completed {
                verification: None,
                tool_calls: state.tool_calls_used,
                model_calls: state.model_calls,
            },
            state,
            started,
        )))
    }
}

/// What a completed verification run means for the turn.
///
/// `Fail` and `Inconclusive` both mean "not a pass", so a caller that only asks
/// [`VerificationResult::is_pass`] cannot tell them apart. They are different
/// events: a failed check says something is wrong with the work, an
/// inconclusive one says nothing ran at all (denied, awaiting approval,
/// cancelled, unrunnable). Splitting them here keeps the repair-budget
/// accounting shared while the reason each turn gets stays honest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum VerificationVerdict {
    /// Every required check executed and passed: the turn may complete.
    Pass,
    /// A required check executed and failed: a repair round.
    Fail,
    /// A required check never executed: nothing was proven either way.
    Inconclusive,
}

/// Reduce a verification run to the loop's three decisions.
///
/// A `Passed` state whose required checks did not all execute is deliberately
/// `Fail`, not `Pass` and not `Inconclusive`: `is_pass` already refuses it, and
/// refusing it as a failure is the fail-closed reading of a verdict that
/// contradicts its own evidence.
pub(super) fn verdict_of(result: &VerificationResult) -> VerificationVerdict {
    if result.is_pass() {
        VerificationVerdict::Pass
    } else if result.state == VerificationState::Inconclusive {
        VerificationVerdict::Inconclusive
    } else {
        VerificationVerdict::Fail
    }
}

/// Name the checks that never ran, with the reason each one gave. Used as the
/// turn's failure reason and as the model's feedback, so an operator reading
/// "verification could not run" learns which check blocked it and why.
fn unexecuted_summary(result: &VerificationResult) -> String {
    let unrun: Vec<String> = result
        .results
        .iter()
        .filter(|check| !check.executed)
        .map(|check| format!("{} ({})", check.criterion_id, check.detail))
        .collect();
    if unrun.is_empty() {
        "no check produced an execution result".to_string()
    } else {
        unrun.join("; ")
    }
}
