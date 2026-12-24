//! Company review gate (Phase 5): the `submit_review` tool only describes
//! the verdict. The host validates identity, claim state, maker != checker
//! and model independence, then records the review on the review task.

pub use windagent_company_api::{ReviewOutcome, SubmittedReview};

/// Host service that records the review verdict for a bound company review run.
pub trait CompanyReviewService: Send + Sync {
    fn submit_review(&self, review: SubmittedReview) -> Result<ReviewOutcome, String>;
}
