//! Long-running work: progress, outcome and cancellation for every `job` method.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;
use tokio::sync::watch;
use windagent_api_v4::error::{ApiError, ErrorCode};
use windagent_api_v4::method::Method;
use windagent_api_v4::ns::job::{
    Job, JobCancel, JobEvent, JobGet, JobList, JobListParams, JobListResult, JobState, JobTopic,
};
use windagent_api_v4::ns::system::Progress;
use windagent_api_v4::value::{Cursor, Empty, JobAccepted, JobId, SafeU64};

use crate::{EventHub, Router};

/// Finished jobs that can still be read.
const MAX_FINISHED: usize = 200;
const DEFAULT_PAGE: usize = 50;
const MAX_PAGE: usize = 200;

struct Entry {
    job: Job,
    number: u64,
    cancel: watch::Sender<bool>,
}

pub struct Jobs {
    hub: Arc<EventHub>,
    entries: Mutex<(u64, HashMap<JobId, Entry>)>,
}

/// Given to running work.
#[derive(Clone)]
pub struct JobHandle {
    jobs: Arc<Jobs>,
    id: JobId,
    cancel: watch::Receiver<bool>,
}

impl Jobs {
    #[must_use]
    pub fn new(hub: Arc<EventHub>) -> Arc<Self> {
        Arc::new(Self {
            hub,
            entries: Mutex::new((0, HashMap::new())),
        })
    }

    /// Runs `work` in the background as a job of method `M`; the value it
    /// returns becomes `Job.result`, typed by the method's declared result.
    ///
    /// On cancellation the work is dropped at its next `await`; work that has
    /// to clean up watches [`JobHandle::cancelled`] itself through a task it owns.
    pub fn start<M, F, R>(self: &Arc<Self>, title: impl Into<String>, work: F) -> JobAccepted
    where
        M: Method<Result = JobAccepted>,
        F: FnOnce(JobHandle) -> R,
        R: Future<Output = Result<M::JobResult, ApiError>> + Send + 'static,
    {
        let id = JobId::from(format!("job_{}", uuid::Uuid::new_v4().simple()));
        let (cancel, cancelled) = watch::channel(false);
        let job = Job {
            job_id: id.clone(),
            method: M::SPEC.name.to_owned(),
            title: title.into(),
            state: JobState::Running,
            progress: None,
            created_ms: now_ms(),
            finished_ms: None,
            result: None,
            error: None,
        };
        {
            let mut entries = self.lock();
            entries.0 += 1;
            let number = entries.0;
            entries.1.insert(
                id.clone(),
                Entry {
                    job: job.clone(),
                    number,
                    cancel,
                },
            );
        }
        self.announce(&job);

        let handle = JobHandle {
            jobs: Arc::clone(self),
            id: id.clone(),
            cancel: cancelled,
        };
        let work = work(handle.clone());
        // A second task turns a panic in the work into a failed job.
        let running = tokio::spawn(async move {
            let mut cancel = handle.cancel.clone();
            tokio::select! {
                biased;
                _ = cancel.wait_for(|cancelled| *cancelled) => {
                    Err(ApiError::new(ErrorCode::Cancelled, "Đã hủy tác vụ."))
                }
                outcome = work => outcome,
            }
        });
        let jobs = Arc::clone(self);
        let finished = id.clone();
        tokio::spawn(async move {
            let outcome = running.await.unwrap_or_else(|_| {
                Err(ApiError::new(
                    ErrorCode::Internal,
                    "Tác vụ dừng vì lỗi bên trong.",
                ))
            });
            let outcome = outcome.and_then(|result| {
                serde_json::to_value(result).map_err(|_| {
                    ApiError::new(ErrorCode::Internal, "Không mã hóa được kết quả tác vụ.")
                })
            });
            jobs.finish(&finished, outcome);
        });
        JobAccepted { job_id: id }
    }

    /// Connects `job.get`, `job.list` and `job.cancel`.
    pub fn register<C: Send + Sync + 'static>(self: &Arc<Self>, router: &mut Router<C>) {
        let jobs = Arc::clone(self);
        router
            .handle::<JobGet, _, _>(move |_, params| std::future::ready(jobs.get(&params.job_id)));
        let jobs = Arc::clone(self);
        router.handle::<JobList, _, _>(move |_, params| std::future::ready(jobs.list(&params)));
        let jobs = Arc::clone(self);
        router.handle::<JobCancel, _, _>(move |_, params| {
            std::future::ready(jobs.cancel(&params.job_id))
        });
    }

    fn get(&self, id: &JobId) -> Result<Job, ApiError> {
        self.lock()
            .1
            .get(id)
            .map(|entry| entry.job.clone())
            .ok_or_else(not_found)
    }

    fn list(&self, params: &JobListParams) -> Result<JobListResult, ApiError> {
        let before = match &params.cursor {
            None => u64::MAX,
            Some(cursor) => cursor.as_str().parse().map_err(|_| {
                ApiError::new(
                    ErrorCode::InvalidParams,
                    "Vị trí trong danh sách không hợp lệ.",
                )
            })?,
        };
        let limit = params
            .limit
            .map_or(DEFAULT_PAGE, |limit| limit as usize)
            .clamp(1, MAX_PAGE);
        let entries = self.lock();
        let mut found: Vec<_> = entries
            .1
            .values()
            .filter(|entry| entry.number < before)
            .filter(|entry| params.state.is_none_or(|state| entry.job.state == state))
            .collect();
        found.sort_by_key(|entry| std::cmp::Reverse(entry.number));
        let more = found.len() > limit;
        found.truncate(limit);
        Ok(JobListResult {
            next_cursor: found
                .last()
                .filter(|_| more)
                .map(|entry| Cursor::from(entry.number.to_string())),
            items: found.into_iter().map(|entry| entry.job.clone()).collect(),
        })
    }

    fn cancel(&self, id: &JobId) -> Result<Empty, ApiError> {
        let entries = self.lock();
        let entry = entries.1.get(id).ok_or_else(not_found)?;
        if entry.job.finished_ms.is_some() {
            return Err(ApiError::new(
                ErrorCode::JobNotCancellable,
                "Tác vụ đã kết thúc nên không hủy được.",
            ));
        }
        entry.cancel.send_replace(true);
        Ok(Empty {})
    }

    fn finish(&self, id: &JobId, outcome: Result<Value, ApiError>) {
        let mut entries = self.lock();
        let Some(entry) = entries.1.get_mut(id) else {
            return;
        };
        let job = &mut entry.job;
        job.finished_ms = Some(now_ms());
        match outcome {
            Ok(result) => {
                job.state = JobState::Succeeded;
                // `null` is not a value in this contract.
                job.result = (!result.is_null()).then_some(result);
            }
            Err(error) if error.code == ErrorCode::Cancelled => job.state = JobState::Cancelled,
            Err(error) => {
                job.state = JobState::Failed;
                job.error = Some(error);
            }
        }
        let job = job.clone();
        let mut finished: Vec<_> = entries
            .1
            .values()
            .filter(|entry| entry.job.finished_ms.is_some())
            .map(|entry| (entry.number, entry.job.job_id.clone()))
            .collect();
        finished.sort();
        let excess = finished.len().saturating_sub(MAX_FINISHED);
        for (_, old) in finished.into_iter().take(excess) {
            entries.1.remove(&old);
        }
        drop(entries);
        self.announce(&job);
    }

    fn announce(&self, job: &Job) {
        self.hub
            .publish::<JobTopic>(Some(job.job_id.as_str()), &JobEvent::Updated(job.clone()));
    }

    fn lock(&self) -> MutexGuard<'_, (u64, HashMap<JobId, Entry>)> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl JobHandle {
    pub fn progress(&self, progress: Progress) {
        let job = {
            let mut entries = self.jobs.lock();
            let Some(entry) = entries.1.get_mut(&self.id) else {
                return;
            };
            entry.job.progress = Some(progress);
            entry.job.clone()
        };
        self.jobs.announce(&job);
    }

    /// Resolves once the user cancels the job.
    pub async fn cancelled(&mut self) {
        if self.cancel.wait_for(|cancelled| *cancelled).await.is_err() {
            // The job is gone without being cancelled.
            std::future::pending::<()>().await;
        }
    }
}

fn not_found() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "Không tìm thấy tác vụ này.")
}

fn now_ms() -> SafeU64 {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    SafeU64::new(u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
}
