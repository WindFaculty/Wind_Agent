//! Company work on orchestration: company tasks are orchestration tasks with
//! company metadata next to them, and workers do them.

mod artifacts;
pub(crate) mod flow;
mod profile;
mod worker_tasks;

pub(crate) use worker_tasks::WorkerTasks;

pub use flow::list_company_tasks;
pub(crate) use flow::{
    CompanyApprovalError, HeartbeatOutcome, company_start, decide_company_approval,
    dispatch_from_heartbeat, ensure_company_coordinators, pause_company,
};
