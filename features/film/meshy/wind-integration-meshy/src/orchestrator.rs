//! End-to-end Meshy orchestration: submit -> persist -> poll -> download ->
//! manifest -> cache, with AC19 reconciliation semantics.
//!
//! The orchestrator is the single owner of the "never create a duplicate paid
//! task" rule. `submit` issues at most one create per brief key; a persisted
//! external task id is only ever polled.

use std::path::Path;
use std::rc::Rc;

use crate::budget::MeshyBudget;
use crate::cache::AssetCache;
use crate::download::AssetDownloader;
use crate::error::MeshyError;
use crate::manifest::{
    AssetManifest, RevisionRecord, RightsEvidence, ASSET_MANIFEST_SCHEMA_VERSION,
};
use crate::request::{AssetBrief, PREVIEW_CREDIT_ESTIMATE};
use crate::task::{now_ms, MeshyTaskRecord, MeshyTaskState, MeshyTaskStore};
use crate::transport::{AssetFetcher, MeshyTransport, RemoteTaskState, TaskStatus};

const DEFAULT_MAX_POLLS: usize = 50;

/// Outcome of [`MeshyOrchestrator::submit`].
// The manifest is intentionally carried inline: callers pattern-match it by
// value, and this value is never stored in a hot collection.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmitOutcome {
    /// A create was accepted and the external id persisted.
    Submitted { task_id: String },
    /// A previously persisted external id was found; poll it, do not re-create.
    Resumed { task_id: String },
    /// The brief is already cached; zero credits were spent.
    Reused { asset: AssetManifest },
    /// The outcome is unknown (e.g. submit timeout); reconcile before acting.
    NeedsAttention { reason: String },
}

/// Outcome of [`MeshyOrchestrator::run`] / [`MeshyOrchestrator::resume`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunOutcome {
    /// A new asset was generated and materialized.
    Completed(AssetManifest),
    /// A cached asset was reused.
    Reused(AssetManifest),
    /// The task needs reconciliation before it can continue.
    NeedsAttention { reason: String },
}

/// The Meshy asset pipeline.
pub struct MeshyOrchestrator {
    transport: Rc<dyn MeshyTransport>,
    fetcher: Rc<dyn AssetFetcher>,
    store: Rc<dyn MeshyTaskStore>,
    downloader: AssetDownloader,
    budget: MeshyBudget,
    cache: AssetCache,
    max_polls: usize,
    prompt_owner: String,
}

impl MeshyOrchestrator {
    pub fn new(
        transport: Rc<dyn MeshyTransport>,
        fetcher: Rc<dyn AssetFetcher>,
        store: Rc<dyn MeshyTaskStore>,
        storage_root: impl AsRef<Path>,
        budget: MeshyBudget,
    ) -> Self {
        Self {
            transport,
            fetcher,
            store,
            downloader: AssetDownloader::new(storage_root),
            budget,
            cache: AssetCache::new(),
            max_polls: DEFAULT_MAX_POLLS,
            prompt_owner: "local".to_string(),
        }
    }

    pub fn with_max_polls(mut self, max_polls: usize) -> Self {
        self.max_polls = max_polls.max(1);
        self
    }

    pub fn with_prompt_owner(mut self, owner: impl Into<String>) -> Self {
        self.prompt_owner = owner.into();
        self
    }

    pub fn budget(&self) -> &MeshyBudget {
        &self.budget
    }

    pub fn cache(&self) -> &AssetCache {
        &self.cache
    }

    pub fn task_record(&self, brief: &AssetBrief) -> Result<Option<MeshyTaskRecord>, MeshyError> {
        self.store.load(&brief.key().digest())
    }

    /// Attempt to create (or reuse) an asset. Never retries a create.
    pub fn submit(&mut self, brief: &AssetBrief) -> Result<SubmitOutcome, MeshyError> {
        let key = brief.key();
        if let Some(asset) = self.cache.lookup(&key) {
            return Ok(SubmitOutcome::Reused {
                asset: asset.clone(),
            });
        }

        let task_key = key.digest();
        if let Some(record) = self.store.load(&task_key)? {
            if record.can_resume() {
                return Ok(SubmitOutcome::Resumed {
                    task_id: record.external_task_id.unwrap_or_default(),
                });
            }
            if record.state == MeshyTaskState::NeedsAttention {
                return Ok(SubmitOutcome::NeedsAttention {
                    reason: record
                        .last_error
                        .unwrap_or_else(|| "previous submit outcome unknown".to_string()),
                });
            }
        }

        self.budget.authorize(PREVIEW_CREDIT_ESTIMATE)?;

        let request = brief.to_request();
        let mut record = MeshyTaskRecord::new(
            task_key.clone(),
            key.prompt_digest.clone(),
            request.digest(),
            now_ms(),
        );

        match self.transport.submit(&request) {
            Ok(receipt) => {
                record = record.accepted(receipt.task_id.clone(), now_ms());
                self.store.save(&record)?;
                Ok(SubmitOutcome::Submitted {
                    task_id: receipt.task_id,
                })
            }
            Err(MeshyError::SubmitOutcomeUnknown) => {
                record =
                    record.needs_attention("submit timed out before returning a task id", now_ms());
                let reason = record.last_error.clone().unwrap_or_default();
                self.store.save(&record)?;
                Ok(SubmitOutcome::NeedsAttention { reason })
            }
            Err(error) => {
                record = record.failed(error.code(), now_ms());
                self.store.save(&record)?;
                Err(error)
            }
        }
    }

    /// Submit if needed, then drive the task to completion.
    pub fn run(&mut self, brief: &AssetBrief) -> Result<RunOutcome, MeshyError> {
        match self.submit(brief)? {
            SubmitOutcome::Reused { asset } => Ok(RunOutcome::Reused(asset)),
            SubmitOutcome::NeedsAttention { reason } => Ok(RunOutcome::NeedsAttention { reason }),
            SubmitOutcome::Submitted { task_id } | SubmitOutcome::Resumed { task_id } => {
                self.complete(brief, &task_id)
            }
        }
    }

    /// Resume a persisted task after a restart. This method never calls
    /// `submit`, so it cannot create a new billable job (AC19).
    pub fn resume(&mut self, brief: &AssetBrief) -> Result<RunOutcome, MeshyError> {
        let task_key = brief.key().digest();
        match self.store.load(&task_key)? {
            Some(record) if record.can_resume() => {
                self.complete(brief, &record.external_task_id.unwrap_or_default())
            }
            Some(record) if record.state == MeshyTaskState::NeedsAttention => {
                Ok(RunOutcome::NeedsAttention {
                    reason: record
                        .last_error
                        .unwrap_or_else(|| "reconciliation pending".to_string()),
                })
            }
            _ => Err(MeshyError::ReconciliationRequired {
                task_key,
                reason: "no persisted external task id to resume".to_string(),
            }),
        }
    }

    /// Adopt an external task id discovered out-of-band (provider console),
    /// without issuing a create request.
    pub fn reconcile_task_id(
        &mut self,
        brief: &AssetBrief,
        task_id: impl Into<String>,
    ) -> Result<(), MeshyError> {
        let key = brief.key();
        let task_key = key.digest();
        let request = brief.to_request();
        let task_id = task_id.into();
        let record = match self.store.load(&task_key)? {
            Some(record) => record.accepted(task_id, now_ms()),
            None => MeshyTaskRecord::new(
                task_key.clone(),
                key.prompt_digest.clone(),
                request.digest(),
                now_ms(),
            )
            .accepted(task_id, now_ms()),
        };
        self.store.save(&record)
    }

    fn complete(&mut self, brief: &AssetBrief, task_id: &str) -> Result<RunOutcome, MeshyError> {
        let key = brief.key();
        let task_key = key.digest();
        for _ in 0..self.max_polls {
            match self.transport.poll(task_id) {
                Ok(status) => match status.state {
                    RemoteTaskState::InProgress => continue,
                    RemoteTaskState::Failed => {
                        let reason = status
                            .failure_reason
                            .clone()
                            .unwrap_or_else(|| "provider reported failure".to_string());
                        self.update_record(&task_key, |record| {
                            record.failed(reason.clone(), now_ms())
                        })?;
                        return Err(MeshyError::TaskFailed {
                            task_id: task_id.to_string(),
                            reason,
                        });
                    }
                    RemoteTaskState::Succeeded => {
                        let outcome = self.downloader.materialize(
                            &key.asset_id(),
                            task_id,
                            &status,
                            &*self.transport,
                            &*self.fetcher,
                        )?;
                        let credits = status.credits_charged.unwrap_or(PREVIEW_CREDIT_ESTIMATE);
                        self.budget.spend(credits);
                        let manifest =
                            self.build_manifest(brief, task_id, &status, credits, outcome.files);
                        self.cache.insert(key.clone(), manifest.clone());
                        self.update_record(&task_key, |record| record.succeeded(now_ms()))?;
                        return Ok(RunOutcome::Completed(manifest));
                    }
                },
                Err(error)
                    if matches!(
                        error,
                        MeshyError::Unauthorized
                            | MeshyError::InsufficientCredits
                            | MeshyError::RateLimited { .. }
                    ) =>
                {
                    let code = error.code();
                    self.update_record(&task_key, |record| record.failed(code, now_ms()))?;
                    return Err(error);
                }
                Err(error) => {
                    let code = error.code();
                    self.update_record(&task_key, |record| record.needs_attention(code, now_ms()))?;
                    return Ok(RunOutcome::NeedsAttention {
                        reason: error.to_string(),
                    });
                }
            }
        }

        self.update_record(&task_key, |record| {
            record.needs_attention("poll budget exhausted", now_ms())
        })?;
        Ok(RunOutcome::NeedsAttention {
            reason: format!(
                "task {task_id} did not settle within {} polls",
                self.max_polls
            ),
        })
    }

    fn update_record(
        &self,
        task_key: &str,
        update: impl FnOnce(MeshyTaskRecord) -> MeshyTaskRecord,
    ) -> Result<(), MeshyError> {
        if let Some(record) = self.store.load(task_key)? {
            self.store.save(&update(record))?;
        }
        Ok(())
    }

    fn build_manifest(
        &self,
        brief: &AssetBrief,
        task_id: &str,
        status: &TaskStatus,
        credits: u32,
        files: Vec<crate::manifest::AssetFile>,
    ) -> AssetManifest {
        let key = brief.key();
        let total_bytes = files.iter().map(|file| file.bytes).sum();
        AssetManifest {
            schema_version: ASSET_MANIFEST_SCHEMA_VERSION,
            asset_id: key.asset_id(),
            provider: "meshy".to_string(),
            brief_digest: key.prompt_digest.clone(),
            request_digest: brief.to_request().digest(),
            external_task_id: task_id.to_string(),
            model_version: status.model_version.clone(),
            api_version: status.api_version.clone(),
            files,
            total_bytes,
            credits_spent: credits,
            rights: RightsEvidence::meshy(self.prompt_owner.clone(), format!("meshy:{task_id}")),
            revisions: vec![RevisionRecord::first(task_id, now_ms())],
            created_at_ms: now_ms(),
        }
    }
}
