//! Company tasks as orchestration sees them.

use std::sync::{Arc, Weak};

use futures_util::future::BoxFuture;
use windagent_agent::session::CompanyContext;
use windagent_agent_api::company_review::CompanyReviewService;
use windagent_company::prompt;
use windagent_company::store::tasks::CompanyTaskMeta;
use windagent_company_api::EmployeeProfile;
use windagent_orchestration_api::{OrchDispatch, OrchOutcome};
use windagent_types::{EmployeeId, ModelRef, OrchDispatchId, SessionId};

use super::flow::{ReviewService, after_dispatch, sync_meta_after_settlement};
use super::profile::{company_context, worker_profile};
use crate::scheduler::Schedules;
use windagent_host_orchestration::orchestration::company::{CompanyTasks, CompanyWorkerProfile};
use windagent_host_orchestration::orchestration::workers::WorkerExecutor;

pub struct WorkerTasks(pub Weak<Schedules>);

impl CompanyTasks for WorkerTasks {
    fn worker_profile(
        &self,
        meta: &CompanyTaskMeta,
        model: Option<&ModelRef>,
    ) -> Result<CompanyWorkerProfile, String> {
        let state = self.0.upgrade().ok_or("runtime host đã đóng")?;
        let id = EmployeeId::new(meta.assignee.clone().unwrap_or_default());
        let employee = state
            .work
            .company()
            .get_employee(&id)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("not_found: employee {id} not found"))?;
        let settings = state.settings_snapshot();
        Ok(worker_profile(&employee, &settings, meta.kind, model))
    }

    fn context(&self, meta: &CompanyTaskMeta) -> Option<CompanyContext> {
        let state = self.0.upgrade()?;
        company_context(&state, meta)
    }

    fn prompt(&self, meta: &CompanyTaskMeta, employee: &EmployeeProfile) -> String {
        let departments = self
            .0
            .upgrade()
            .and_then(|state| state.work.company().list_departments().ok())
            .unwrap_or_default();
        prompt::for_task(meta, employee, &departments)
    }

    fn review_service(
        &self,
        meta: &CompanyTaskMeta,
        reviewer_model: Option<ModelRef>,
        session_id: SessionId,
    ) -> Arc<dyn CompanyReviewService> {
        Arc::new(ReviewService {
            state: self.0.clone(),
            company_task_id: meta.id(),
            reviewer: EmployeeId::new(meta.assignee.clone().unwrap_or_default()),
            claim_token: meta
                .checkout
                .as_ref()
                .map(|checkout| checkout.claim_token.clone())
                .unwrap_or_default(),
            reviewer_model,
            session_id: Some(session_id),
        })
    }

    fn dispatch_ended<'a>(
        &'a self,
        dispatch: &'a OrchDispatch,
        outcome: OrchOutcome,
        executor: Option<&'a Arc<WorkerExecutor>>,
        final_text: Option<&'a str>,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Some(state) = self.0.upgrade() {
                after_dispatch(&state, dispatch, outcome, executor, final_text).await;
            }
        })
    }

    fn dispatch_settled(&self, dispatch_id: &OrchDispatchId) {
        if let Some(state) = self.0.upgrade() {
            sync_meta_after_settlement(&state, dispatch_id);
        }
    }
}
