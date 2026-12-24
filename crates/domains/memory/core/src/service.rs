use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::json;
use tokio_util::sync::CancellationToken;
use windagent_clock::now_ms;
use windagent_db::DbError;
use windagent_disk::ProfileRoot;
use windagent_memory_api::{
    MemoryAction, MemoryEntry, MemoryScope, MemorySource, MemoryUpkeepReport, MemoryUpkeepSettings,
    MemoryUpkeepStatus,
};
use windagent_types::{ErrorCode, SessionId, WorkspaceId};

use crate::reports::{Reports, UpkeepReportPage, status_text};
use crate::upkeep::{Target, changed_since, dir_has_memory};
use crate::{
    Extraction, ExtractionOutcome, FinishedSession, MemoryChange, MemoryHost, ScopeExtractionLocks,
    UndoOutcome, has_new_user_messages, store, upkeep,
};

const DATABASE_FILE: &str = "memory.sqlite";

/// The memory of one profile and its workspaces.
pub struct Memory {
    profile: ProfileRoot,
    host: Arc<dyn MemoryHost>,
    reports: Reports,
    /// Sessions waiting to be read, or being read.
    reading: Mutex<HashMap<SessionId, Arc<CancellationToken>>>,
    reading_locks: ScopeExtractionLocks,
    /// Held by the one upkeep that may run.
    upkeep: tokio::sync::Mutex<()>,
    shutdown: CancellationToken,
}

impl Memory {
    /// Blocks on SQLite.
    pub fn open(
        profile: ProfileRoot,
        host: Arc<dyn MemoryHost>,
        shutdown: CancellationToken,
    ) -> Result<Arc<Self>, DbError> {
        let reports = Reports::open(&profile.root().join(DATABASE_FILE))?;
        Ok(Arc::new(Self {
            profile,
            host,
            reports,
            reading: Mutex::default(),
            reading_locks: ScopeExtractionLocks::new(),
            upkeep: tokio::sync::Mutex::new(()),
            shutdown,
        }))
    }

    fn workspace_dir(&self, workspace: &WorkspaceId) -> Option<PathBuf> {
        let root = self.host.workspace_root(workspace)?;
        Some(ProfileRoot::workspace_local(&root).memory_dir())
    }

    fn dir(
        &self,
        scope: MemoryScope,
        workspace: Option<&WorkspaceId>,
    ) -> Result<PathBuf, ErrorCode> {
        match scope {
            MemoryScope::User => Ok(self.profile.memory_dir()),
            MemoryScope::Workspace => self
                .workspace_dir(workspace.ok_or(ErrorCode::InvalidParams)?)
                .ok_or(ErrorCode::NotFound),
        }
    }

    /// Entries of the user and of `workspace`, newest first. `mark_seen` clears
    /// their "new" mark after this answer.
    pub fn list(
        &self,
        workspace: &WorkspaceId,
        mark_seen: bool,
    ) -> Result<Vec<MemoryEntry>, ErrorCode> {
        let workspace_dir = self.workspace_dir(workspace);
        store::list_memories(
            &self.profile.memory_dir(),
            workspace_dir.as_deref(),
            mark_seen,
        )
        .map_err(|_| ErrorCode::Internal)
    }

    pub fn get(
        &self,
        scope: MemoryScope,
        workspace: Option<&WorkspaceId>,
        id: &str,
    ) -> Result<Option<MemoryEntry>, ErrorCode> {
        let entries = store::list_scope_entries(&self.dir(scope, workspace)?)
            .map_err(|_| ErrorCode::Internal)?;
        Ok(entries.into_iter().find(|entry| entry.id == id))
    }

    /// The owner writes an entry: a new one, or new text for `id`.
    pub async fn save(
        &self,
        scope: MemoryScope,
        workspace: Option<&WorkspaceId>,
        id: Option<&str>,
        text: &str,
    ) -> Result<MemoryEntry, ErrorCode> {
        let dir = self.dir(scope, workspace)?;
        let source = MemorySource::User;
        let (entry, action) = match id {
            Some(id) => (
                store::update_entry(&dir, scope, id, text, source, false)?,
                MemoryAction::Updated,
            ),
            None => store::add_entry(&dir, scope, text, None, source, false)?,
        };
        self.tell(workspace, scope, &entry.id, action, None).await;
        Ok(entry)
    }

    pub async fn delete(
        &self,
        scope: MemoryScope,
        workspace: Option<&WorkspaceId>,
        id: &str,
    ) -> Result<(), ErrorCode> {
        store::delete_entry(&self.dir(scope, workspace)?, scope, id)?;
        self.tell(workspace, scope, id, MemoryAction::Deleted, None)
            .await;
        Ok(())
    }

    /// Takes back what one reading or one upkeep changed, except entries
    /// changed again since.
    pub async fn undo(
        &self,
        scope: MemoryScope,
        workspace: Option<&WorkspaceId>,
        batch_id: &str,
    ) -> Result<UndoOutcome, ErrorCode> {
        let result = store::undo_batch(&self.dir(scope, workspace)?, scope, batch_id)?;
        if result.undone {
            if let Err(error) = self.reports.mark_undone(scope, workspace, batch_id) {
                self.host.log(
                    "memory_upkeep_mark_undone_failed",
                    json!({ "batch_id": batch_id, "error": error.to_string() }),
                );
            }
            let batch = Some(batch_id.to_string());
            self.tell(workspace, scope, batch_id, MemoryAction::Undone, batch)
                .await;
        }
        Ok(result)
    }

    async fn tell(
        &self,
        workspace: Option<&WorkspaceId>,
        scope: MemoryScope,
        id: &str,
        action: MemoryAction,
        batch_id: Option<String>,
    ) {
        let change = MemoryChange {
            memory_id: id.to_string(),
            scope,
            action,
            is_new: false,
            batch_id,
        };
        self.host.changed(workspace, change).await;
    }

    /// Upkeep reports, newest first.
    pub fn upkeep_reports(
        &self,
        scope: Option<MemoryScope>,
        workspace: Option<&WorkspaceId>,
        cursor: Option<&str>,
        limit: u64,
    ) -> Result<UpkeepReportPage, ErrorCode> {
        self.reports.page(scope, workspace, cursor, limit)
    }

    /// Tidies one folder now. `PolicyDenied` when upkeep is off,
    /// `LifecycleConflict` while another upkeep runs.
    pub async fn run_upkeep(
        &self,
        scope: MemoryScope,
        workspace: Option<&WorkspaceId>,
    ) -> Result<MemoryUpkeepReport, ErrorCode> {
        let settings = self.upkeep_settings().ok_or(ErrorCode::PolicyDenied)?;
        let dir = self.dir(scope, workspace)?;
        let _running = self
            .upkeep
            .try_lock()
            .map_err(|_| ErrorCode::LifecycleConflict)?;
        let target = Target {
            scope,
            workspace,
            dir: &dir,
        };
        upkeep::run(
            self.host.as_ref(),
            &self.reports,
            &target,
            &settings,
            "manual",
        )
        .await
    }

    /// Whether the user switched the upkeep on (and memory with it).
    #[must_use]
    pub fn upkeep_enabled(&self) -> bool {
        self.upkeep_settings().is_some()
    }

    fn upkeep_settings(&self) -> Option<MemoryUpkeepSettings> {
        let memory = self.host.config().memory;
        (memory.enabled && memory.upkeep.enabled).then_some(memory.upkeep)
    }

    /// Called often; starts the upkeep when its time has come.
    pub fn tick(self: &Arc<Self>) {
        let Some(settings) = self.upkeep_settings() else {
            return;
        };
        let started_ms = now_ms();
        // Look before taking the lock: a manual run must not be refused because
        // this only reads the schedule.
        if !self.reports.is_due(&settings, started_ms) {
            return;
        }
        let memory = Arc::clone(self);
        tokio::spawn(async move {
            let Ok(_running) = memory.upkeep.try_lock() else {
                return;
            };
            if !memory.reports.take_due(&settings, started_ms) {
                return;
            }
            let failures = memory.run_scheduled_upkeep(&settings).await;
            // The start, not the end: what changed while the model was thinking
            // still counts as changed next time.
            let error = (!failures.is_empty()).then(|| failures.join("; "));
            memory.reports.record_run(started_ms, error.as_deref());
        });
    }

    async fn run_scheduled_upkeep(&self, settings: &MemoryUpkeepSettings) -> Vec<String> {
        let mut workspaces = self.host.workspaces();
        workspaces.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
        let mut targets = vec![(None, self.profile.memory_dir())];
        targets.extend(workspaces.into_iter().map(|(id, root)| {
            let dir = ProfileRoot::workspace_local(&root).memory_dir();
            (Some(id), dir)
        }));
        let last = self.reports.last_run_ms();
        if settings.only_when_changed
            && !changed_since(targets.iter().map(|(_, dir)| dir.as_path()), last)
        {
            self.host
                .log("memory_upkeep_skipped", json!({ "reason": "no_changes" }));
            return Vec::new();
        }
        let mut failures = Vec::new();
        for (workspace, dir) in &targets {
            if !dir_has_memory(dir) {
                continue;
            }
            let target = Target {
                scope: match workspace {
                    Some(_) => MemoryScope::Workspace,
                    None => MemoryScope::User,
                },
                workspace: workspace.as_ref(),
                dir,
            };
            let host = self.host.as_ref();
            match upkeep::run(host, &self.reports, &target, settings, "schedule").await {
                Ok(report) => {
                    if matches!(
                        report.status,
                        MemoryUpkeepStatus::Failed | MemoryUpkeepStatus::InvalidOutput
                    ) {
                        failures.push(format!("{}: {}", report.id, status_text(report.status)));
                    }
                }
                Err(code) => failures.push(format!("{code:?}")),
            }
        }
        failures
    }

    /// A turn starts, or the session goes: stop waiting for it or reading it.
    pub fn session_busy(&self, session: &SessionId) {
        if let Some(token) = self.reading().get(session) {
            token.cancel();
        }
    }

    /// Reads the session once it has been quiet for the time in the settings.
    /// Returns at once.
    pub fn session_idle(self: &Arc<Self>, session: Arc<dyn FinishedSession>) {
        let settings = self.host.config().memory;
        if !settings.enabled {
            return;
        }
        let id = session.id().clone();
        let token = Arc::new(self.shutdown.child_token());
        if let Some(previous) = self.reading().insert(id.clone(), Arc::clone(&token)) {
            previous.cancel();
        }
        let memory = Arc::clone(self);
        let quiet = Duration::from_secs(settings.idle_after_s.get());
        tokio::spawn(async move {
            // Even with no wait the end of the turn is seen before the reading.
            tokio::task::yield_now().await;
            let waited = token
                .run_until_cancelled(tokio::time::sleep(quiet))
                .await
                .is_some();
            if waited && !token.is_cancelled() && session.is_idle() {
                memory.read_session(session.as_ref(), &token).await;
            }
            let mut reading = memory.reading();
            if reading
                .get(&id)
                .is_some_and(|current| Arc::ptr_eq(current, &token))
            {
                reading.remove(&id);
            }
        });
    }

    fn reading(&self) -> std::sync::MutexGuard<'_, HashMap<SessionId, Arc<CancellationToken>>> {
        self.reading.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn read_session(&self, session: &dyn FinishedSession, cancel: &CancellationToken) {
        let config = self.host.config();
        if !config.memory.enabled {
            return;
        }
        let Some(transcript) = session.transcript() else {
            return;
        };
        let id = session.id();
        let workspace_dir = ProfileRoot::workspace_local(&session.workspace_root()).memory_dir();
        if !has_new_user_messages(&workspace_dir, id, &transcript) {
            return;
        }
        let Some(chosen) = config.memory.model.or(config.summary_model) else {
            self.skipped(id, "no_background_model", "skipped_no_model");
            return;
        };
        let model = match self.host.reading_model(chosen).await {
            Ok(model) => model,
            Err(reason) => {
                self.skipped(id, &reason, "skipped_error");
                return;
            }
        };
        let fallback = match config.memory.fallback_model {
            Some(fallback) => self.host.reading_model(fallback).await.ok(),
            None => None,
        };
        let user_dir = self.profile.memory_dir();
        let extraction = Extraction {
            session: id,
            user_dir: &user_dir,
            workspace_dir: &workspace_dir,
            transcript: &transcript,
            model: &model,
            fallback: fallback.as_ref(),
            background: session.is_background(),
        };
        match extraction
            .run(self.host.as_ref(), &self.reading_locks, cancel)
            .await
        {
            Ok(ExtractionOutcome::NoNewMessages) => {}
            Ok(ExtractionOutcome::Applied(report)) => {
                let mut data = json!({
                    "session_id": id.as_str(),
                    "added": report.added_count,
                    "merged": report.merged_count,
                    "conflicts": report.conflicts,
                    "used_fallback": report.used_fallback,
                });
                if !report.updates.is_empty() {
                    session.publish(report.updates).await;
                }
                let mut audit = data.clone();
                audit["status"] = json!("completed");
                data["cursor_seq"] = json!(report.cursor_seq);
                self.host.log("memory_extraction_completed", data);
                self.host.audit(audit);
            }
            Err(error) => {
                self.host.log(
                    "memory_extraction_failed",
                    json!({ "session_id": id.as_str(), "error": error }),
                );
                self.host
                    .audit(json!({ "session_id": id.as_str(), "status": "skipped_error" }));
            }
        }
    }

    fn skipped(&self, session: &SessionId, reason: &str, status: &str) {
        self.host.log(
            "memory_extraction_skipped",
            json!({ "session_id": session.as_str(), "reason": reason }),
        );
        self.host
            .audit(json!({ "session_id": session.as_str(), "status": status }));
    }
}
