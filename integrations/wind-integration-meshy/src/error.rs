//! Typed Meshy errors. Each HTTP failure mode gets its own variant so callers
//! (and the runtime state machine) can react explicitly instead of guessing.

use thiserror::Error;

/// A Meshy integration failure.
///
/// No variant ever carries the API key; error text is safe to log.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MeshyError {
    /// HTTP 401 — the key is missing, revoked or wrong.
    #[error("meshy request is unauthorized (401): configure a valid MESHY_API_KEY")]
    Unauthorized,

    /// HTTP 402 — the account has no credits. Submitting must stop.
    #[error(
        "meshy account has insufficient credits (402); no further billable submit is attempted"
    )]
    InsufficientCredits,

    /// HTTP 429 — throttled. `retry_after_secs` is the provider hint, if any.
    #[error("meshy rate limit reached (429); retry after {retry_after_secs:?} seconds")]
    RateLimited { retry_after_secs: Option<u64> },

    /// A submit timed out before a `task_id` was returned. The paid task may
    /// already exist, so this must be reconciled — never retried blindly.
    #[error("meshy submit timed out before returning a task id; outcome is unknown and needs reconciliation")]
    SubmitOutcomeUnknown,

    /// Any other non-success HTTP status.
    #[error("meshy request failed with HTTP {status}: {message}")]
    Http { status: u16, message: String },

    /// A transport-level failure (connection reset, DNS, TLS, ...).
    #[error("meshy transport error: {message}")]
    Transport { message: String },

    /// A 2xx response that could not be parsed into the expected shape.
    #[error("meshy returned an unexpected response: {message}")]
    InvalidResponse { message: String },

    /// The remote task reported `FAILED`.
    #[error("meshy task {task_id} failed: {reason}")]
    TaskFailed { task_id: String, reason: String },

    /// A poll budget elapsed while the task was still running.
    #[error(
        "meshy task {task_id} did not settle within {max_polls} polls; marked needs_attention"
    )]
    PollBudgetExhausted { task_id: String, max_polls: usize },

    /// The Meshy credit budget would be exceeded.
    #[error(
        "meshy budget exceeded: spent {spent} + requested {requested} > limit {limit} credits"
    )]
    BudgetExceeded {
        spent: u32,
        requested: u32,
        limit: u32,
    },

    /// A download failed for a reason other than URL expiry.
    #[error("asset download failed for {url}: {message}")]
    Download { url: String, message: String },

    /// A downloaded file failed its integrity check.
    #[error("asset file {path} failed integrity check: expected {expected} found {actual}")]
    Integrity {
        path: String,
        expected: String,
        actual: String,
    },

    /// Manual reconciliation is required for a task key.
    #[error("meshy reconciliation required for task key {task_key}: {reason}")]
    ReconciliationRequired { task_key: String, reason: String },

    /// Filesystem failure while persisting assets or task records.
    #[error("meshy I/O error: {message}")]
    Io { message: String },
}

impl MeshyError {
    /// Whether blindly repeating the same request may ever be correct. Only
    /// `RateLimited` is retryable, and only after its hint — every other
    /// variant must be reconciled or surfaced.
    pub fn is_retryable(&self) -> bool {
        matches!(self, MeshyError::RateLimited { .. })
    }

    /// Map an HTTP status (and optional `Retry-After`) to a typed error.
    pub fn from_http_status(
        status: u16,
        message: impl Into<String>,
        retry_after: Option<u64>,
    ) -> Self {
        match status {
            401 | 403 => MeshyError::Unauthorized,
            402 => MeshyError::InsufficientCredits,
            429 => MeshyError::RateLimited {
                retry_after_secs: retry_after,
            },
            _ => MeshyError::Http {
                status,
                message: message.into(),
            },
        }
    }

    /// Build the unknown-outcome error (submit timeout).
    pub fn submit_outcome_unknown() -> Self {
        MeshyError::SubmitOutcomeUnknown
    }

    /// Short machine-readable status used by events and receipts.
    pub fn code(&self) -> &'static str {
        match self {
            MeshyError::Unauthorized => "HTTP_401_UNAUTHORIZED",
            MeshyError::InsufficientCredits => "HTTP_402_INSUFFICIENT_CREDITS",
            MeshyError::RateLimited { .. } => "HTTP_429_RATE_LIMITED",
            MeshyError::SubmitOutcomeUnknown => "SUBMIT_OUTCOME_UNKNOWN",
            MeshyError::Http { .. } => "HTTP_ERROR",
            MeshyError::Transport { .. } => "TRANSPORT_ERROR",
            MeshyError::InvalidResponse { .. } => "INVALID_RESPONSE",
            MeshyError::TaskFailed { .. } => "TASK_FAILED",
            MeshyError::PollBudgetExhausted { .. } => "POLL_BUDGET_EXHAUSTED",
            MeshyError::BudgetExceeded { .. } => "BUDGET_EXCEEDED",
            MeshyError::Download { .. } => "DOWNLOAD_FAILED",
            MeshyError::Integrity { .. } => "INTEGRITY_FAILED",
            MeshyError::ReconciliationRequired { .. } => "RECONCILE_REQUIRED",
            MeshyError::Io { .. } => "IO_ERROR",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_statuses_map_to_distinct_typed_errors() {
        assert_eq!(
            MeshyError::from_http_status(401, "no key", None),
            MeshyError::Unauthorized
        );
        assert_eq!(
            MeshyError::from_http_status(402, "no credits", None),
            MeshyError::InsufficientCredits
        );
        assert_eq!(
            MeshyError::from_http_status(429, "slow down", Some(30)),
            MeshyError::RateLimited {
                retry_after_secs: Some(30)
            }
        );
    }

    #[test]
    fn only_rate_limit_is_retryable() {
        assert!(MeshyError::RateLimited {
            retry_after_secs: None
        }
        .is_retryable());
        assert!(!MeshyError::SubmitOutcomeUnknown.is_retryable());
        assert!(!MeshyError::Unauthorized.is_retryable());
        assert!(!MeshyError::InsufficientCredits.is_retryable());
    }
}
