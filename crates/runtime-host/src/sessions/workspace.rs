//! One open workspace: serialises ChangeSet commits and forwards watcher and
//! commit events as `workspace/update` (DES-G3-005).

use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicU64, Ordering},
    },
};

use futures_util::future::BoxFuture;
use tokio::task::JoinHandle;
use windagent_agent::wire::WireCode as _;
use windagent_store::{ProfileRoot, ensure_workspace_gitignore};
use windagent_types::{ChangeSetId, ErrorCode, TurnId};
use windagent_workspace::{RestoredChangeSet, RestoredFile, Workspace, WorkspaceEvent};
use windagent_workspace_api::{
    ChangeSource, StorageMode, WorkspaceUpdate, WorkspaceUpdateNotification,
};

use crate::base::Base;
use crate::sessions::Sessions;

fn change_source_of(source: windagent_workspace::EventSource) -> Option<ChangeSource> {
    match source {
        windagent_workspace::EventSource::Agent => Some(ChangeSource::Agent),
        windagent_workspace::EventSource::Subagent => Some(ChangeSource::Subagent),
        windagent_workspace::EventSource::ExternalAgent => Some(ChangeSource::ExternalAgent),
        windagent_workspace::EventSource::User => Some(ChangeSource::User),
        windagent_workspace::EventSource::Revert => Some(ChangeSource::Revert),
        windagent_workspace::EventSource::External => None,
    }
}

/// One open workspace and its event forwarder.
pub struct WorkspaceActor {
    pub state: Arc<Sessions>,
    pub workspace: Arc<Workspace>,
    storage_mode: RwLock<StorageMode>,
    seq: AtomicU64,
    send_order: tokio::sync::Mutex<()>,
    active_turns: Mutex<Vec<(TurnId, tokio::sync::OwnedRwLockReadGuard<()>)>>,
    /// Shared by interactive turns, background execution, and rollback.
    pub(crate) execution_lock: Arc<tokio::sync::RwLock<()>>,
    /// Owner (`run:<id>` or `worker:<dispatch_id>`) currently holding the
    /// exclusive workspace lock for a shared-isolation execution (PH10).
    exclusive_holder: Mutex<Option<String>>,
    forwarder: Mutex<Option<JoinHandle<()>>>,
}

/// Clears the workspace `exclusive_holder` flag on drop.
pub struct ExclusiveHolderGuard {
    actor: Arc<WorkspaceActor>,
    owner: String,
}

impl Drop for ExclusiveHolderGuard {
    fn drop(&mut self) {
        if let Ok(mut holder) = self.actor.exclusive_holder.lock()
            && holder.as_deref() == Some(self.owner.as_str())
        {
            *holder = None;
        }
    }
}

impl WorkspaceActor {
    pub async fn open(
        state: Arc<Sessions>,
        workspace: Arc<Workspace>,
        storage_mode: StorageMode,
    ) -> Result<Arc<Self>, ErrorCode> {
        if storage_mode == StorageMode::Workspace
            && let Err(error) = ensure_workspace_gitignore(workspace.display_root())
        {
            state.log.log(
                "workspace_gitignore_failed",
                serde_json::json!({ "error": error.to_string() }),
            );
        }
        // Recovery of this workspace's journals before serving any request.
        if let Err(error) = windagent_workspace::recover_workspace_journals(&workspace).await {
            state.log.log(
                "workspace_recovery_failed",
                serde_json::json!({ "error": error.to_string() }),
            );
        }
        restore_changesets(&state, &workspace).await;
        if state.index.try_access().await.is_none() {
            // The index is being rebuilt; restore the review registry once it
            // is ready so old ChangeSets stay reviewable.
            let state = Arc::clone(&state);
            let workspace = Arc::clone(&workspace);
            tokio::spawn(async move {
                let _ = state.index.access().await;
                restore_changesets(&state, &workspace).await;
            });
        }
        let watcher_workspace = Arc::clone(&workspace);
        let watcher_state = Arc::clone(&state);
        tokio::spawn(async move {
            let ws_for_block = Arc::clone(&watcher_workspace);
            let res = tokio::task::spawn_blocking(move || ws_for_block.start_watcher()).await;
            match res {
                Ok(Err(error)) => {
                    watcher_state.log.log(
                        "workspace_watcher_failed",
                        serde_json::json!({ "error": error.to_string() }),
                    );
                }
                Err(error) => {
                    watcher_state.log.log(
                        "workspace_watcher_failed",
                        serde_json::json!({ "error": error.to_string() }),
                    );
                }
                Ok(Ok(())) => {
                    // Only the host shutdown stops a just-started watcher here:
                    // the actor is inserted into `Sessions.workspaces` after
                    // `open` returns, so that map cannot detect a close yet
                    // (the registry close path stops the watcher itself).
                    if watcher_state.shutdown.is_cancelled() {
                        watcher_workspace.stop_watcher();
                    }
                }
            }
        });
        let actor = Arc::new(Self {
            state,
            workspace,
            storage_mode: RwLock::new(storage_mode),
            seq: AtomicU64::new(0),
            send_order: tokio::sync::Mutex::new(()),
            active_turns: Mutex::new(Vec::new()),
            execution_lock: Arc::new(tokio::sync::RwLock::new(())),
            exclusive_holder: Mutex::new(None),
            forwarder: Mutex::new(None),
        });
        actor.start_forwarder();
        Ok(actor)
    }

    pub fn storage_mode(&self) -> StorageMode {
        self.storage_mode
            .read()
            .map(|mode| *mode)
            .unwrap_or(StorageMode::AppData)
    }

    pub fn set_storage_mode(&self, mode: StorageMode) {
        if let Ok(mut current) = self.storage_mode.write() {
            *current = mode;
        }
        if mode == StorageMode::Workspace {
            let _ = ensure_workspace_gitignore(self.workspace.display_root());
        }
    }

    /// Log directory for new sessions, `None` for the profile default.
    pub fn session_log_dir(&self) -> Result<Option<PathBuf>, ErrorCode> {
        match self.storage_mode() {
            StorageMode::AppData => Ok(None),
            StorageMode::Workspace => {
                ensure_workspace_gitignore(self.workspace.display_root())
                    .map_err(|_| ErrorCode::Internal)?;
                let directory =
                    ProfileRoot::workspace_local(self.workspace.display_root()).sessions_dir();
                std::fs::create_dir_all(&directory).map_err(|_| ErrorCode::Internal)?;
                Ok(Some(directory))
            }
        }
    }

    /// Sends one `workspace/update` with the actor's own seq.
    pub async fn emit(&self, update: WorkspaceUpdate) {
        let _order = self.send_order.lock().await;
        let seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(notifier) = self.state.notifier() {
            notifier
                .notify_workspace(WorkspaceUpdateNotification {
                    workspace_id: self.workspace.id().clone(),
                    seq: windagent_types::SafeU64::saturating(seq),
                    update,
                })
                .await;
        }
    }

    /// Marks a turn as running in this workspace. The edit lock is reported as
    /// held while any turn runs (DES-G3-032, API-G3-003).
    pub async fn begin_turn(&self, turn_id: &TurnId) {
        let execution = Arc::clone(&self.execution_lock).read_owned().await;
        let first = {
            let Ok(mut active) = self.active_turns.lock() else {
                return;
            };
            if active.iter().any(|(existing, _)| existing == turn_id) {
                return;
            }
            let first = active.is_empty();
            active.push((turn_id.clone(), execution));
            first
        };
        if first {
            self.emit(WorkspaceUpdate::LockChanged {
                locked: true,
                by_turn_id: Some(turn_id.clone()),
            })
            .await;
        }
    }

    pub async fn end_turn(&self, turn_id: &TurnId) {
        let empty = {
            let Ok(mut active) = self.active_turns.lock() else {
                return;
            };
            active.retain(|(existing, _)| existing != turn_id);
            active.is_empty()
        };
        if empty {
            self.emit(WorkspaceUpdate::LockChanged {
                locked: false,
                by_turn_id: None,
            })
            .await;
        }
    }

    /// Turn that currently holds the workspace edit lock, if any.
    pub fn busy_turn(&self) -> Option<TurnId> {
        self.active_turns
            .lock()
            .ok()
            .and_then(|active| active.first().map(|(turn, _)| turn.clone()))
    }

    /// True when the workspace cannot accept a shared-isolation execution: an
    /// interactive turn is running or a background run/worker holds the
    /// exclusive workspace lock (PH10).
    #[must_use]
    pub fn busy_for_shared(&self) -> bool {
        self.busy_turn().is_some()
            || self
                .exclusive_holder
                .lock()
                .map(|holder| holder.is_some())
                .unwrap_or(false)
    }

    /// Owner string (`run:<id>` or `worker:<dispatch_id>`) of the exclusive
    /// workspace holder, if any (PH10).
    #[must_use]
    pub fn exclusive_holder_owner(&self) -> Option<String> {
        self.exclusive_holder
            .lock()
            .ok()
            .and_then(|holder| holder.clone())
    }

    /// Marks this workspace as exclusively claimed by `owner` until the
    /// returned guard drops (or the holder is replaced). A shared worker keeps
    /// the claim while waiting between turns even though it yields the write
    /// side of [`Self::execution_lock`] so the coordinator can run (PH10).
    #[must_use]
    pub fn acquire_exclusive_holder(self: &Arc<Self>, owner: String) -> ExclusiveHolderGuard {
        if let Ok(mut holder) = self.exclusive_holder.lock() {
            *holder = Some(owner.clone());
        }
        ExclusiveHolderGuard {
            actor: Arc::clone(self),
            owner,
        }
    }

    fn start_forwarder(self: &Arc<Self>) {
        let mut receiver = self.workspace.subscribe();
        let actor = Arc::clone(self);
        let handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    event = receiver.recv() => match event {
                        Ok(WorkspaceEvent::FilesChanged { paths, source }) => {
                            match change_source_of(source) {
                                Some(source) => {
                                    actor
                                        .emit(WorkspaceUpdate::FilesChanged { paths, source })
                                        .await;
                                }
                                None => {
                                    actor
                                        .emit(WorkspaceUpdate::ExternalChangeDetected { paths })
                                        .await;
                                }
                            }
                        }
                        // The UI reloads on demand; only derived indexes rescan.
                        Ok(WorkspaceEvent::RescanNeeded) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    },
                    () = actor.state.shutdown.cancelled() => break,
                }
            }
        });
        if let Ok(mut slot) = self.forwarder.lock() {
            *slot = Some(handle);
        }
    }
}

impl Drop for WorkspaceActor {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.forwarder.lock()
            && let Some(handle) = slot.take()
        {
            handle.abort();
        }
        // The watcher belongs to the shared `Workspace`; `workspace/close`
        // stops it through the registry.
    }
}

/// Rebuilds the in-memory review registry from persisted index metadata.
async fn restore_changesets(state: &Base, workspace: &Arc<Workspace>) {
    let Some(access) = state.index.try_access().await else {
        return;
    };
    let path = access.path.clone();
    let workspace_id = workspace.id().clone();
    let workspace_for_blocking = Arc::clone(workspace);
    let restored = tokio::task::spawn_blocking(move || {
        use windagent_store::index::IndexReader;
        let reader = IndexReader::open(&path)?;
        let mut records = Vec::new();
        for changeset in reader.changesets_for_workspace(&workspace_id)? {
            let files = reader
                .changeset_files(&changeset.id)?
                .into_iter()
                .map(|file| RestoredFile {
                    path: file.path,
                    old_path: file.old_path,
                    op: file.op,
                    pre_hash: file.pre_hash,
                    post_hash: file.post_hash,
                    added: file.added,
                    removed: file.removed,
                    review_state: file.review_state,
                })
                .collect();
            records.push(RestoredChangeSet {
                changeset_id: changeset.id,
                workspace_id: changeset.workspace_id,
                session_id: changeset.session_id,
                turn_id: changeset.turn_id,
                tool_call_id: None,
                source: match changeset.source.as_str() {
                    "subagent" => ChangeSource::Subagent,
                    "external_agent" => ChangeSource::ExternalAgent,
                    "user" => ChangeSource::User,
                    "revert" => ChangeSource::Revert,
                    _ => ChangeSource::Agent,
                },
                created_ms: changeset.created.max(0) as u64,
                files,
            });
        }
        Ok::<_, windagent_store::StoreError>((records, workspace_for_blocking))
    })
    .await;
    let Ok(Ok((records, workspace))) = restored else {
        return;
    };
    for record in records {
        workspace.restore_changeset(record);
    }
}

/// Commits a ChangeSet on behalf of a user `fs/write` request.
pub async fn commit_user_changeset(
    workspace: &Arc<Workspace>,
    path: &str,
    base: &windagent_types::VersionToken,
    content: &str,
) -> Result<ChangeSetId, ErrorCode> {
    use windagent_workspace::{ChangeSetDraft, Edit};
    let resolved = windagent_workspace::paths::resolve(workspace, path, None)
        .map_err(|error| error.error_code())?;
    let absolute = resolved.absolute.to_string_lossy();
    if resolved.secret
        || windagent_policy::is_protected_path(
            absolute.as_ref(),
            &workspace.profile().root().to_string_lossy(),
            &workspace.display_root().to_string_lossy(),
        )
    {
        return Err(ErrorCode::PolicyDenied);
    }
    let exists = resolved.absolute.exists();
    let draft = ChangeSetDraft::new(Arc::clone(workspace)).source(ChangeSource::User);
    let draft = if exists {
        draft.update(path, base, Edit::Text(content.to_string()))
    } else {
        draft.create(path, content)
    }
    .map_err(|error| error.error_code())?;
    let changeset = draft.build().map_err(|error| error.error_code())?;
    let committed = workspace
        .commit(changeset)
        .await
        .map_err(|error| error.error_code())?;
    Ok(committed.id)
}

impl crate::codegraph::GraphOwner for WorkspaceActor {
    fn workspace(&self) -> &Arc<Workspace> {
        &self.workspace
    }

    fn cache_root(&self) -> &std::path::Path {
        self.state.profile_root.root()
    }

    fn supervisor(&self) -> &Arc<crate::supervisor::ProcessSupervisor> {
        &self.state.supervisor
    }

    fn publish(&self, update: WorkspaceUpdate) -> BoxFuture<'_, ()> {
        Box::pin(async move { self.emit(update).await })
    }
}
