//! Pure stop conditions of the coding loop.
//!
//! The predicates here decide *when* a budget is exhausted; finalizing the
//! turn (state + event) belongs to [`super::termination_policy`].

/// Wall-clock budget exhausted before starting the next step.
pub(crate) const WALL_CLOCK_REASON: &str = "wall-clock budget exhausted";

/// Model call budget exhausted before starting the next step.
pub(crate) const MODEL_BUDGET_REASON: &str = "model call budget exhausted";

/// Tool call budget exhausted while executing a batch.
pub(crate) const TOOL_BUDGET_REASON: &str = "tool call budget exhausted";

/// The model budget is checked before the next call: `used >= max` stops.
pub(crate) fn model_call_budget_exhausted(used: u32, max: u32) -> bool {
    used >= max
}

/// The tool budget is checked after counting the call: `used > max` stops.
pub(crate) fn tool_call_budget_exhausted(used: u32, max: u32) -> bool {
    used > max
}
