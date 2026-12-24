//! The verdict on a task: reading it and what follows from it.

use serde::Deserialize;
use windagent_company_api::{
    CompanyTask, EmployeeProfile, ReviewVerdict, ReviewedCriterion, TaskReview,
};
use windagent_policy_api::PermissionCategory;
use windagent_run_api::ApprovalEntry;
use windagent_types::{EmployeeId, ModelRef, RunId, SafeU64};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewDecision {
    Merge,
    Requeue,
    Escalate,
}

/// `attempt` is the work task's current attempt counter (0-based). A
/// `review_rounds_before_escalation` of 0 keeps the Phase-1 default of 2.
pub fn review_decision(
    verdict: ReviewVerdict,
    work_attempt: u64,
    rounds_before_escalation: u64,
) -> ReviewDecision {
    match verdict {
        ReviewVerdict::Approved => ReviewDecision::Merge,
        ReviewVerdict::ChangesRequested => {
            let rounds = if rounds_before_escalation == 0 {
                2
            } else {
                rounds_before_escalation
            };
            if work_attempt >= rounds {
                ReviewDecision::Escalate
            } else {
                ReviewDecision::Requeue
            }
        }
        ReviewVerdict::Escalated => ReviewDecision::Escalate,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewDocRaw {
    verdict: String,
    #[serde(default)]
    criteria: Vec<ReviewedCriterion>,
    #[serde(default)]
    blocking: Vec<String>,
    #[serde(default)]
    non_blocking: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewDoc {
    pub verdict: ReviewVerdict,
    pub criteria: Vec<ReviewedCriterion>,
    pub blocking: Vec<String>,
    pub non_blocking: Vec<String>,
}

/// Strictly parses a reviewer JSON document. The text may be the bare
/// JSON object or carry surrounding prose; the outermost `{...}` span
/// is parsed.
pub fn parse_review_doc(text: &str) -> Result<ReviewDoc, String> {
    let start = text
        .find('{')
        .ok_or_else(|| "review output has no json object".to_string())?;
    let end = text
        .rfind('}')
        .ok_or_else(|| "review output has no json object".to_string())?;
    if end < start {
        return Err("review output has no json object".to_string());
    }
    let raw: ReviewDocRaw = serde_json::from_str(&text[start..=end])
        .map_err(|error| format!("review output is malformed: {error}"))?;
    let verdict: ReviewVerdict = serde_json::from_value(serde_json::json!(raw.verdict))
        .map_err(|_| format!("review verdict is invalid: {}", raw.verdict))?;
    Ok(ReviewDoc {
        verdict,
        criteria: raw.criteria,
        blocking: raw.blocking,
        non_blocking: raw.non_blocking,
    })
}

/// The verdict used when the reviewer's output is missing or malformed.
pub fn fallback_review_doc() -> ReviewDoc {
    ReviewDoc {
        verdict: ReviewVerdict::ChangesRequested,
        criteria: Vec::new(),
        blocking: vec!["review output missing or malformed".to_string()],
        non_blocking: Vec::new(),
    }
}

// shortcut: no review-escalation PermissionCategory exists; ExternalAgent is
// the closest generic approval bucket until the protocol adds one.
pub const REVIEW_ESCALATION_CATEGORY: PermissionCategory = PermissionCategory::ExternalAgent;

/// Picks the review source for a finished review run: a verdict recorded by
/// `submit_review` wins; the Phase-1 JSON document is only parsed when the
/// tool was never called for this run. Malformed/refused output becomes
/// changes_requested (never approved).
pub fn resolve_review_for_run(
    recorded: Option<TaskReview>,
    tool_called: bool,
    reviewer: &EmployeeId,
    reviewer_model: Option<ModelRef>,
    artifact_text: &str,
    decided_ms: u64,
) -> TaskReview {
    if let Some(review) = recorded {
        return review;
    }
    let doc = if tool_called {
        fallback_review_doc()
    } else {
        parse_review_doc(artifact_text).unwrap_or_else(|_| fallback_review_doc())
    };
    TaskReview {
        reviewer: reviewer.clone(),
        reviewer_model,
        verdict: doc.verdict,
        criteria: doc.criteria,
        blocking: doc.blocking,
        non_blocking: doc.non_blocking,
        decided_ms: SafeU64::saturating(decided_ms),
    }
}

/// Owner-facing approval entry created when a review escalates (reviewer
/// verdict `escalated` or the round limit is reached).
pub fn escalation_approval_entry(
    review_task: &CompanyTask,
    work_task: &CompanyTask,
    review: &TaskReview,
) -> ApprovalEntry {
    let notes = review.blocking.join("\n");
    let reason = match review.verdict {
        ReviewVerdict::Escalated => format!("Review escalated for task {}", work_task.id),
        _ => format!("Review rounds exhausted for task {}", work_task.id),
    };
    let details = if notes.trim().is_empty() {
        if review.non_blocking.is_empty() {
            "owner decision required".to_string()
        } else {
            review.non_blocking.join("\n")
        }
    } else {
        notes
    };
    ApprovalEntry {
        run_id: review_task
            .checkout
            .as_ref()
            .map(|checkout| checkout.run_id.clone())
            .unwrap_or_else(|| RunId::new(format!("company-review-{}", review_task.id.as_str()))),
        session_id: None,
        schedule_id: None,
        category: REVIEW_ESCALATION_CATEGORY,
        reason,
        details,
        action_key: format!("company-review-{}", review_task.id.as_str()),
        since_at_ms: review.decided_ms,
        dispatch_id: None,
        task_id: Some(review_task.id.clone()),
        review_of: Some(work_task.id.clone()),
        requested_by: Some(review.reviewer.clone()),
    }
}

/// An enabled reviewer who did not do the work.
#[must_use]
pub fn choose_reviewer<'a>(
    employees: &'a [EmployeeProfile],
    maker: Option<&str>,
) -> Option<&'a EmployeeProfile> {
    employees.iter().find(|employee| {
        employee.enabled
            && employee.role_template == "reviewer"
            && maker != Some(employee.id.as_str())
    })
}

/// Stands in for the verdict when a reviewer ended without giving one.
#[must_use]
pub fn missing_review(decided_ms: SafeU64) -> TaskReview {
    let doc = fallback_review_doc();
    TaskReview {
        reviewer: EmployeeId::new("system"),
        reviewer_model: None,
        verdict: doc.verdict,
        criteria: doc.criteria,
        blocking: doc.blocking,
        non_blocking: doc.non_blocking,
        decided_ms,
    }
}

/// The brief of the next attempt: the old one and what has to change.
#[must_use]
pub fn revised_brief(brief: &str, review: &TaskReview) -> String {
    let notes: Vec<String> = review.blocking.iter().map(|n| format!("- {n}")).collect();
    format!("{brief}\n\nReviewer blocking notes:\n{}", notes.join("\n"))
}
