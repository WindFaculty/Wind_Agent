//! What the company tier adds to a worker that does one of its tasks. The
//! company lives above orchestration and plugs itself in here.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use windagent_agent::session::CompanyContext;
use windagent_agent_api::company_review::CompanyReviewService;
use windagent_company_api::EmployeeProfile;
use windagent_orchestration_api::{OrchDispatch, OrchIsolation, OrchOutcome};
use windagent_types::{ModelRef, OrchDispatchId, SessionId};

use super::Orchestrator;
use super::workers::WorkerExecutor;
use windagent_company::store::tasks::CompanyTaskMeta;

/// Host-side worker profile derived from a company employee.
#[derive(Debug, Clone)]
pub struct CompanyWorkerProfile {
    pub employee: EmployeeProfile,
    /// `internal`, `codex`, `claude_code` or `acp:<agent_id>`.
    pub agent: String,
    pub model_ref: Option<ModelRef>,
    pub isolation: OrchIsolation,
    pub mcp_servers: Vec<String>,
    pub acp_agents: Vec<String>,
    pub max_parallel_runs: u64,
}

pub(crate) trait CompanyTasks: Send + Sync {
    /// The employee who does the task. `model` is the one pinned for this
    /// dispatch.
    fn worker_profile(
        &self,
        meta: &CompanyTaskMeta,
        model: Option<&ModelRef>,
    ) -> Result<CompanyWorkerProfile, String>;
    /// Goal, project, task and employee documents; `None` when the goal is gone.
    fn context(&self, meta: &CompanyTaskMeta) -> Option<CompanyContext>;
    fn prompt(&self, meta: &CompanyTaskMeta, employee: &EmployeeProfile) -> String;
    /// Takes the verdict of a worker that reviews another task.
    fn review_service(
        &self,
        meta: &CompanyTaskMeta,
        reviewer_model: Option<ModelRef>,
        session_id: SessionId,
    ) -> Arc<dyn CompanyReviewService>;
    /// The dispatch ended and its new state is stored.
    fn dispatch_ended<'a>(
        &'a self,
        dispatch: &'a OrchDispatch,
        outcome: OrchOutcome,
        executor: Option<&'a Arc<WorkerExecutor>>,
        final_text: Option<&'a str>,
    ) -> BoxFuture<'a, ()>;
    /// The dispatch ended before its worker ran.
    fn dispatch_settled(&self, dispatch_id: &OrchDispatchId);
}

impl Orchestrator {
    pub(crate) fn company_tasks(&self) -> Result<&Arc<dyn CompanyTasks>, String> {
        self.company
            .get()
            .ok_or_else(|| "company tasks are not available yet".to_string())
    }

    pub(crate) async fn company_dispatch_ended(
        &self,
        dispatch: &OrchDispatch,
        outcome: OrchOutcome,
        executor: Option<&Arc<WorkerExecutor>>,
        final_text: Option<&str>,
    ) {
        if let Some(company) = self.company.get() {
            company
                .dispatch_ended(dispatch, outcome, executor, final_text)
                .await;
        }
    }

    pub(crate) fn company_dispatch_settled(&self, dispatch_id: &OrchDispatchId) {
        if let Some(company) = self.company.get() {
            company.dispatch_settled(dispatch_id);
        }
    }
}
