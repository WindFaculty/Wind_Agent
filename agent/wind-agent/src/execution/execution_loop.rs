//! Coding agent loop: model -> tool -> model (G04-10..G04-12).
//!
//! The loop owns budget, cancellation and completion semantics. It never
//! decides completion from model text: a turn becomes `COMPLETED` only after
//! the deterministic verification criteria pass.
//!
//! P15 adds the first behavior optimizations on top of that contract:
//!
//! ```text
//! duplicate call suppression   execution/duplicate_calls.rs
//! loop detection               termination/loop_detector.rs
//! early (cached) verification  verification cache below
//! working-set tracking         execution/working_set_tracker.rs
//! run counters + phase        execution/run_state.rs
//! request liveness + deadline  execution/request_recovery.rs
//! ```
//!
//! P19 replaces the P15 tool-economy prompt digest: the runtime state now
//! reaches the model only through the task-scoped working set and the Context
//! Pack, and it is stored through the optional [`WorkingSetStore`] so a
//! suspended turn resumes with its observations, hashes and failing
//! verification intact.
//!
//! Phase A separates the two lifecycles: a provider error that killed the
//! request *before* it committed anything no longer finalizes the turn — the
//! loop nudges and retries, bounded by `max_request_timeouts`. A committed
//! failure (the user already saw the content) and a cancellation still end the
//! turn. Phase C wires the two-tier [`budget_verdict`] into the model-call and
//! tool-call checks and derives the per-request deadline from the turn budget.
//!
//! None of them weakens a gate: suppression only applies to read-only calls
//! whose context did not change, the loop detector only fires on identical
//! steps, and completion still requires a passing deterministic verification.

use crate::completion::completion_output::CompletionOutput;
use crate::completion::recovery_nudge::{
    request_failure_feedback, stalled_verification_feedback, unusable_output_feedback,
    MAX_STALLED_ROUNDS, MAX_UNUSABLE_ROUNDS,
};
use crate::domain::budget::CodingBudget;
use crate::domain::loop_policy::LoopPolicy;
use crate::domain::state::{TurnPhase, TurnState};
use crate::domain::verification::VerificationMode;
use crate::error::AgentError;
use crate::execution::duplicate_calls::{DuplicatePolicy, ToolCallFingerprint};
use crate::execution::execute_turn::TurnOutcome;
use crate::execution::request_recovery::{
    budget_stop_reason, derived_request_timeouts, request_failure, ProgressMark, RequestFailure,
};
use crate::execution::run_state::{next_phase, RunState};
use crate::execution::tool_step::{
    execute_tool_batch, ToolBatchExit, ToolBatchRequest, ToolBatchState,
};
use crate::execution::working_set_tracker::WorkingSetTracker;
use crate::facade::AgentRuntime;
use crate::ports::context_port::ContextStepState;
use crate::ports::model_port::ModelStreamConsumer;
use crate::ports::mutation_gate::MutationGatePort;
use crate::ports::tool_port::{ToolDispatch, WorkspaceContext};
use crate::ports::verification_targets::VerificationTargetPort;
use crate::ports::verifier_port::VerifierPort;
use crate::ports::working_set_store::WorkingSetStore;
use crate::termination::loop_detector::{LoopDetector, LoopSignal, StepSignature};
use crate::termination::timeout;
use crate::verification::targeted::resolve_verification;
use crate::verification::{VerificationRequest, VerificationResult};
use std::sync::Arc;
use std::time::Instant;
use wind_kernel::{CorrelationId, OperationId, SessionId, TurnId};
use wind_model::domain::CancelToken;

/// How many file entries the working set keeps.
const WORKING_SET_LIMIT: usize = 12;

/// Terminal (or suspended) state of one coding run.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum CodingOutcome {
    Completed {
        verification: Option<VerificationResult>,
        tool_calls: u32,
        model_calls: u32,
    },
    WaitingApproval {
        operation_id: OperationId,
        approval_id: String,
    },
    Failed {
        reason: String,
    },
    Cancelled,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CodingReport {
    pub turn_id: TurnId,
    pub outcome: CodingOutcome,
    pub tool_calls: u32,
    pub model_calls: u32,
    /// P15.1: read-only calls suppressed as duplicates.
    pub duplicate_calls: u32,
    /// P15.2: loop detections observed by the detector.
    pub loop_signals: u32,
    pub duration_ms: u64,
    /// P21.4: repair rounds entered after a failing verification.
    #[serde(default)]
    pub repairs: u32,
    /// P21.4: workspace mutations dispatched.
    #[serde(default)]
    pub mutations: u32,
    /// P21.4: mutations blocked by the anti-hallucination gate. A blocked
    /// mutation never reached the tool runtime.
    #[serde(default)]
    pub blocked_mutations: u32,
    /// P21.4: blocked because the target hash was stale or unknown. The P21
    /// quality gate is 0 stale mutations *dispatched*; this counter reports
    /// the attempts the gate caught.
    #[serde(default)]
    pub stale_evidence_blocks: u32,
    /// P21.4: deterministic verifications executed (cache misses).
    #[serde(default)]
    pub verification_runs: u32,
    /// P21.4: verifications reused from the P15.3 cache.
    #[serde(default)]
    pub verification_cache_hits: u32,
    /// P21.4: estimated context tokens across every model step of the turn.
    #[serde(default)]
    pub context_tokens: u64,
}

/// The coding loop.
pub struct CodingLoop {
    runtime: Arc<AgentRuntime>,
    dispatch: Arc<dyn ToolDispatch>,
    verifier: Option<Arc<dyn VerifierPort>>,
    budget: CodingBudget,
    policy: LoopPolicy,
    /// Trusted coding instruction prepended to the turn once (idempotent
    /// across resume). `None` disables it.
    coding_instruction: Option<String>,
    /// P19.3: durable working set. `None` keeps the working set in memory
    /// only (tests and minimal compositions).
    working_set_store: Option<Arc<dyn WorkingSetStore>>,
    /// P20.4/P20.5: derived verification targets for changed files. `None`
    /// keeps the pre-P20 behavior: an effectful turn without an explicit plan
    /// cannot complete.
    verification_targets: Option<Arc<dyn VerificationTargetPort>>,
    /// P20.5 policy: `Auto` (default) derives plans, `Ask` derives them but
    /// still goes through policy approval, `Manual` requires an explicit plan.
    verification_mode: VerificationMode,
    /// P21.2: anti-hallucination gate over the code intelligence index. `None`
    /// keeps the pre-P21 behavior (no mutation gate configured).
    mutation_gate: Option<Arc<dyn MutationGatePort>>,
}

/// What a failing verification verdict means for the next loop iteration.
///
/// A verdict is only evidence of an *attempt* when the workspace changed since
/// the previous one. A model that answers with prose changes nothing, so the
/// cached verdict comes back unchanged and granting it a repair round spends
/// the repair budget without work — the turn then fails as "repair budget
/// exhausted" having done no repair at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FailedVerdict {
    /// The run changed something since the last verdict: a repair round.
    Repair,
    /// The same verdict with no work since: a nudge, not a repair round.
    Stalled,
    /// Repair rounds are spent and the last one did change something.
    NoRepairBudget,
    /// The model is only talking; the bounded no-progress recovery is spent.
    NoProgressBudget,
}

fn failed_verdict(
    reused: bool,
    repairs: u32,
    stalled_rounds: u32,
    max_repair_rounds: u32,
) -> FailedVerdict {
    if reused {
        return if stalled_rounds >= MAX_STALLED_ROUNDS {
            FailedVerdict::NoProgressBudget
        } else {
            FailedVerdict::Stalled
        };
    }
    if repairs >= max_repair_rounds {
        return FailedVerdict::NoRepairBudget;
    }
    FailedVerdict::Repair
}

impl CodingLoop {
    pub fn new(
        runtime: Arc<AgentRuntime>,
        dispatch: Arc<dyn ToolDispatch>,
        verifier: Option<Arc<dyn VerifierPort>>,
        budget: CodingBudget,
    ) -> Self {
        Self {
            runtime,
            dispatch,
            verifier,
            budget,
            policy: LoopPolicy::default(),
            coding_instruction: None,
            working_set_store: None,
            verification_targets: None,
            verification_mode: VerificationMode::Auto,
            mutation_gate: None,
        }
    }

    /// Attach the coding instruction (from `config/agents.toml` or the
    /// default). The instruction is a trusted TaskTurn channel message.
    pub fn with_instruction(mut self, instruction: Option<String>) -> Self {
        self.coding_instruction = instruction;
        self
    }

    /// Attach the durable working-set store (P19.3). Without it the working
    /// set only lives for one process.
    pub fn with_working_set_store(mut self, store: Arc<dyn WorkingSetStore>) -> Self {
        self.working_set_store = Some(store);
        self
    }

    /// Attach the P20.4 targeted verification planner.
    pub fn with_verification_targets(mut self, targets: Arc<dyn VerificationTargetPort>) -> Self {
        self.verification_targets = Some(targets);
        self
    }

    /// P20.5: choose the automatic verification policy (default `Auto`).
    pub fn with_verification_mode(mut self, mode: VerificationMode) -> Self {
        self.verification_mode = mode;
        self
    }

    /// P21.2: attach the anti-hallucination mutation gate. Without it a
    /// mutation dispatches with the pre-P21 behavior.
    pub fn with_mutation_gate(mut self, gate: Arc<dyn MutationGatePort>) -> Self {
        self.mutation_gate = Some(gate);
        self
    }

    /// Override the P15 optimization policy (tests disable one optimization
    /// at a time; production uses the defaults).
    pub fn with_loop_policy(mut self, policy: LoopPolicy) -> Self {
        self.policy = policy;
        self
    }

    pub fn budget(&self) -> &CodingBudget {
        &self.budget
    }

    pub fn loop_policy(&self) -> &LoopPolicy {
        &self.policy
    }

    /// Run one coding turn to completion, suspension or failure.
    ///
    /// Every `Err` leaves the turn FAILED. A turn stranded in RUNNING after a
    /// tool effect has already been applied carries no terminal event, and only
    /// a process restart (RECOVERY_HOLD reconciliation) would ever resolve it,
    /// so the loop owns that transition here rather than leaving it to chance.
    #[allow(clippy::too_many_arguments)]
    pub fn run(
        &self,
        turn_id: &TurnId,
        session_id: &SessionId,
        workspace: &dyn WorkspaceContext,
        correlation_id: &CorrelationId,
        consumer: &mut dyn ModelStreamConsumer,
        cancel: &CancelToken,
        verification: Option<&VerificationRequest>,
    ) -> Result<CodingReport, AgentError> {
        self.execute(
            turn_id,
            session_id,
            workspace,
            correlation_id,
            consumer,
            cancel,
            verification,
        )
        .inspect_err(|error| {
            let reason = format!("agent loop aborted: {}", error.message_safe());
            // Best effort: the caller needs the original error, but the turn must
            // not stay non-terminal. `finalize_turn` is a compare-and-set, so an
            // already-terminal turn is a no-op here.
            if let Err(finalize_error) =
                self.finalize(turn_id, TurnState::Failed, Some(&reason), correlation_id)
            {
                tracing::error!(
                    component = "wind-agent",
                    event = "turn.finalize_after_loop_error_failed",
                    turn_id = turn_id.as_str(),
                    error = %finalize_error,
                    "turn could not be finalized after a coding loop error"
                );
            }
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn execute(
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
            if let Some(reason) = budget_stop_reason(
                &self.budget,
                state.model_calls,
                timeout::wall_clock_exhausted(started, self.budget.max_wall_ms),
                ProgressMark::of(&state).advanced_from(last_progress),
            ) {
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
            let step = self.runtime.run_turn_step_with_context(
                turn_id,
                correlation_id,
                consumer,
                cancel,
                &schemas,
                true,
                &step_state,
                derived_request_timeouts(
                    &self.budget,
                    started.elapsed().as_millis() as u64,
                    &self.runtime.config().timeouts,
                ),
            )?;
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
                TurnOutcome::Failed {
                    message_safe,
                    committed,
                    ..
                } => {
                    // Phase A: the request died, the turn lives. A request that
                    // already streamed visible content must still end the turn:
                    // the user saw it, so hiding it and pretending nothing
                    // happened would be a lie.
                    let streak = state.request_failures + 1;
                    match request_failure(
                        committed,
                        streak,
                        self.budget.max_request_timeouts,
                        &message_safe,
                    ) {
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

    /// Deterministic verification decides completion. A result is reused while
    /// no effectful action happened since it ran (P15.3 early completion): a
    /// passing result completes without re-executing the checks, a failing
    /// result goes straight to the repair round.
    #[allow(clippy::too_many_arguments)]
    fn try_complete(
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
        // P20.4/P20.5: an explicit plan always wins. Otherwise, once effects
        // were observed, the configured mode derives targeted checks from the
        // changed files through the composition-root planner. An empty
        // derivation keeps the pre-P20 failure path (never a silent pass).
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
        let request = verification.or(derived.as_ref());

        if let (Some(verifier), Some(request)) = (self.verifier.as_ref(), request) {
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
                    let passed = result.is_pass();
                    // P19.3: failing verification is first-class working-set
                    // state and survives a restart; the detail is persisted
                    // with it.
                    let detail = serde_json::to_string(&result.results).unwrap_or_default();
                    tracker.observe_verification(passed, &result.verification_id, &detail);
                    self.persist_working_set(turn_id, tracker, state.effect_revision)?;
                    if passed {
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

    /// P19.3: store the task-scoped working set. A store failure fails the
    /// turn: losing observed state silently would let a resumed turn act on
    /// stale assumptions.
    fn persist_working_set(
        &self,
        turn_id: &TurnId,
        tracker: &WorkingSetTracker,
        effect_revision: u64,
    ) -> Result<(), AgentError> {
        if let Some(store) = &self.working_set_store {
            store.save(turn_id, &tracker.working_set(effect_revision))?;
        }
        Ok(())
    }

    fn fail(
        &self,
        turn_id: &TurnId,
        reason: String,
        correlation_id: &CorrelationId,
        state: &RunState,
        started: Instant,
    ) -> Result<CodingReport, AgentError> {
        self.finalize(turn_id, TurnState::Failed, Some(&reason), correlation_id)?;
        Ok(self.report(turn_id, CodingOutcome::Failed { reason }, state, started))
    }

    fn finalize(
        &self,
        turn_id: &TurnId,
        state: TurnState,
        reason: Option<&str>,
        correlation_id: &CorrelationId,
    ) -> Result<(), AgentError> {
        self.runtime
            .finalize_turn(turn_id, state, reason, correlation_id)?;
        Ok(())
    }

    fn report(
        &self,
        turn_id: &TurnId,
        outcome: CodingOutcome,
        state: &RunState,
        started: Instant,
    ) -> CodingReport {
        CodingReport {
            turn_id: turn_id.clone(),
            outcome,
            tool_calls: state.tool_calls_used,
            model_calls: state.model_calls,
            duplicate_calls: state.duplicate_calls,
            loop_signals: state.loop_signals,
            duration_ms: started.elapsed().as_millis() as u64,
            repairs: state.repairs,
            mutations: state.mutations,
            blocked_mutations: state.blocked_mutations,
            stale_evidence_blocks: state.stale_evidence_blocks,
            verification_runs: state.verification_runs,
            verification_cache_hits: state.verification_cache_hits,
            context_tokens: state.context_tokens,
        }
    }
}

/// P15.2 nudge: gives the model one chance to break out of a detected loop
/// before the turn fails.
pub(crate) fn loop_nudge(signal: &LoopSignal) -> String {
    format!(
        "Loop detected ({}): {}. You are repeating the same actions without progress. Stop \
         repeating the identical call: use the runtime tool state, change strategy, or report \
         what is blocking you.",
        signal.pattern.as_str(),
        signal.detail
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A model that answers with prose produces a reused verdict, and a reused
    /// verdict must never consume the repair budget. Before P41 every failing
    /// round cost a repair, so a turn could burn `max_repair_rounds` and fail
    /// as "repair budget exhausted" having changed nothing.
    #[test]
    fn a_reused_verdict_never_consumes_a_repair_round() {
        // repairs is already at the ceiling: only a genuinely fresh verdict
        // could still buy a repair round.
        assert_eq!(
            failed_verdict(false, 2, 0, 2),
            FailedVerdict::NoRepairBudget,
            "a fresh verdict with no repair budget left must fail"
        );
        assert_eq!(
            failed_verdict(true, 2, 0, 2),
            FailedVerdict::Stalled,
            "a reused verdict must stall, not report the repair budget"
        );
    }

    #[test]
    fn a_fresh_failing_verdict_is_a_repair_round() {
        assert_eq!(failed_verdict(false, 0, 3, 2), FailedVerdict::Repair);
        assert_eq!(failed_verdict(false, 1, 0, 2), FailedVerdict::Repair);
    }

    /// Stalling is bounded by MAX_STALLED_ROUNDS, so a model that only ever
    /// talks fails with a specific reason instead of spinning until the
    /// model-call budget dies.
    #[test]
    fn stalling_is_bounded_and_fails_with_its_own_reason() {
        let last = MAX_STALLED_ROUNDS - 1;
        assert_eq!(failed_verdict(true, 0, last, 2), FailedVerdict::Stalled);
        assert_eq!(
            failed_verdict(true, 0, MAX_STALLED_ROUNDS, 2),
            FailedVerdict::NoProgressBudget
        );
    }
}
