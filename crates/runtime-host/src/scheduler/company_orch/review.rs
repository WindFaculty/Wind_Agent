//! Records the verdict a reviewer hands in: who may decide, and only once.

use rusqlite::Connection;
use windagent_agent::company_review::{ReviewOutcome, SubmittedReview};
use windagent_company_api::{CompanySettings, TaskKind, TaskReview, TaskState};
use windagent_types::{CompanyTaskId, EmployeeId, ModelRef, SafeU64};

use crate::work::StoreResult;
use crate::work::company_runs::{self, CompanyTaskMeta};

/// Who hands in the verdict, and for which attempt.
pub(crate) struct Submitter {
    pub review_task: CompanyTaskId,
    pub reviewer: EmployeeId,
    pub claim_token: String,
    /// The concrete model of the reviewer's session, when known.
    pub model: Option<ModelRef>,
}

/// Runs inside the caller's transaction. A refusal is an answer for the
/// reviewer, not an error; nothing is written then.
pub(crate) fn record(
    conn: &Connection,
    company: &CompanySettings,
    submitter: &Submitter,
    review: SubmittedReview,
    now: SafeU64,
) -> StoreResult<ReviewOutcome> {
    let task = company_runs::get_current_meta_by_company_id(conn, submitter.review_task.as_str())?
        .filter(|task| task.kind == TaskKind::Review);
    let work = match task
        .as_ref()
        .and_then(|task| task.review_of_company_task_id.as_deref())
    {
        Some(id) => company_runs::get_current_meta_by_company_id(conn, id)?,
        None => None,
    };
    let (Some(mut task), Some(work)) = (task, work) else {
        return Ok(ReviewOutcome::not_applied("review task not found"));
    };
    if let Some(reason) = refusal(&task, &work, company, submitter) {
        return Ok(ReviewOutcome::not_applied(reason));
    }
    task.review = Some(TaskReview {
        reviewer: submitter.reviewer.clone(),
        reviewer_model: submitter.model.clone(),
        verdict: review.verdict,
        criteria: review.criteria,
        blocking: review.blocking,
        non_blocking: review.non_blocking,
        decided_ms: now,
    });
    task.updated_ms = i64::try_from(now.get()).unwrap_or(i64::MAX);
    company_runs::update_meta(conn, &task)?;
    Ok(ReviewOutcome::applied("review recorded"))
}

fn refusal(
    task: &CompanyTaskMeta,
    work: &CompanyTaskMeta,
    company: &CompanySettings,
    submitter: &Submitter,
) -> Option<&'static str> {
    if task.review.is_some() {
        return Some("already decided");
    }
    let checkout = task
        .checkout
        .as_ref()
        .filter(|_| matches!(task.state(), TaskState::Claimed | TaskState::InProgress));
    let Some(checkout) = checkout else {
        return Some("review task is not claimed by this run");
    };
    if checkout.claim_token != submitter.claim_token {
        return Some("stale claim token");
    }
    if checkout.employee_id != submitter.reviewer {
        return Some("not claimant");
    }
    if !company.require_independent_reviewer {
        return None;
    }
    let made_it = work.assignee.as_deref() == Some(submitter.reviewer.as_str())
        || work
            .checkout
            .as_ref()
            .is_some_and(|checkout| checkout.employee_id == submitter.reviewer);
    if made_it {
        return Some("maker cannot review own work");
    }
    let author_model = work
        .resolved_model
        .as_ref()
        .filter(|model| !model.is_auto());
    if !company.allow_same_model_review
        && author_model.is_some()
        && author_model == submitter.model.as_ref()
    {
        return Some("same model review refused; escalate or enable allow_same_model_review");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_company_api::{ReviewVerdict, TaskCheckout};
    use windagent_types::{ModelId, ProviderId, RunId};

    fn model(name: &str) -> ModelRef {
        ModelRef {
            provider_id: ProviderId::from("mock"),
            model_id: ModelId::from(name),
        }
    }

    fn row(id: &str, kind: TaskKind, state: &str) -> CompanyTaskMeta {
        CompanyTaskMeta {
            orch_task_id: format!("orch-{id}"),
            company_task_id: id.to_string(),
            run_id: "run-1".to_string(),
            goal_id: "goal-1".to_string(),
            project_id: None,
            parent_company_task_id: None,
            kind,
            assignee: Some("eng-1".to_string()),
            department_id: None,
            title: id.to_string(),
            brief: "do it".to_string(),
            acceptance: Vec::new(),
            company_deps: Vec::new(),
            review_of_company_task_id: None,
            company_state: state.to_string(),
            review: None,
            resolved_model: None,
            worktree_id: None,
            changeset_id: None,
            checkout: None,
            attempt: 0,
            is_current: true,
            created_ms: 1,
            updated_ms: 1,
        }
    }

    /// The work of `maker` on `author_model`, and its review held by
    /// `reviewer` with the token `tok`.
    fn tables(maker: &str, author_model: Option<ModelRef>) -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", false).unwrap();
        company_runs::ensure_schema(&conn).unwrap();
        let mut work = row("work-1", TaskKind::Work, "review");
        work.assignee = Some(maker.to_string());
        work.resolved_model = author_model;
        let mut review = row("review-1", TaskKind::Review, "claimed");
        review.assignee = Some("reviewer".to_string());
        review.review_of_company_task_id = Some("work-1".to_string());
        review.checkout = Some(TaskCheckout {
            run_id: RunId::from("run-1"),
            employee_id: EmployeeId::from("reviewer"),
            claim_token: "tok".to_string(),
            lease_expires_at_ms: SafeU64::new(9_999),
        });
        company_runs::insert_meta(&conn, &work).unwrap();
        company_runs::insert_meta(&conn, &review).unwrap();
        conn
    }

    fn rules(independent: bool, same_model: bool) -> CompanySettings {
        CompanySettings {
            enabled: true,
            require_independent_reviewer: independent,
            allow_same_model_review: same_model,
            ..CompanySettings::default()
        }
    }

    fn reviewer(model: Option<ModelRef>) -> Submitter {
        Submitter {
            review_task: CompanyTaskId::from("review-1"),
            reviewer: EmployeeId::from("reviewer"),
            claim_token: "tok".to_string(),
            model,
        }
    }

    fn submit(conn: &Connection, rules: &CompanySettings, by: &Submitter) -> Result<(), String> {
        let review = SubmittedReview {
            verdict: ReviewVerdict::Approved,
            criteria: Vec::new(),
            blocking: Vec::new(),
            non_blocking: Vec::new(),
        };
        let outcome = record(conn, rules, by, review, SafeU64::new(2_000)).unwrap();
        let recorded = company_runs::get_current_meta_by_company_id(conn, "review-1")
            .unwrap()
            .unwrap()
            .review;
        if outcome.applied {
            assert_eq!(recorded.unwrap().verdict, ReviewVerdict::Approved);
            Ok(())
        } else {
            Err(outcome.reason)
        }
    }

    #[test]
    fn a_verdict_is_recorded_once_and_only_by_the_holder() {
        let conn = tables("eng-1", None);
        let rules = rules(true, false);
        let refused = |by: Submitter| submit(&conn, &rules, &by).unwrap_err();
        assert_eq!(
            refused(Submitter {
                claim_token: "old".to_string(),
                ..reviewer(None)
            }),
            "stale claim token"
        );
        assert_eq!(
            refused(Submitter {
                reviewer: EmployeeId::from("other"),
                ..reviewer(None)
            }),
            "not claimant"
        );
        for id in ["missing", "work-1"] {
            assert_eq!(
                refused(Submitter {
                    review_task: CompanyTaskId::from(id),
                    ..reviewer(None)
                }),
                "review task not found"
            );
        }
        submit(&conn, &rules, &reviewer(None)).unwrap();
        assert_eq!(refused(reviewer(None)), "already decided");
    }

    #[test]
    fn an_unclaimed_review_takes_no_verdict() {
        let conn = tables("eng-1", None);
        conn.execute(
            "UPDATE orch_company_task_meta SET company_state='ready' WHERE company_task_id='review-1'",
            [],
        )
        .unwrap();
        assert_eq!(
            submit(&conn, &rules(true, false), &reviewer(None)).unwrap_err(),
            "review task is not claimed by this run"
        );
    }

    #[test]
    fn the_maker_reviews_only_when_independence_is_off() {
        let conn = tables("reviewer", None);
        assert_eq!(
            submit(&conn, &rules(true, false), &reviewer(None)).unwrap_err(),
            "maker cannot review own work"
        );
        submit(&conn, &rules(false, false), &reviewer(None)).unwrap();
    }

    #[test]
    fn the_same_model_reviews_only_when_allowed_or_unknown() {
        let same = Some(model("same"));
        let refused = "same model review refused; escalate or enable allow_same_model_review";
        for (strict, author, by, expected) in [
            (true, same.clone(), same.clone(), Err(refused.to_string())),
            (false, same.clone(), same.clone(), Ok(())),
            (true, same.clone(), Some(model("other")), Ok(())),
            (true, same.clone(), None, Ok(())),
            (true, Some(ModelRef::auto()), same.clone(), Ok(())),
            (true, None, None, Ok(())),
        ] {
            let conn = tables("eng-1", author);
            assert_eq!(
                submit(&conn, &rules(true, !strict), &reviewer(by)),
                expected
            );
        }
    }
}
