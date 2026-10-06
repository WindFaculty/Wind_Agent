//! The mutable counters of one `run`, and the phase derived from them.
//!
//! `execution_loop` owns every effect (model step, tool batch, verification,
//! finalize). Everything it reads to make a decision lives here, so what the run
//! has already done can be reviewed without following the loop.

use crate::ports::context_port::ContextAgentState;
use crate::verification::VerificationResult;

/// Mutable counters and P15 state of one `run`.
#[derive(Default)]
pub(crate) struct RunState {
    pub(crate) model_calls: u32,
    pub(crate) tool_calls_used: u32,
    /// Last successful, non-suppressed tool call that produced new evidence.
    pub(crate) last_progress_tool_call: u32,
    pub(crate) tool_budget_progress_mark: u32,
    pub(crate) repairs: u32,
    /// Consecutive model responses that carried no usable output.
    pub(crate) unusable_rounds: u32,
    /// Consecutive failing verifications with no effectful action in between.
    /// Tracked apart from `unusable_rounds`, which is reset by every usable
    /// response and would otherwise clear this bound on each step.
    pub(crate) stalled_rounds: u32,
    /// True once the model proposed an operation that can mutate state or
    /// spawn a process.
    pub(crate) effects_observed: bool,
    pub(crate) duplicate_calls: u32,
    pub(crate) loop_signals: u32,
    pub(crate) loop_nudges: u32,
    /// Effectful calls attempted; invalidates the verification cache.
    pub(crate) effect_revision: u64,
    pub(crate) last_verification: Option<VerificationResult>,
    pub(crate) verification_revision: Option<u64>,
    /// The logical plan id the cached verdict belongs to. The verdict's own
    /// `verification_id` carries a per-run ordinal (`-r{n}`), so it cannot
    /// identify the plan; two plans in one turn must not share a cache slot.
    pub(crate) verification_plan_id: Option<String>,
    /// P21.2/P21.4: workspace mutations dispatched and blocked.
    pub(crate) mutations: u32,
    pub(crate) blocked_mutations: u32,
    pub(crate) stale_evidence_blocks: u32,
    /// P21.4: deterministic verification runs and cache hits.
    pub(crate) verification_runs: u32,
    pub(crate) verification_cache_hits: u32,
    /// P21.4: estimated input tokens across the model steps of this turn.
    pub(crate) context_tokens: u64,
    /// Phase A: consecutive uncommitted provider failures. Reset by any usable
    /// response, exactly like `unusable_rounds`.
    pub(crate) request_failures: u32,
}

/// P21.1/P18.7: the phase of the *next* model step, derived from what the run
/// has already done. It drives the context level mix:
///
/// ```text
/// no tool call yet     UNDERSTAND  L3 + L2
/// reading/working      IMPLEMENT   L2 + L1
/// effects observed     VERIFY      L1 + L2
/// repairing a failure  REPAIR      L1 + L2 (+ expanded L2)
/// ```
pub(crate) fn next_phase(state: &RunState) -> ContextAgentState {
    if state.repairs > 0 {
        ContextAgentState::Repair
    } else if state.effects_observed {
        ContextAgentState::Verify
    } else if state.tool_calls_used > 0 {
        ContextAgentState::Implement
    } else {
        ContextAgentState::Understand
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// P21.1/P18.7: the phase of the next model step follows what the run has
    /// already done, so the context level mix is dynamic.
    #[test]
    fn next_phase_follows_the_run_state() {
        let mut state = RunState::default();
        assert_eq!(next_phase(&state), ContextAgentState::Understand);

        state.tool_calls_used = 1;
        assert_eq!(next_phase(&state), ContextAgentState::Implement);

        state.effects_observed = true;
        assert_eq!(next_phase(&state), ContextAgentState::Verify);

        state.repairs = 1;
        assert_eq!(next_phase(&state), ContextAgentState::Repair);
    }
}
