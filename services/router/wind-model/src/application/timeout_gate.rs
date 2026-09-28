//! Which of the three timeouts an attempt hit.
//!
//! Split out of `attempt.rs` so the three-gate distinction is readable on its
//! own. It is the piece an operator needs when a request died, and reading it
//! should not require wading through the worker thread and channel plumbing
//! that enforce it.

/// All three collapse to `ProviderErrorKind::Timeout`, so the kind alone
/// cannot tell an operator whether the request ran out of wall clock, never
/// produced anything the user could see, or stalled mid-stream. Those are
/// three different incidents with three different fixes, and one shared
/// message for all of them is why the benchmark could not tell a slow
/// deadline from a dead socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TimeoutGate {
    /// The request's overall deadline elapsed.
    OverallDeadline,
    /// No text and no tool call arrived within the first-token budget.
    FirstToken,
    /// Output stopped for longer than the idle budget.
    Idle,
}

impl TimeoutGate {
    /// Stable machine token for structured details.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            TimeoutGate::OverallDeadline => "overall_deadline",
            TimeoutGate::FirstToken => "first_token",
            TimeoutGate::Idle => "idle",
        }
    }

    /// Operator-facing reason. The `model request timeout` prefix is kept on
    /// every variant so downstream classification that matches on it
    /// (`benchmark_runs/harness/build_campaign_report.py:943`) keeps working;
    /// the suffix is what carries the new information.
    pub(crate) const fn message(self) -> &'static str {
        match self {
            TimeoutGate::OverallDeadline => "model request timeout expired: overall deadline",
            TimeoutGate::FirstToken => {
                "model request timeout expired: no visible output within the first-token timeout"
            }
            TimeoutGate::Idle => "model request timeout expired: stream idle before completion",
        }
    }
}
