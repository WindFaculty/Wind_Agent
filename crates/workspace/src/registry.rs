//! Workspace registry and per-workspace state (DES-G3-040).
//!
//! A workspace is identified by the first 16 hex characters of the SHA-256 of
//! its lowercased display root, so the same directory always gets the same id
//! regardless of how the path was typed. Comparison is case-insensitive.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use tokio::sync::broadcast;
use windagent_store::audit::AuditLog;
use windagent_store::cas::ObjectStore;
use windagent_store::paths::ProfileRoot;
use windagent_types::{TurnId, WorkspaceId};

use crate::error::WorkspaceError;
use crate::paths::{path_string, relative_under};
use crate::read::ReadCache;
use crate::review::ReviewStore;
use crate::util::{first16, sha256_hex};
use crate::watcher::{OwnWrite, WatcherHandle, WorkspaceEvent};

mod commit_ops;
mod recover_ops;
mod review_ops;

pub use recover_ops::{recover_workspace, recover_workspace_journals};

/// Lock state of a workspace, queryable for `workspace/update lock_changed`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorkspaceLockState {
    pub locked: bool,
    pub by_turn_id: Option<TurnId>,
}

#[derive(Debug, Default)]
struct LockCell {
    locked: AtomicBool,
    holder: Mutex<Option<TurnId>>,
}

/// Held while a ChangeSet commits or recovery runs. Dropping releases the lock.
pub struct WorkspaceGuard {
    _guard: tokio::sync::OwnedMutexGuard<()>,
    cell: Arc<LockCell>,
}

impl Drop for WorkspaceGuard {
    fn drop(&mut self) {
        self.cell.locked.store(false, Ordering::SeqCst);
        if let Ok(mut holder) = self.cell.holder.lock() {
            *holder = None;
        }
    }
}

/// Active `run_command` guard for a workspace; increments on creation and
/// decrements on drop so `workspace/revoke_write` can report `active_runs`.
pub struct CommandRunGuard<'a> {
    counter: &'a AtomicU64,
}

impl Drop for CommandRunGuard<'_> {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::SeqCst);
    }
}

/// One open workspace.
pub struct Workspace {
    id: WorkspaceId,
    root: PathBuf,
    display_root: PathBuf,
    name: String,
    profile: ProfileRoot,
    objects: ObjectStore,
    audit: Option<Arc<AuditLog>>,
    commit_mutex: Arc<tokio::sync::Mutex<()>>,
    lock_cell: Arc<LockCell>,
    events: broadcast::Sender<WorkspaceEvent>,
    watcher: Mutex<Option<WatcherHandle>>,
    own_writes: Mutex<HashMap<String, OwnWrite>>,
    read_cache: Mutex<ReadCache>,
    review: RwLock<ReviewStore>,
    active_command_runs: AtomicU64,
    /// Đếm lần ghi thành công qua ChangeSet (commit hoặc ghi nhận thay đổi
    /// bên ngoài). VM fast path dùng mốc này để biết host có sửa đổi cần
    /// đẩy xuống guest hay không mà không cần quét toàn cây.
    revision: AtomicU64,
}

impl Workspace {
    #[allow(clippy::too_many_arguments)]
    fn new(
        id: WorkspaceId,
        root: PathBuf,
        display_root: PathBuf,
        profile: ProfileRoot,
        audit: Option<Arc<AuditLog>>,
    ) -> Self {
        let name = display_root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| display_root.to_string_lossy().into_owned());
        let (events, _) = broadcast::channel(256);
        Self {
            id,
            root,
            display_root,
            name,
            objects: ObjectStore::new(&profile),
            profile,
            audit,
            commit_mutex: Arc::new(tokio::sync::Mutex::new(())),
            lock_cell: Arc::new(LockCell::default()),
            events,
            watcher: Mutex::new(None),
            own_writes: Mutex::new(HashMap::new()),
            read_cache: Mutex::new(ReadCache::new(256)),
            review: RwLock::new(ReviewStore::default()),
            active_command_runs: AtomicU64::new(0),
            revision: AtomicU64::new(0),
        }
    }

    pub fn id(&self) -> &WorkspaceId {
        &self.id
    }

    /// Canonical root with the `\\?\` verbatim prefix, used for file system
    /// calls.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Canonical root without the verbatim prefix, used for display and the id.
    pub fn display_root(&self) -> &Path {
        &self.display_root
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn profile(&self) -> &ProfileRoot {
        &self.profile
    }

    pub fn objects(&self) -> &ObjectStore {
        &self.objects
    }

    pub fn audit(&self) -> Option<&Arc<AuditLog>> {
        self.audit.as_ref()
    }

    /// Relative path of `path` below the root, case-insensitively.
    pub fn relative_of(&self, path: &Path) -> Option<PathBuf> {
        relative_under(&self.root, path)
    }

    /// Display form of a path relative to the root.
    pub fn display_relative(&self, path: &Path) -> String {
        match self.relative_of(path) {
            Some(relative) => path_string(&relative),
            None => path_string(path),
        }
    }

    /// Số lần ghi thành công vào workspace kể từ khi mở. Chỉ tăng ở
    /// `record_changeset` (đường commit thành công và ghi nhận thay đổi
    /// bên ngoài qua snapshot); commit thất bại không đổi mốc này.
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::SeqCst)
    }

    pub fn bump_revision(&self) {
        self.revision.fetch_add(1, Ordering::SeqCst);
    }

    pub fn active_command_runs(&self) -> u64 {
        self.active_command_runs.load(Ordering::SeqCst)
    }

    pub fn enter_command_run(&self) -> CommandRunGuard<'_> {
        self.active_command_runs.fetch_add(1, Ordering::SeqCst);
        CommandRunGuard {
            counter: &self.active_command_runs,
        }
    }

    pub fn lock_state(&self) -> WorkspaceLockState {
        WorkspaceLockState {
            locked: self.lock_cell.locked.load(Ordering::SeqCst),
            by_turn_id: self
                .lock_cell
                .holder
                .lock()
                .ok()
                .and_then(|holder| holder.clone()),
        }
    }

    /// Acquires the per-workspace ChangeSet lock.
    pub async fn acquire(&self, turn_id: Option<&TurnId>) -> WorkspaceGuard {
        let guard = Arc::clone(&self.commit_mutex).lock_owned().await;
        self.lock_cell.locked.store(true, Ordering::SeqCst);
        if let Ok(mut holder) = self.lock_cell.holder.lock() {
            *holder = turn_id.cloned();
        }
        WorkspaceGuard {
            _guard: guard,
            cell: Arc::clone(&self.lock_cell),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<WorkspaceEvent> {
        self.events.subscribe()
    }

    pub(crate) fn emit(&self, event: WorkspaceEvent) {
        let _ = self.events.send(event);
    }

    pub(crate) fn read_cache(&self) -> std::sync::MutexGuard<'_, ReadCache> {
        match self.read_cache.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    pub(crate) fn review_store(&self) -> std::sync::RwLockReadGuard<'_, ReviewStore> {
        match self.review.read() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    pub(crate) fn review_store_mut(&self) -> std::sync::RwLockWriteGuard<'_, ReviewStore> {
        match self.review.write() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    pub(crate) fn own_writes(&self) -> std::sync::MutexGuard<'_, HashMap<String, OwnWrite>> {
        match self.own_writes.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    pub(crate) fn watcher_slot(&self) -> std::sync::MutexGuard<'_, Option<WatcherHandle>> {
        match self.watcher.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// Starts the notify watcher. Idempotent.
    pub fn start_watcher(self: &Arc<Self>) -> Result<(), WorkspaceError> {
        crate::watcher::start(self)
    }

    pub fn stop_watcher(&self) {
        if let Ok(mut slot) = self.watcher.lock() {
            *slot = None;
        }
    }
}

/// Several workspaces can be open at once.
pub struct WorkspaceRegistry {
    profile: ProfileRoot,
    audit: Option<Arc<AuditLog>>,
    workspaces: RwLock<BTreeMap<WorkspaceId, Arc<Workspace>>>,
}

impl WorkspaceRegistry {
    pub fn new(profile: ProfileRoot) -> Self {
        Self {
            profile,
            audit: None,
            workspaces: RwLock::new(BTreeMap::new()),
        }
    }

    pub fn with_audit(profile: ProfileRoot, audit: Arc<AuditLog>) -> Self {
        Self {
            profile,
            audit: Some(audit),
            workspaces: RwLock::new(BTreeMap::new()),
        }
    }

    pub fn profile(&self) -> &ProfileRoot {
        &self.profile
    }

    /// Opens (or returns the already open) workspace at `path`.
    pub fn open(&self, path: impl AsRef<Path>) -> Result<Arc<Workspace>, WorkspaceError> {
        let path = path.as_ref();
        let root = windagent_platform::fs::final_path(path)?;
        if !root.is_dir() {
            return Err(WorkspaceError::InvalidParams(format!(
                "not a directory: {}",
                path.display()
            )));
        }
        let display_root = windagent_platform::fs::final_path_display(&root)?;
        let id = workspace_id_for(&display_root);
        {
            let workspaces = self
                .workspaces
                .read()
                .map_err(|_| WorkspaceError::Internal("workspace registry is poisoned".into()))?;
            if let Some(existing) = workspaces.get(&id) {
                return Ok(Arc::clone(existing));
            }
        }
        let workspace = Arc::new(Workspace::new(
            id.clone(),
            root,
            display_root,
            self.profile.clone(),
            self.audit.clone(),
        ));
        let mut workspaces = self
            .workspaces
            .write()
            .map_err(|_| WorkspaceError::Internal("workspace registry is poisoned".into()))?;
        Ok(Arc::clone(workspaces.entry(id).or_insert(workspace)))
    }

    pub fn get(&self, id: &WorkspaceId) -> Option<Arc<Workspace>> {
        self.workspaces
            .read()
            .ok()
            .and_then(|workspaces| workspaces.get(id).cloned())
    }

    pub fn close(&self, id: &WorkspaceId) -> Result<(), WorkspaceError> {
        let removed = self
            .workspaces
            .write()
            .map_err(|_| WorkspaceError::Internal("workspace registry is poisoned".into()))?
            .remove(id);
        match removed {
            Some(workspace) => {
                workspace.stop_watcher();
                Ok(())
            }
            None => Err(WorkspaceError::NotFound(id.to_string())),
        }
    }

    pub fn list(&self) -> Vec<Arc<Workspace>> {
        self.workspaces
            .read()
            .map(|workspaces| workspaces.values().cloned().collect())
            .unwrap_or_default()
    }
}

/// First 16 hex characters of SHA-256(lowercased display root).
pub fn workspace_id_for(display_root: &Path) -> WorkspaceId {
    let key = display_root.to_string_lossy().to_lowercase();
    WorkspaceId::from(first16(&sha256_hex(key.as_bytes())))
}

impl crate::paths::PathWorkspace for Workspace {
    fn root(&self) -> &Path {
        Workspace::root(self)
    }

    fn relative_of(&self, path: &Path) -> Option<PathBuf> {
        Workspace::relative_of(self, path)
    }

    fn id(&self) -> &WorkspaceId {
        Workspace::id(self)
    }
}

impl crate::read::ReadCacheHost for Workspace {
    fn read_cache(&self) -> std::sync::MutexGuard<'_, ReadCache> {
        Workspace::read_cache(self)
    }
}

impl crate::watcher::WatcherHost for Workspace {
    fn watcher_slot(&self) -> std::sync::MutexGuard<'_, Option<WatcherHandle>> {
        Workspace::watcher_slot(self)
    }

    fn root(&self) -> &Path {
        Workspace::root(self)
    }

    fn emit(&self, event: WorkspaceEvent) {
        Workspace::emit(self, event);
    }

    fn relative_of(&self, path: &Path) -> Option<PathBuf> {
        Workspace::relative_of(self, path)
    }

    fn is_own_write(&self, display: &str) -> bool {
        let now = std::time::Instant::now();
        let mut writes = self.own_writes();
        writes.retain(|_, write| now.duration_since(write.at) < crate::watcher::WRITE_ECHO_WINDOW);
        let Some(write) = writes.get(&display.to_lowercase()) else {
            return false;
        };
        let absolute = self.root().join(Path::new(&write.path));
        match &write.post_hash {
            Some(hash) => std::fs::read(&absolute)
                .map(|bytes| sha256_hex(&bytes) == *hash)
                .unwrap_or(false),
            None => !absolute.exists(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_ids_depend_on_the_lowercased_root() {
        let first = workspace_id_for(Path::new(r"C:\Work\Repo"));
        let second = workspace_id_for(Path::new(r"c:\work\repo"));
        assert_eq!(first, second);
        assert_eq!(first.as_str().len(), 16);
        assert!(first.as_str().chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(first, workspace_id_for(Path::new(r"C:\Work\Other")));
    }

    #[tokio::test]
    async fn revision_bumps_only_on_successful_commit() {
        use crate::changeset::{ChangeSetDraft, Edit};

        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("ws");
        std::fs::create_dir_all(&root).expect("workspace root");
        let profile = ProfileRoot::new(dir.path().join("profile"));
        let registry = WorkspaceRegistry::new(profile);
        let workspace = registry.open(&root).expect("open workspace");

        assert_eq!(workspace.revision(), 0);
        let changeset = ChangeSetDraft::new(workspace.clone())
            .create("b.txt", "hello\n")
            .expect("compile create")
            .build()
            .expect("build changeset");
        workspace.commit(changeset).await.expect("commit");
        assert_eq!(
            workspace.revision(),
            1,
            "commit thành công bump đúng một lần"
        );

        // Commit thất bại ở prepare (nội dung gốc đã đổi sau khi dựng
        // changeset) không được bump mốc.
        let (_bytes, token) =
            crate::read::read_file_with_version(&root.join("b.txt")).expect("read b");
        let stale = ChangeSetDraft::new(workspace.clone())
            .update("b.txt", &token, Edit::Text("v2\n".to_string()))
            .expect("compile update")
            .build()
            .expect("build changeset");
        std::fs::write(root.join("b.txt"), "external\n").expect("external change");
        workspace
            .commit(stale)
            .await
            .expect_err("base hash mismatch must fail the commit");
        assert_eq!(workspace.revision(), 1, "commit hỏng không bump revision");
    }

    #[test]
    fn workspace_and_registry_are_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Workspace>();
        assert_send_sync::<WorkspaceRegistry>();
    }
}
