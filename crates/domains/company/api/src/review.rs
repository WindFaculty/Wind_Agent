//! A verdict on its way from the reviewer to the company.

use crate::{ReviewVerdict, ReviewedCriterion};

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
