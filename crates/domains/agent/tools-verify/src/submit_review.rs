//! `submit_review`: typed review verdict for company reviewer runs
//! (Phase 5). The host validates the run binding and records the review.

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use windagent_company_api::{ReviewVerdict, ReviewedCriterion};
use windagent_session_api::{SessionMode, ToolKind};

use windagent_agent_api::company_review::SubmittedReview;
use windagent_agent_api::tool::{
    DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, params_schema,
};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubmitReviewParams {
    /// Review verdict: `"approved"`, `"changes_requested"` or `"escalated"`.
    pub verdict: ReviewVerdict,
    /// One entry per acceptance criterion, with evidence from the artifact.
    #[serde(default)]
    pub criteria: Vec<ReviewedCriterion>,
    /// Issues that block approval.
    #[serde(default)]
    pub blocking: Vec<String>,
    /// Non-blocking suggestions.
    #[serde(default)]
    pub non_blocking: Vec<String>,
}

pub struct SubmitReview;

impl Tool for SubmitReview {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "submit_review".to_string(),
            description: "Submit the independent review verdict for the company work task in this review session. `verdict` is approved | changes_requested | escalated; `criteria` lists met/not met plus evidence for every acceptance criterion; `blocking` lists issues that block approval; `non_blocking` lists suggestions. Only the claimed reviewer run of a company review task may call this; the host rejects stale, duplicate, maker==checker or same-model verdicts and returns the reason.".to_string(),
            parameters: params_schema::<SubmitReviewParams>(),
            kind: ToolKind::Other,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            ctx.session.mark_submit_review_called();
            let params: SubmitReviewParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => {
                    return ToolOutcome::error(format!("Tham số không hợp lệ: {error}"))
                        .without_untrusted();
                }
            };
            let service = match ctx.session.company_review_service() {
                Ok(Some(service)) => service,
                Ok(None) => {
                    return ToolOutcome::error(
                        "submit_review is only available in a company review session",
                    )
                    .without_untrusted();
                }
                Err(error) => {
                    return ToolOutcome::error(format!(
                        "submit_review cannot reach the company review service: {error}"
                    ))
                    .without_untrusted();
                }
            };
            match ctx.session.mode() {
                Ok(SessionMode::Plan) => {}
                Ok(mode) => {
                    return ToolOutcome::error(format!(
                        "submit_review is only available in Plan mode (current mode: {mode:?})"
                    ))
                    .without_untrusted();
                }
                Err(error) => {
                    return ToolOutcome::error(format!(
                        "submit_review cannot check the session mode: {error}"
                    ))
                    .without_untrusted();
                }
            }
            let submitted = SubmittedReview {
                verdict: params.verdict,
                criteria: params.criteria,
                blocking: params.blocking,
                non_blocking: params.non_blocking,
            };
            match service.submit_review(submitted) {
                Ok(outcome) if outcome.applied => {
                    let text = if outcome.reason.trim().is_empty() {
                        "Review recorded.".to_string()
                    } else {
                        outcome.reason
                    };
                    ToolOutcome::ok(text).without_untrusted()
                }
                Ok(outcome) => ToolOutcome::error(outcome.reason).without_untrusted(),
                Err(error) => ToolOutcome::error(error).without_untrusted(),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use serde_json::json;
    use tokio_util::sync::CancellationToken;
    use windagent_company_api::ReviewVerdict;
    use windagent_disk::ProfileRoot;
    use windagent_session_api::log::SessionKind;
    use windagent_types::{ModelId, ModelRef, ProviderId, ToolCallId, TurnId};
    use windagent_workspace::registry::WorkspaceRegistry;

    use super::*;
    use windagent_agent::session::{Session, SessionParams};
    use windagent_agent_api::company_review::{
        CompanyReviewService, ReviewOutcome, SubmittedReview,
    };
    use windagent_agent_api::tool::ToolContext;

    struct FakeReviewService {
        captured: Arc<Mutex<Option<SubmittedReview>>>,
        outcome: ReviewOutcome,
    }

    impl CompanyReviewService for FakeReviewService {
        fn submit_review(&self, review: SubmittedReview) -> Result<ReviewOutcome, String> {
            *self.captured.lock().expect("captured lock") = Some(review);
            Ok(self.outcome.clone())
        }
    }

    fn test_workspace() -> (
        tempfile::TempDir,
        Arc<dyn windagent_workspace_api::Workspace>,
    ) {
        let dir = tempfile::tempdir().expect("temp dir");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let profile = ProfileRoot::new(dir.path().join("profile"));
        let registry = WorkspaceRegistry::new(profile);
        let workspace = registry.open(&repo).expect("open workspace");
        (dir, workspace)
    }

    async fn test_session(
        workspace: Arc<dyn windagent_workspace_api::Workspace>,
        log_path: PathBuf,
        mode: SessionMode,
    ) -> Arc<Session> {
        Session::create(SessionParams {
            services: windagent_agent_testkit::services(),
            workspace,
            model_ref: ModelRef {
                provider_id: ProviderId::from("mock"),
                model_id: ModelId::from("mock-1"),
            },
            title: Some("test".to_string()),
            kind: SessionKind::Main,
            parent_session_id: None,
            sink: Arc::new(windagent_agent_api::sink::MemorySink::new()),
            workspace_sink: Arc::new(windagent_agent_api::sink::MemoryWorkspaceSink::new()),
            log_path: Some(log_path),
            log_dir: None,
            record_workspace_id: None,
            context_window: Some(128_000),
            max_steps: None,
            summary_model: None,
            mode: Some(mode),
            context: None,
        })
        .await
        .expect("create session")
    }

    fn tool_context(
        session: Arc<Session>,
        workspace: Arc<dyn windagent_workspace_api::Workspace>,
    ) -> ToolContext {
        ToolContext {
            session,
            workspace,
            turn_id: TurnId::new("turn-1".to_string()),
            tool_call_id: ToolCallId::from("call-1"),
            cancel: CancellationToken::new(),
            outside_approved: None,
            secret_approved: false,
            network_approved: false,
            bash_job_only_approved: false,
            vm: None,
        }
    }

    fn valid_args() -> Value {
        json!({
            "verdict": "approved",
            "criteria": [{"criterion": "it works", "met": true, "evidence": "test passed"}],
            "blocking": [],
            "non_blocking": ["rename later"]
        })
    }

    #[tokio::test]
    async fn errors_without_bound_service_and_hides_from_specs() {
        let (dir, workspace) = test_workspace();
        let session = test_session(
            Arc::clone(&workspace),
            dir.path().join("session.jsonl"),
            SessionMode::Plan,
        )
        .await;
        let specs = session.tool_specs().expect("specs");
        assert!(!specs.iter().any(|spec| spec.name == "submit_review"));
        let ctx = tool_context(Arc::clone(&session), Arc::clone(&workspace));
        let outcome = SubmitReview.execute(&ctx, valid_args()).await;
        assert!(outcome.is_error);
        assert_eq!(
            outcome.text,
            "submit_review is only available in a company review session"
        );
        assert!(session.submit_review_called());
    }

    #[tokio::test]
    async fn delegates_to_service_when_bound_in_plan_mode() {
        let (dir, workspace) = test_workspace();
        let session = test_session(
            Arc::clone(&workspace),
            dir.path().join("session.jsonl"),
            SessionMode::Plan,
        )
        .await;
        let captured = Arc::new(Mutex::new(None));
        let service: Arc<dyn CompanyReviewService> = Arc::new(FakeReviewService {
            captured: Arc::clone(&captured),
            outcome: ReviewOutcome::applied("review recorded"),
        });
        session
            .set_company_review_service(service)
            .expect("attach service");
        let specs = session.tool_specs().expect("specs");
        assert!(specs.iter().any(|spec| spec.name == "submit_review"));
        let ctx = tool_context(Arc::clone(&session), Arc::clone(&workspace));
        let outcome = SubmitReview.execute(&ctx, valid_args()).await;
        assert!(!outcome.is_error, "{}", outcome.text);
        assert_eq!(outcome.text, "review recorded");
        let submitted = captured
            .lock()
            .expect("captured lock")
            .take()
            .expect("service called");
        assert_eq!(submitted.verdict, ReviewVerdict::Approved);
        assert_eq!(submitted.criteria.len(), 1);
        assert_eq!(submitted.non_blocking, vec!["rename later".to_string()]);

        // Refused outcome carries the host reason verbatim.
        let refused: Arc<dyn CompanyReviewService> = Arc::new(FakeReviewService {
            captured: Arc::new(Mutex::new(None)),
            outcome: ReviewOutcome::not_applied("already decided"),
        });
        session
            .set_company_review_service(refused)
            .expect("replace service");
        let outcome = SubmitReview.execute(&ctx, valid_args()).await;
        assert!(outcome.is_error);
        assert_eq!(outcome.text, "already decided");
    }

    #[tokio::test]
    async fn malformed_params_return_error_without_panicking() {
        let (dir, workspace) = test_workspace();
        let session = test_session(
            Arc::clone(&workspace),
            dir.path().join("session.jsonl"),
            SessionMode::Plan,
        )
        .await;
        let ctx = tool_context(Arc::clone(&session), Arc::clone(&workspace));
        for args in [
            json!({}),
            json!({"verdict": "bogus"}),
            json!({"verdict": "approved", "criteria": "not-a-list"}),
        ] {
            let outcome = SubmitReview.execute(&ctx, args).await;
            assert!(outcome.is_error);
        }
    }

    #[tokio::test]
    async fn refuses_outside_plan_mode_even_with_service() {
        let (dir, workspace) = test_workspace();
        let session = test_session(
            Arc::clone(&workspace),
            dir.path().join("session.jsonl"),
            SessionMode::Normal,
        )
        .await;
        let service: Arc<dyn CompanyReviewService> = Arc::new(FakeReviewService {
            captured: Arc::new(Mutex::new(None)),
            outcome: ReviewOutcome::applied("review recorded"),
        });
        session
            .set_company_review_service(service)
            .expect("attach service");
        assert!(
            !session
                .tool_specs()
                .expect("specs")
                .iter()
                .any(|spec| spec.name == "submit_review")
        );
        let ctx = tool_context(Arc::clone(&session), Arc::clone(&workspace));
        let outcome = SubmitReview.execute(&ctx, valid_args()).await;
        assert!(outcome.is_error);
        assert!(outcome.text.contains("Plan mode"), "{}", outcome.text);
    }
}
