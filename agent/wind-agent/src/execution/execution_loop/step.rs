//! One iteration of the coding loop: the `loop { ... }` body that calls the
//! model, decides whether the response is usable, runs the tool batch and
//! applies the request-recovery decision.
//!
//! Split out of `execution_loop.rs` by behaviour branch, not by arbitrary cut.
//! Everything that decides *whether the turn is finished* lives in
//! `complete.rs`; everything that decides *what the turn does next* lives here.

use super::*;

impl CodingLoop {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn execute(
        &self,
        turn_id: &TurnId,
        session_id: &SessionId,
        workspace: &dyn WorkspaceContext,
        correlation_id: &CorrelationId,
        consumer: &mut dyn ModelStreamConsumer,
        cancel: &CancelToken,
        verification: Option<&VerificationRequest>,
    ) -> Result<CodingReport, AgentError> {
        let started = Instant::now();
        // P01: one lease owner per run. Every model step of this run claims
        // (or renews) the same durable turn lease, so a second runner of the
        // same turn is refused at its first step instead of running the turn
        // beside this one.
        let lease_owner = self.runtime.new_runner_id();
        let schemas = self.dispatch.tool_schemas();
        // P21.2: the anti-hallucination gate plans against the task the turn
        // was opened with. An unreadable task text disables the gate rather
        // than failing the turn: the transport errors below report the real
        // problem.
        let task_text = self.runtime.turn_task_text(turn_id).unwrap_or_default();
        // The coding instruction is part of the conversation the model sees,
        // but it is runtime-owned: insert it once per turn (a resume must not
        // duplicate it).
        if let Some(instruction) = &self.coding_instruction {
            if !instruction.trim().is_empty() {
                self.runtime
                    .ensure_instruction_message(turn_id, "user", instruction.trim())?;
            }
        }
        let mut state = RunState::default();
        let mut last_progress = ProgressMark::default();
        // G3.3: the turn's dead-time account. A request that produced nothing
        // still burned wall clock, and the count-only bound (`max_request_timeouts`)
        // cannot see that: three failures at 0.6 s each and three at 360 s each
        // are the same streak. The ledger charges the elapsed figure and hands
        // back a verdict the loop honours, so a turn cannot spend its whole
        // budget on requests that returned nothing.
        //
        // The allowance is not chosen here: `BudgetAccount::new` derives it as
        // `DEAD_TIME_SHARE` of the turn's own wall clock, so it moves with the
        // budget instead of being a second constant to keep in sync.
        //
        // The account is keyed by the turn's own id with the task prefix, so a
        // dead-time figure read back out of the ledger is traceable to the turn
        // that burned it. An id the kernel rejects leaves the count-only bound
        // in place — the pre-G3 behaviour — rather than failing the turn over
        // an accounting detail.
        let mut dead_time = turn_id
            .as_str()
            .strip_prefix(TurnId::PREFIX)
            .and_then(|body| TaskId::new(format!("{}{body}", TaskId::PREFIX)).ok())
            .map(|task| {
                let mut ledger = BudgetLedger::new();
                ledger.register(
                    task.clone(),
                    BudgetAmount::new(
                        self.budget.max_model_calls,
                        self.budget.max_tool_calls,
                        self.budget.max_wall_ms,
                    ),
                );
                (task, ledger)
            });
        if dead_time.is_none() {
            tracing::warn!(
                component = "wind-agent",
                event = "budget.dead_time_unavailable",
                turn_id = turn_id.as_str(),
                "dead request time will not be charged; the count-only bound applies"
            );
        }
        // G3.1: the elapsed a dead request hands the next attempt, so its
        // deadline decays from what the last one actually burned instead of
        // repeating a number already proven too generous.
        let mut last_failure_elapsed_ms: Option<u64> = None;
        let mut duplicates = DuplicatePolicy::new(
            self.policy.duplicate_suppression,
            self.policy.duplicate_window,
        );
        let mut detector =
            LoopDetector::new(self.policy.loop_window, self.policy.loop_repeat_threshold);
        let mut tracker = WorkingSetTracker::new(self.policy.working_set, WORKING_SET_LIMIT);
        // P19.3: a suspended turn resumes from its stored working set. A store
        // that cannot be read is reported and the turn continues with a fresh
        // working set rather than silently pretending the state is current.
        if let Some(store) = &self.working_set_store {
            match store.load(turn_id) {
                Ok(Some(restored)) => tracker.restore(&restored),
                Ok(None) => {}
                Err(error) => tracing::warn!(
                    component = "wind-agent",
                    event = "working_set.load_failed",
                    turn_id = turn_id.as_str(),
                    error = %error.message_safe,
                    "working set could not be loaded; continuing fresh"
                ),
            }
        }

        loop {
            if cancel.is_cancelled() {
                self.finalize(
                    turn_id,
                    TurnState::Cancelled,
                    Some("cancelled"),
                    correlation_id,
                )?;
                return Ok(self.report(turn_id, CodingOutcome::Cancelled, &state, started));
            }
            // Phase C: the wall clock and the two-tier model-call budget are
            // one decision; the effect of a stop is the run's own `fail`.
            let out_of_time = timeout::wall_clock_exhausted(started, self.budget.max_wall_ms);
            if let Some(reason) = budget_stop_reason(
                &self.budget,
                state.model_calls,
                out_of_time,
                ProgressMark::of(&state).advanced_from(last_progress),
            ) {
                // G5.1: running out of wall clock says the turn has no time
                // left, not that the work already in the workspace is wrong. A
                // turn that was one tool call short of a green check failed
                // with that evidence thrown away, so one bounded probe runs
                // first. Every other outcome — no plan, a failing check, a
                // check that could not run — keeps the wall-clock reason the
                // operator has always seen.
                if out_of_time {
                    let probe = self.probe_deadline(
                        turn_id,
                        session_id,
                        correlation_id,
                        workspace,
                        cancel,
                        verification,
                        &mut state,
                        &mut tracker,
                        started,
                    )?;
                    if let Some(report) = probe {
                        return Ok(report);
                    }
                }
                return self.fail(turn_id, reason, correlation_id, &state, started);
            }
            last_progress = ProgressMark::of(&state);
            // P16.6/P19.4: the tool state reaches the model through the
            // task-scoped working set and its Context Pack; the legacy P15
            // digest injection is gone. P21.1 makes the phase dynamic so the
            // level mix follows what the run has already done (P18.7).
            let step_state = ContextStepState {
                working_set: tracker.working_set(state.effect_revision),
                evidence: Vec::new(),
                phase: Some(next_phase(&state)),
            };

            // Phase C: the deadline of this request comes from the turn's own
            // remaining budget, not from a configured constant.
            let step = match self.runtime.run_turn_step_with_context(
                turn_id,
                correlation_id,
                consumer,
                cancel,
                &schemas,
                true,
                &step_state,
                derived_request_timeouts_after_failure(
                    &self.budget,
                    started.elapsed().as_millis() as u64,
                    &self.runtime.config().timeouts,
                    last_failure_elapsed_ms,
                ),
                &lease_owner,
            ) {
                Ok(step) => step,
                // P01: another runner owns this turn. Stop without finalize,
                // without charging dead time and without a nudge: none of those
                // are about this run, and the turn belongs to the other runner.
                Err(AgentError::TurnLeased { owner, .. }) => {
                    tracing::warn!(
                        component = "wind-agent",
                        event = "turn.lease_refused",
                        turn_id = turn_id.as_str(),
                        owner = %owner,
                        "another runner holds this turn; this run stops without touching it"
                    );
                    return Ok(self.report(
                        turn_id,
                        CodingOutcome::Held { owner },
                        &state,
                        started,
                    ));
                }
                Err(error) => return Err(error),
            };
            state.model_calls += 1;
            state.context_tokens = state
                .context_tokens
                .saturating_add(step.estimated_input_tokens);

            match step.outcome {
                TurnOutcome::Completed {
                    request_id, output, ..
                } => {
                    // Phase A: any completed response proves the provider is
                    // serving again, so the uncommitted-failure streak clears —
                    // exactly like `unusable_rounds` clears on a usable answer.
                    state.request_failures = 0;
                    let calls = self.runtime.tool_calls_for_request(&request_id)?;
                    if calls.is_empty() {
                        detector.observe_step(match output {
                            CompletionOutput::Empty
                            | CompletionOutput::ReasoningOnly
                            | CompletionOutput::Truncated => StepSignature::Unusable,
                            _ => StepSignature::FinalText,
                        });
                        // No tool call: decide whether the response is even
                        // usable as a final answer. Empty, reasoning-only and
                        // truncated responses are not answers (I15); the model
                        // gets bounded, specific feedback instead of a
                        // premature verification attempt.
                        match output {
                            CompletionOutput::Empty
                            | CompletionOutput::ReasoningOnly
                            | CompletionOutput::Truncated => {
                                state.unusable_rounds += 1;
                                if state.unusable_rounds > MAX_UNUSABLE_ROUNDS {
                                    let reason = format!(
                                        "model produced no usable output after {} \
                                         attempts (last: {})",
                                        state.unusable_rounds,
                                        output.as_str()
                                    );
                                    return self.fail(
                                        turn_id,
                                        reason,
                                        correlation_id,
                                        &state,
                                        started,
                                    );
                                }
                                self.runtime.append_instruction_message(
                                    turn_id,
                                    "user",
                                    &unusable_output_feedback(output, state.unusable_rounds),
                                )?;
                                continue;
                            }
                            CompletionOutput::Filtered => {
                                let reason =
                                    "provider blocked the model response with a content filter"
                                        .to_string();
                                return self.fail(turn_id, reason, correlation_id, &state, started);
                            }
                            CompletionOutput::Text | CompletionOutput::ToolCalls => {}
                        }
                        state.unusable_rounds = 0;
                        if let Some(report) = self.try_complete(
                            turn_id,
                            session_id,
                            correlation_id,
                            workspace,
                            cancel,
                            verification,
                            &mut state,
                            &mut tracker,
                            started,
                        )? {
                            return Ok(report);
                        }
                        continue;
                    }

                    // P15.2: the detector only observes steps that propose
                    // tool calls; unusable/final text are handled above.
                    let fingerprints: Vec<ToolCallFingerprint> = calls
                        .iter()
                        .map(|row| {
                            ToolCallFingerprint::from_json(&row.tool_name, &row.arguments_json)
                        })
                        .collect();
                    if let Some(signal) =
                        detector.observe_step(StepSignature::ToolCalls(fingerprints))
                    {
                        state.loop_signals += 1;
                        if state.loop_nudges >= self.policy.max_loop_nudges {
                            let reason = signal.reason();
                            return self.fail(turn_id, reason, correlation_id, &state, started);
                        }
                        state.loop_nudges += 1;
                        self.runtime.append_instruction_message(
                            turn_id,
                            "user",
                            &loop_nudge(&signal),
                        )?;
                    }

                    // Execute the batch sequentially. Every call, including a
                    // denied or failed one, counts against the budget.
                    let mut batch = ToolBatchState {
                        tool_calls_used: state.tool_calls_used,
                        last_progress_tool_call: state.last_progress_tool_call,
                        tool_budget_progress_mark: state.tool_budget_progress_mark,
                        effects_observed: state.effects_observed,
                        duplicate_calls: state.duplicate_calls,
                        effect_revision: state.effect_revision,
                        mutations: state.mutations,
                        blocked_mutations: state.blocked_mutations,
                        stale_evidence_blocks: state.stale_evidence_blocks,
                    };
                    let exit = execute_tool_batch(
                        self.runtime.as_ref(),
                        self.dispatch.as_ref(),
                        &ToolBatchRequest {
                            turn_id,
                            session_id,
                            workspace,
                            cancel,
                            calls: &calls,
                            budget: &self.budget,
                            task: &task_text,
                            phase: next_phase(&state),
                            failure: state.repairs > 0,
                            mutation_gate: self.mutation_gate.as_deref(),
                        },
                        &mut batch,
                        &mut duplicates,
                        &mut tracker,
                    )?;
                    state.tool_calls_used = batch.tool_calls_used;
                    state.last_progress_tool_call = batch.last_progress_tool_call;
                    state.tool_budget_progress_mark = batch.tool_budget_progress_mark;
                    state.effects_observed = batch.effects_observed;
                    state.duplicate_calls = batch.duplicate_calls;
                    state.effect_revision = batch.effect_revision;
                    state.mutations = batch.mutations;
                    state.blocked_mutations = batch.blocked_mutations;
                    state.stale_evidence_blocks = batch.stale_evidence_blocks;
                    // P19.3: persist the working set right after the tool batch
                    // so a restart never loses an observation or a hash.
                    self.persist_working_set(turn_id, &tracker, state.effect_revision)?;
                    match exit {
                        None => {}
                        Some(ToolBatchExit::WaitingApproval {
                            operation_id,
                            approval_id,
                        }) => {
                            self.runtime.set_turn_phase(
                                turn_id,
                                TurnPhase::WaitingApproval,
                                correlation_id,
                            )?;
                            return Ok(self.report(
                                turn_id,
                                CodingOutcome::WaitingApproval {
                                    operation_id,
                                    approval_id,
                                },
                                &state,
                                started,
                            ));
                        }
                        Some(ToolBatchExit::Cancelled) => {
                            self.finalize(
                                turn_id,
                                TurnState::Cancelled,
                                Some("cancelled"),
                                correlation_id,
                            )?;
                            return Ok(self.report(
                                turn_id,
                                CodingOutcome::Cancelled,
                                &state,
                                started,
                            ));
                        }
                        Some(ToolBatchExit::BudgetExhausted { reason }) => {
                            return self.fail(turn_id, reason, correlation_id, &state, started);
                        }
                    }
                }
                TurnOutcome::Cancelled { .. } => {
                    return Ok(self.report(turn_id, CodingOutcome::Cancelled, &state, started));
                }
                TurnOutcome::Aborted { terminal_state, .. } => {
                    // P2.4: the turn is already terminal and the answer was not
                    // written. Return without `finalize` — the turn holds a
                    // terminal state already, and writing a second one over it
                    // is precisely the race P2.3 exists to refuse.
                    //
                    // Also without charging dead time, nudging the model, or
                    // retrying: every one of those is the recovery machinery for
                    // a *request* that died, and here the request succeeded. It
                    // is the turn that left. A retry would re-issue a model call
                    // whose output has nowhere to land.
                    return Ok(self.report(
                        turn_id,
                        CodingOutcome::Aborted {
                            reason: format!(
                                "the turn reached {state} before this answer could be recorded",
                                state = terminal_state.as_str(),
                            ),
                            terminal_state,
                        },
                        &state,
                        started,
                    ));
                }
                TurnOutcome::Failed {
                    error_kind,
                    message_safe,
                    committed,
                    elapsed_ms,
                    ..
                } => {
                    // Phase A: the request died, the turn lives. A request that
                    // already streamed visible content must still end the turn:
                    // the user saw it, so hiding it and pretending nothing
                    // happened would be a lie.
                    let streak = state.request_failures + 1;
                    // G3.3: charge what this request actually cost the turn
                    // before deciding anything, so the decision runs on the
                    // real figure rather than on a count that cannot see it.
                    // A charge on an unregistered task is an error rather than a
                    // free pass; the turn registered itself above, so treat a
                    // failure here as "no evidence" and keep the bound that
                    // does work.
                    let (verdict, turn_waste_ms) = match dead_time.as_mut() {
                        Some((task, ledger)) => match ledger.charge_dead_time(task, elapsed_ms) {
                            Ok(verdict) => (
                                verdict,
                                ledger
                                    .dead_time(task)
                                    .map(|dead| dead.burned_ms)
                                    .unwrap_or(0),
                            ),
                            Err(error) => {
                                tracing::warn!(
                                    component = "wind-agent",
                                    event = "budget.dead_time_charge_failed",
                                    turn_id = turn_id.as_str(),
                                    error = %error,
                                    "dead request time could not be charged; \
                                     falling back to the count-only bound"
                                );
                                (DeadTimeVerdict::Proceed, 0)
                            }
                        },
                        None => (DeadTimeVerdict::Proceed, 0),
                    };
                    let recovery = request_failure_with_cost(
                        committed,
                        streak,
                        self.budget.max_request_timeouts,
                        FailureCost {
                            elapsed_ms,
                            // The ledger is the figure of record: it has already
                            // added this failure to everything the turn burned.
                            turn_waste_ms,
                            cause: FailureCause::from_error_kind(&error_kind),
                        },
                        verdict,
                        &message_safe,
                    );
                    // G3.1: the decay travels with the decision, so the next
                    // iteration's deadline is derived from it rather than
                    // re-derived from a number that is already known to be too
                    // generous. `Refused` carries no latency evidence, and the
                    // `None` here is what leaves the deadline alone.
                    last_failure_elapsed_ms = recovery.decay_from_ms;
                    match recovery.outcome {
                        RequestFailure::EndTurn => {
                            return Ok(self.report(
                                turn_id,
                                CodingOutcome::Failed {
                                    reason: message_safe,
                                },
                                &state,
                                started,
                            ));
                        }
                        RequestFailure::Fail { reason } => {
                            return self.fail(turn_id, reason, correlation_id, &state, started);
                        }
                        RequestFailure::Nudge { streak } => {
                            state.request_failures = streak;
                            self.runtime.append_instruction_message(
                                turn_id,
                                "user",
                                &request_failure_feedback(
                                    &message_safe,
                                    streak,
                                    self.budget.max_request_timeouts,
                                ),
                            )?;
                            continue;
                        }
                    }
                }
            }
        }
    }
}
