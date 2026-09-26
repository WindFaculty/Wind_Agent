//! Pure stop conditions of the coding loop.
//!
//! The predicates here decide *when* a budget is exhausted; finalizing the
//! turn (state + event) belongs to [`super::termination_policy`].
//!
//! The model-call and tool-call dimensions moved to
//! [`crate::domain::budget::budget_verdict`] (Phase C): a flat `used >= max`
//! cannot tell a long-horizon task from a loop, and the two-tier rule reports
//! the numbers that explain the stop. Only the wall clock, which has no
//! progress signal to offer, stays a flat predicate here.

/// Wall-clock budget exhausted before starting the next step.
pub(crate) const WALL_CLOCK_REASON: &str = "wall-clock budget exhausted";
