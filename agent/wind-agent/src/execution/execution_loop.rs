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

use crate::budget::{BudgetAmount, BudgetLedger, DeadTimeVerdict};
use crate::completion::completion_output::CompletionOutput;
use crate::completion::recovery_nudge::{
    request_failure_feedback, stalled_verification_feedback, unusable_output_feedback,
    MAX_STALLED_ROUNDS, MAX_UNUSABLE_ROUNDS,
};
use crate::domain::budget::CodingBudget;
use crate::domain::loop_policy::LoopPolicy;
use crate::domain::state::{TurnPhase, TurnState, VerificationState};
use crate::domain::verification::VerificationMode;
use crate::error::AgentError;
use crate::execution::duplicate_calls::{DuplicatePolicy, ToolCallFingerprint};
use crate::execution::execute_turn::TurnOutcome;
use crate::execution::request_recovery::{
    budget_stop_reason, derived_request_timeouts_after_failure, request_failure_with_cost,
    FailureCause, FailureCost, ProgressMark, RequestFailure,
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
use std::time::{Duration, Instant};
use wind_kernel::{CorrelationId, OperationId, SessionId, TaskId, TurnId};
use wind_model::domain::CancelToken;

/// How many file entries the working set keeps.
const WORKING_SET_LIMIT: usize = 12;

mod complete;
mod deadline_probe;
mod step;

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
    /// P01: another runner holds this turn's durable lease. The turn is alive
    /// and owned elsewhere, so this run stopped without writing anything —
    /// distinct from `Aborted`, which means the turn already reached a terminal
    /// state. Reporting `Failed` here would blame this run for a race it lost
    /// at admission, and finalizing the turn would end somebody else's work.
    Held {
        owner: String,
    },
    /// P2.4: the turn reached a terminal state — by somebody else, while a
    /// request was still in flight — so this run had nothing left to finish.
    ///
    /// Distinct from `Failed` and from `Cancelled`: no tool failed (so there is
    /// nothing to report against the turn's failure budget) and nothing asked
    /// this run to stop (so "cancelled" would blame the wrong party). The turn
    /// already holds `terminal_state`; this run must **not** write another
    /// terminal transition over it, which is why the `Aborted` arm of
    /// `run_model_step` in `execution_loop/step.rs` returns through `report`
    /// and never through `fail` — `fail` is the path that writes a second
    /// terminal transition, `TurnState::Failed`, over a turn that has one.
    Aborted {
        reason: String,
        terminal_state: TurnState,
    },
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
    /// G5.1: wall clock the deadline probe may occupy. Production uses
    /// [`DEADLINE_PROBE_BUDGET_MS`]; a test shortens it so "the probe is
    /// bounded" is provable without a two-minute test.
    deadline_probe_budget: Duration,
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
            deadline_probe_budget: Duration::from_millis(deadline_probe::DEADLINE_PROBE_BUDGET_MS),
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

    /// G5.1: override how long the deadline probe may run. Only a composition
    /// root or a test has a reason to; the default is the figure the bench
    /// teardown margin allows.
    pub fn with_deadline_probe_budget(mut self, budget: Duration) -> Self {
        self.deadline_probe_budget = budget;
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
mod tests;
