//! Company review gate (Phase 5): the `submit_review` tool only describes
//! the verdict. The host validates identity, claim state, maker != checker
//! and model independence, then records the review on the review task.

use windagent_protocol::v3::{ReviewVerdict, ReviewedCriterion};

/// Review submitted through the `submit_review` tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmittedReview {
    pub verdict: ReviewVerdict,
    pub criteria: Vec<ReviewedCriterion>,
    pub blocking: Vec<String>,
    pub non_blocking: Vec<String>,
}

/// Result returned by the host review service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewOutcome {
    pub applied: bool,
    pub reason: String,
}

impl ReviewOutcome {
    #[must_use]
    pub fn applied(reason: impl Into<String>) -> Self {
        Self {
            applied: true,
            reason: reason.into(),
        }
    }

    #[must_use]
    pub fn not_applied(reason: impl Into<String>) -> Self {
        Self {
            applied: false,
            reason: reason.into(),
        }
    }
}

/// Host service that records the review verdict for a bound company review run.
pub trait CompanyReviewService: Send + Sync {
    fn submit_review(&self, review: SubmittedReview) -> Result<ReviewOutcome, String>;
}
