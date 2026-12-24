//! Company tasks as orchestration sees them.

use std::sync::{Arc, Weak};

use futures_util::future::BoxFuture;
use windagent_agent::CompanyContext;
use windagent_agent::company_review::CompanyReviewService;
use windagent_company_api::EmployeeProfile;
use windagent_orchestration_api::{OrchDispatch, OrchOutcome};
use windagent_types::{CompanyTaskId, EmployeeId, ModelRef, OrchDispatchId, SessionId};

use super::flow::{CoreCompanyReviewService, after_dispatch, sync_meta_after_settlement};
use super::profile::{company_context_for_task, prompt_for_task, worker_profile_for};
use crate::orchestration::company::{CompanyTasks, CompanyWorkerProfile};
use crate::orchestration::workers::WorkerExecutor;
use crate::scheduler::Schedules;
use crate::work::company_runs::CompanyTaskMeta;

pub(crate) struct WorkerTasks(pub(crate) Weak<Schedules>);

impl CompanyTasks for WorkerTasks {
    fn worker_profile(
        &self,
        meta: &CompanyTaskMeta,
        model: Option<&ModelRef>,
    ) -> Result<CompanyWorkerProfile, String> {
        let state = self.0.upgrade().ok_or("runtime host đã đóng")?;
        worker_profile_for(
            &state.work,
            &state.settings_snapshot(),
            &EmployeeId::new(meta.assignee.clone().unwrap_or_default()),
            meta.kind,
            model,
        )
    }

    fn context(&self, meta: &CompanyTaskMeta) -> Option<CompanyContext> {
        let state = self.0.upgrade()?;
        company_context_for_task(&state, meta, &state.settings_snapshot())
    }

    fn prompt(&self, meta: &CompanyTaskMeta, employee: &EmployeeProfile) -> String {
        let departments = self
            .0
            .upgrade()
            .and_then(|state| state.work.list_departments().ok())
            .unwrap_or_default();
        prompt_for_task(meta, employee, &departments, "")
    }

    fn review_service(
        &self,
        meta: &CompanyTaskMeta,
        reviewer_model: Option<ModelRef>,
        session_id: SessionId,
    ) -> Arc<dyn CompanyReviewService> {
        Arc::new(CoreCompanyReviewService {
            state: self.0.clone(),
            company_task_id: CompanyTaskId::new(meta.company_task_id.clone()),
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
