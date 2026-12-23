//! Long work started by any `job` method.

use windagent_api_macros::dto;

use crate::error::ApiError;
use crate::ns::system::Progress;
use crate::value::{Cursor, Empty, JobId, SafeU64};

crate::methods! {
    group A;
    /// Reads one job.
    query "job.get" JobGet(JobGetParams) -> Job, v3 [];
    /// Lists jobs, newest first.
    query "job.list" JobList(JobListParams) -> JobListResult, v3 [];
    /// Asks a job to stop. Fails with `job_not_cancellable` when it can no longer stop.
    command "job.cancel" JobCancel(JobGetParams) -> Empty, v3 [];
}

crate::topics! {
    /// Progress and outcome of one job.
    keyed "job" JobTopic => JobEvent;
}

#[dto]
pub enum JobState {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

#[dto]
pub struct Job {
    pub job_id: JobId,
    /// Method that started the job, such as `model.local.pull`.
    pub method: String,
    pub title: String,
    pub state: JobState,
    pub progress: Option<Progress>,
    pub created_ms: SafeU64,
    pub finished_ms: Option<SafeU64>,
    /// Shape documented by the method that started the job.
    pub result: Option<serde_json::Value>,
    pub error: Option<ApiError>,
}

#[dto]
pub struct JobGetParams {
    pub job_id: JobId,
}

#[dto]
pub struct JobListParams {
    pub state: Option<JobState>,
    pub cursor: Option<Cursor>,
    pub limit: Option<u32>,
}

#[dto]
pub struct JobListResult {
    pub items: Vec<Job>,
    pub next_cursor: Option<Cursor>,
}

#[dto(tag = "type", content = "data")]
pub enum JobEvent {
    #[serde(rename = "job.updated")]
    Updated(Job),
}
