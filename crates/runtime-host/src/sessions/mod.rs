//! Open workspaces and chat sessions, and what every session works with: the
//! browser, language servers, skills, MCP, Git and checkpoints.
//!
//! The modules above (sub-agents, orchestration, virtual machines, memory) reach
//! a session through [`SessionHooks`]; nothing here names them.

pub(crate) mod checkpoint_ops;
mod hooks;
pub mod mcp;
mod session;
mod startup;
mod workspace;

use std::{
    collections::HashMap,
    io,
    ops::Deref,
    path::Path,
    sync::{Arc, OnceLock, RwLock},
};

use futures_util::future::BoxFuture;
use windagent_agent::session::Session;
use windagent_agent_api::wire::WireCode as _;
use windagent_setting_api::HostSettings;
use windagent_types::{ErrorCode, SessionId, TurnId, WorkspaceId};
use windagent_workspace::{Workspace, WorkspaceRegistry};
use windagent_workspace_api::StorageMode;

use crate::{
    base::settings::{WorkspaceRecord, save_workspace_records},
    models::Models,
    supervisor::ProcessSupervisor,
};

pub(crate) use session::apply_user_rules;
pub use session::{HostUpdateSink, SessionActor};
pub use workspace::{ExclusiveHolderGuard, WorkspaceActor, commit_user_changeset};

/// The rules, skills and memory every session works with.
pub(crate) fn services() -> windagent_agent_api::SessionServices {
    windagent_agent_api::SessionServices {
        policy: Arc::new(windagent_policy::BuiltinPolicy),
        skills: Arc::new(windagent_skill::SkillFiles),
        memories: Arc::new(windagent_memory::MemoryFiles),
        logs: Arc::new(windagent_session_store::LogFiles),
        tools: Arc::new(windagent_toolset::Builtin),
    }
}

/// What the modules above add to a session. The host sets one at boot.
pub(crate) trait SessionHooks: Send + Sync {
    /// Gives a session the tools those modules own.
    fn equip(
        &self,
        session: &Arc<Session>,
        workspace: &Arc<Workspace>,
        settings: &HostSettings,
    ) -> Result<(), ErrorCode>;
    fn runs_in_shared_vm(&self, log_path: &Path) -> bool;
    /// A stored session was opened again.
    fn session_loaded<'a>(
        &'a self,
        actor: &'a Arc<SessionActor>,
        in_shared_vm: bool,
    ) -> BoxFuture<'a, ()>;
    /// The user changed the settings of one session.
    fn session_configured(&self);
    fn session_closing(&self, id: &SessionId);
    /// A prompt is about to be added to the session.
    fn turn_starting(&self, id: &SessionId);
    /// Runs a turn that was already recorded, and what follows its end.
    fn run_turn(&self, actor: &Arc<SessionActor>, turn_id: &TurnId);
}

pub struct Sessions {
    pub(crate) models: Arc<Models>,
    pub registry: Arc<WorkspaceRegistry>,
    pub registry_records: RwLock<Vec<WorkspaceRecord>>,
    pub workspaces: RwLock<HashMap<WorkspaceId, Arc<WorkspaceActor>>>,
    pub sessions: RwLock<HashMap<SessionId, Arc<SessionActor>>>,
    /// Serialises worktree merges across sub-agent children.
    pub subagent_lock: tokio::sync::Mutex<()>,
    pub browser: Arc<windagent_browser::BrowserManager>,
    pub(crate) lsp: Arc<crate::lsp::LspManager>,
    pub codegraph: crate::codegraph::CodegraphService,
    pub checkpoints: Arc<windagent_checkpoint::CheckpointManager>,
    /// Host-side Git coordination: per-root mutation locks and last commit
    /// failure cache for Fix with AI (PH19).
    pub git: Arc<windagent_scm::Scm>,
    pub extension: Arc<windagent_extension::Extension>,
    pub supervisor: Arc<ProcessSupervisor>,
    pub(crate) hooks: OnceLock<Arc<dyn SessionHooks>>,
    pub(crate) startup: startup::Startup,
}

impl Sessions {
    /// The layer below, for what must hold on to it.
    pub fn models(&self) -> &Arc<Models> {
        &self.models
    }

    pub(crate) fn run_turn(&self, actor: &Arc<SessionActor>, turn_id: &TurnId) {
        if let Some(hooks) = self.hooks() {
            hooks.run_turn(actor, turn_id);
        }
    }

    pub(crate) fn hooks(&self) -> Option<Arc<dyn SessionHooks>> {
        self.hooks.get().cloned()
    }

    pub fn workspace(&self, id: &WorkspaceId) -> Option<Arc<WorkspaceActor>> {
        self.workspaces
            .read()
            .ok()
            .and_then(|workspaces| workspaces.get(id).cloned())
    }

    pub fn session(&self, id: &SessionId) -> Option<Arc<SessionActor>> {
        self.sessions
            .read()
            .ok()
            .and_then(|sessions| sessions.get(id).cloned())
    }

    pub fn register_session(&self, actor: Arc<SessionActor>) {
        if let Ok(mut sessions) = self.sessions.write() {
            sessions.insert(actor.session.id().clone(), actor);
        }
    }

    pub fn unregister_session(&self, id: &SessionId) {
        if let Ok(mut sessions) = self.sessions.write() {
            sessions.remove(id);
        }
    }

    /// Refreshes registered MCP tools and policy rules on every loaded session.
    pub async fn refresh_sessions_mcp(&self) {
        let sessions: Vec<Arc<SessionActor>> = self
            .sessions
            .read()
            .map(|sessions| sessions.values().cloned().collect())
            .unwrap_or_default();
        for actor in sessions {
            mcp::refresh_session(self.extension.mcp(), &actor.session).await;
        }
    }

    pub fn records(&self) -> Vec<WorkspaceRecord> {
        self.registry_records
            .read()
            .map(|records| records.clone())
            .unwrap_or_default()
    }

    pub fn record(&self, id: &WorkspaceId) -> Option<WorkspaceRecord> {
        self.records()
            .into_iter()
            .find(|record| &record.workspace_id == id)
    }

    pub fn set_storage_mode(&self, id: &WorkspaceId, mode: StorageMode) -> io::Result<()> {
        let mut records = self
            .registry_records
            .write()
            .map_err(|_| io::Error::other("workspace registry is poisoned"))?;
        if let Some(record) = records.iter_mut().find(|record| &record.workspace_id == id) {
            record.storage_mode = mode;
        }
        save_workspace_records(&self.profile_root, &records)
    }

    /// Upserts a workspace in `config/workspaces.json` and (when ready) the
    /// index.
    pub async fn upsert_workspace_record(&self, record: WorkspaceRecord) -> io::Result<()> {
        {
            let mut records = self
                .registry_records
                .write()
                .map_err(|_| io::Error::other("workspace registry is poisoned"))?;
            match records
                .iter_mut()
                .find(|existing| existing.workspace_id == record.workspace_id)
            {
                Some(existing) => *existing = record.clone(),
                None => records.push(record.clone()),
            }
            save_workspace_records(&self.profile_root, &records)?;
        }
        if let Some(access) = self.index.try_access().await {
            let info = windagent_session_store::WorkspaceInfo {
                id: record.workspace_id.clone(),
                root: record.root.clone(),
                name: record.name.clone(),
                storage_mode: record.storage_mode,
                last_opened: record.last_opened,
            };
            access
                .writer
                .upsert_workspace(info)
                .map_err(io::Error::other)?;
        }
        Ok(())
    }

    pub fn open_workspace_from_registry(
        &self,
        id: &WorkspaceId,
    ) -> Result<Arc<Workspace>, windagent_workspace::WorkspaceError> {
        let record = self
            .record(id)
            .ok_or_else(|| windagent_workspace::WorkspaceError::NotFound(id.to_string()))?;
        self.registry.open(record.root)
    }

    pub async fn ensure_workspace(
        self: &Arc<Self>,
        id: &WorkspaceId,
    ) -> Result<Arc<WorkspaceActor>, ErrorCode> {
        if let Some(actor) = self.workspace(id) {
            return Ok(actor);
        }
        let record = self.record(id).ok_or(ErrorCode::NotFound)?;
        let workspace = self
            .registry
            .open(&record.root)
            .map_err(|error| error.error_code())?;
        let actor = WorkspaceActor::open(Arc::clone(self), workspace, record.storage_mode).await?;
        let mut workspaces = self.workspaces.write().map_err(|_| ErrorCode::Internal)?;
        Ok(Arc::clone(workspaces.entry(id.clone()).or_insert(actor)))
    }

    pub async fn ensure_session(
        self: &Arc<Self>,
        id: &SessionId,
    ) -> Result<Arc<SessionActor>, ErrorCode> {
        if let Some(actor) = self.session(id) {
            return Ok(actor);
        }
        let row = {
            let id = id.clone();
            self.index
                .reader(move |reader| reader.session(&id))
                .await?
                .ok_or(ErrorCode::NotFound)?
        };
        let workspace = self.ensure_workspace(&row.workspace_id).await?;
        let hooks = self.hooks();
        let in_shared_vm = hooks
            .as_ref()
            .is_some_and(|hooks| hooks.runs_in_shared_vm(Path::new(&row.log_path)));
        let actor =
            SessionActor::load_with_options(Arc::clone(self), workspace, row, in_shared_vm).await?;
        let actor = {
            let mut sessions = self.sessions.write().map_err(|_| ErrorCode::Internal)?;
            match sessions.get(id) {
                Some(existing) => return Ok(Arc::clone(existing)),
                None => {
                    sessions.insert(id.clone(), Arc::clone(&actor));
                    actor
                }
            }
        };
        actor.start_indexer();
        if let Some(hooks) = hooks {
            hooks.session_loaded(&actor, in_shared_vm).await;
        }
        Ok(actor)
    }
}

impl Deref for Sessions {
    type Target = Models;

    fn deref(&self) -> &Models {
        &self.models
    }
}
