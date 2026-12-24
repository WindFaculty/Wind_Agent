//! Host-owned language servers and their workspace lifecycle (DES-G5-207).
mod client;
mod discover;
mod install;
mod uri;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock, Weak};
use std::time::Duration;

use lsp_types::{Diagnostic, InitializeResult, PositionEncodingKind, WorkspaceEdit};
use serde_json::{Value, json};
use tokio::sync::{Mutex, mpsc};
use tokio::time::Instant;
use windagent_code_api::{
    InstallError, InstallErrorCode, LspInstallResult, LspLanguage, LspRequest, LspServerState,
    LspSettings,
};
use windagent_platform::supervisor::{LongLivedSpec, ProcessKey, ProcessSupervisor, RestartPolicy};
use windagent_types::WorkspaceId;

use crate::host::{CodeEvent, CodeHost, WorkspaceRef};
use client::Rpc;
use discover::{Launch, installed_launch, language_name, path_launch, server_id};
use uri::{file_uri, language_id, normalize_uri};

pub use uri::uri_path;

/// The rust-analyzer the user has, found the way the language server is.
pub(crate) async fn rust_analyzer(
    workspace: &WorkspaceRef,
    supervisor: &ProcessSupervisor,
) -> Result<Option<std::path::PathBuf>, String> {
    let launch = discover::path_launch(LspLanguage::Rust, Some(workspace), supervisor).await?;
    Ok(launch.map(|launch| launch.program))
}

/// Test helper: language display name for skipped-test diagnostics.
#[doc(hidden)]
pub fn language_name_for_test(language: LspLanguage) -> &'static str {
    language_name(language)
}

/// Test helper: node executable on PATH.
#[doc(hidden)]
pub fn node_on_path_for_test() -> Option<PathBuf> {
    discover::executable_on_path("node")
}

const CRASH_WINDOW: Duration = Duration::from_secs(60);
const QUERY_TIMEOUT: Duration = Duration::from_secs(10);
const STOP_TIMEOUT: Duration = Duration::from_millis(200);
const MAX_DOCUMENT_BYTES: usize = 2 * 1024 * 1024;

type Key = (WorkspaceId, LspLanguage);

#[derive(Default)]
struct Slot {
    active: Option<Arc<Server>>,
    first_crash: Option<Instant>,
    blocked: bool,
}

struct Server {
    rpc: Rpc,
    // Serialize document changes with requests so positions always describe
    // the contents that were sent for that request.
    state: Arc<Mutex<ServerState>>,
    launch: Launch,
}

struct ServerState {
    ready: bool,
    documents: HashMap<String, Document>,
    next_version: i32,
    used: Instant,
}

struct Document {
    version: i32,
    text: String,
}

impl Server {
    async fn initialize(
        &self,
        workspace: &WorkspaceRef,
        language: LspLanguage,
        state: &mut ServerState,
    ) -> Result<Option<String>, String> {
        let root = file_uri(&workspace.display_root)?;
        let mut options = if language == LspLanguage::Typescript {
            json!({"disableAutomaticTypingAcquisition": true})
        } else {
            Value::Null
        };
        if let Some(path) = &self.launch.tsserver {
            options["tsserver"] = json!({"path": path});
        }
        let response = self.rpc.request("initialize", json!({
            "processId": std::process::id(),
            "rootUri": root,
            "workspaceFolders": [{"uri": root, "name": workspace.name}],
            "capabilities": {
                "general": {"positionEncodings": ["utf-16"]},
                "workspace": {"workspaceFolders": true, "configuration": true, "workspaceEdit": {"documentChanges": true, "failureHandling": "transactional"}},
                "textDocument": {"publishDiagnostics": {"versionSupport": true}},
            },
            "initializationOptions": options,
        })).await?;
        let response: InitializeResult =
            serde_json::from_value(response).map_err(|error| error.to_string())?;
        if response
            .capabilities
            .position_encoding
            .is_some_and(|encoding| encoding != PositionEncodingKind::UTF16)
        {
            return Err("The language server selected an unsupported position encoding".into());
        }
        self.rpc.notify("initialized", json!({})).await?;
        self.rpc
            .notify("workspace/didChangeConfiguration", json!({"settings": {}}))
            .await?;
        state.ready = true;
        Ok(response.server_info.and_then(|info| info.version))
    }

    async fn sync_document(
        &self,
        state: &mut ServerState,
        path: &Path,
        text: String,
    ) -> Result<(String, i32), String> {
        if text.len() > MAX_DOCUMENT_BYTES {
            return Err("File exceeds the LSP document size limit".into());
        }
        let uri = file_uri(path)?;
        let previous = state.documents.get(&uri);
        if let Some(document) = previous
            && document.text == text
        {
            return Ok((uri, document.version));
        }
        let first = previous.is_none();
        let version = state.next_version;
        state.next_version = version
            .checked_add(1)
            .ok_or("LSP document version exhausted")?;
        self.rpc.publications.expect(&uri, version, first);
        // Use full text. Servers that advertise incremental sync also accept
        // a full replacement with an omitted range.
        let sent = if first {
            let (_, language_id) = language_id(path).ok_or("Unsupported LSP language")?;
            self.rpc
                .notify(
                    "textDocument/didOpen",
                    json!({"textDocument": {
                        "uri": uri, "languageId": language_id, "version": version, "text": text,
                    }}),
                )
                .await
        } else {
            self.rpc
                .notify(
                    "textDocument/didChange",
                    json!({
                        "textDocument": {"uri": uri, "version": version},
                        "contentChanges": [{"text": text}],
                    }),
                )
                .await
        };
        sent?;
        state
            .documents
            .insert(uri.clone(), Document { version, text });
        Ok((uri, version))
    }

    async fn close_document(&self, state: &mut ServerState, uri: &str) {
        if state.documents.remove(uri).is_some() {
            self.rpc.publications.remove(uri);
            let _ = self
                .rpc
                .notify(
                    "textDocument/didClose",
                    json!({"textDocument": {"uri": uri}}),
                )
                .await;
        }
    }

    async fn graceful_stop(&self) {
        let mut state = self.state.lock().await;
        let uris: Vec<_> = state.documents.keys().cloned().collect();
        for uri in uris {
            self.close_document(&mut state, &uri).await;
        }
        if state.ready {
            let _ = self.rpc.request("shutdown", Value::Null).await;
            let _ = self.rpc.notify("exit", Value::Null).await;
        }
    }

    fn check_edit_versions(state: &ServerState, response: &Value) -> Result<(), String> {
        let Some(edits) = response["documentChanges"].as_array() else {
            return Ok(());
        };
        for edit in edits {
            let id = &edit["textDocument"];
            let Some(version) = id["version"].as_i64() else {
                continue;
            };
            let uri = normalize_uri(id["uri"].as_str().ok_or("Missing LSP edit URI")?)?;
            if state
                .documents
                .get(&uri)
                .is_none_or(|doc| i64::from(doc.version) != version)
            {
                return Err(format!("Stale LSP document version for {uri}"));
            }
        }
        Ok(())
    }
}

#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct TestLaunch {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub path: PathBuf,
}

pub struct LspManager {
    weak: Weak<Self>,
    host: Arc<dyn CodeHost>,
    supervisor: Arc<ProcessSupervisor>,
    settings: RwLock<LspSettings>,
    slots: Mutex<HashMap<Key, Slot>>,
    /// How often each workspace was closed: a request that began before a close
    /// starts no server after it.
    closes: std::sync::Mutex<HashMap<WorkspaceId, u64>>,
    events: mpsc::UnboundedSender<CodeEvent>,
    install_lock: Mutex<()>,
    test_launch: std::sync::OnceLock<TestLaunch>,
}

impl LspManager {
    pub fn new(
        host: Arc<dyn CodeHost>,
        supervisor: Arc<ProcessSupervisor>,
        settings: LspSettings,
    ) -> Arc<Self> {
        let (events, mut pending) = mpsc::unbounded_channel::<CodeEvent>();
        let event_host = Arc::clone(&host);
        tokio::spawn(async move {
            while let Some(event) = pending.recv().await {
                event_host.publish(event);
            }
        });
        let manager = Arc::new_cyclic(|weak| Self {
            weak: weak.clone(),
            host,
            supervisor,
            settings: RwLock::new(settings),
            slots: Mutex::new(HashMap::new()),
            closes: std::sync::Mutex::default(),
            events,
            install_lock: Mutex::new(()),
            test_launch: std::sync::OnceLock::new(),
        });
        let weak = Arc::downgrade(&manager);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(100));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                let Some(manager) = weak.upgrade() else { break };
                manager.stop_idle().await;
            }
        });
        manager
    }

    fn config(&self) -> LspSettings {
        self.settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub async fn configure(&self, settings: LspSettings) {
        let mut slots = self.slots.lock().await;
        let can_run = settings.enabled && settings.max_servers.get() > 0;
        *self
            .settings
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = settings;
        if !can_run {
            self.stop_matching(&mut slots, |_| true).await;
        }
    }

    fn emit(
        &self,
        key: &Key,
        state: LspServerState,
        launch: Option<&Launch>,
        version: Option<String>,
        error: Option<String>,
    ) {
        let _ = self.events.send(CodeEvent::LspStatus {
            workspace_id: key.0.clone(),
            language: key.1,
            state,
            server_path: launch.map(|launch| launch.path.to_string_lossy().into_owned()),
            version: version.or_else(|| launch.and_then(|launch| launch.version.clone())),
            error,
        });
    }

    async fn discover(
        &self,
        workspace: Option<&WorkspaceRef>,
        language: LspLanguage,
    ) -> Result<Option<Launch>, String> {
        if let Some(test) = self.test_launch.get() {
            return Ok(Some(Launch {
                program: test.program.clone(),
                args: test.args.clone(),
                path: test.path.clone(),
                version: None,
                artifacts: Vec::new(),
                tsserver: None,
            }));
        }
        if let Some(launch) = path_launch(language, workspace, &self.supervisor).await? {
            return Ok(Some(launch));
        }
        match install::catalog(language) {
            Some(entry) => installed_launch(&self.host.profile_root(), entry),
            None => Ok(None),
        }
    }

    #[doc(hidden)]
    pub fn set_test_launch(&self, launch: TestLaunch) -> bool {
        self.test_launch.set(launch).is_ok()
    }

    #[doc(hidden)]
    pub async fn discover_test_path(
        &self,
        workspace: Option<&WorkspaceRef>,
        language: LspLanguage,
    ) -> Result<Option<PathBuf>, String> {
        Ok(self
            .discover(workspace, language)
            .await?
            .map(|launch| launch.path))
    }

    async fn get(
        &self,
        workspace: &WorkspaceRef,
        language: LspLanguage,
    ) -> Result<(Key, Arc<Server>), String> {
        let key = (workspace.id.clone(), language);
        let closes = self.closes_of(&workspace.id);
        {
            let mut slots = self.slots.lock().await;
            if let Some(server) = self.existing(&mut slots, &key)? {
                return Ok((key, server));
            }
        }
        let discovered = self.discover(Some(workspace), language).await;
        let mut slots = self.slots.lock().await;
        if self.closes_of(&workspace.id) != closes {
            return Err("Workspace is closed".into());
        }
        if let Some(server) = self.existing(&mut slots, &key)? {
            return Ok((key, server));
        }
        let launch = match discovered {
            Ok(Some(launch)) => launch,
            Ok(None) => {
                let error = missing(language);
                self.emit(
                    &key,
                    LspServerState::Missing,
                    None,
                    None,
                    Some(error.clone()),
                );
                return Err(error);
            }
            Err(error) => {
                self.emit(
                    &key,
                    LspServerState::Missing,
                    None,
                    None,
                    Some(error.clone()),
                );
                return Err(error);
            }
        };
        let count = slots.values().filter(|slot| slot.active.is_some()).count() as u64;
        let limit = self.config().max_servers.get();
        for _ in limit..=count {
            let oldest = slots
                .iter()
                .filter_map(|(key, slot)| idle_candidate(slot).map(|used| (key.clone(), used)))
                .min_by_key(|(_, used)| *used);
            let Some((oldest, _)) = oldest else {
                return Err("All LSP slots are busy; retry when a request finishes".into());
            };
            self.stop_server(&mut slots, &oldest).await;
        }
        self.emit(&key, LspServerState::Starting, Some(&launch), None, None);
        let spec = LongLivedSpec::lsp(
            key.0.as_str(),
            language_name(language),
            launch.program.to_string_lossy(),
            launch.args.clone(),
        )
        .with_cwd(workspace.display_root.clone())
        .with_restart(RestartPolicy::never());
        let process = match self.supervisor.spawn_long_lived(spec) {
            Ok(process) => process,
            Err(error) => {
                let error = error.to_string();
                self.fail(&mut slots, &key, Some(&launch), error.clone());
                return Err(error);
            }
        };
        let pid = process.pid();
        let rpc = match Rpc::new(process) {
            Ok(rpc) => rpc,
            Err(error) => {
                self.fail(&mut slots, &key, Some(&launch), error.clone());
                return Err(error);
            }
        };
        self.host.record_process(json!({
            "kind": "lsp", "operation": "launch", "server_id": server_id(language),
            "workspace_id": key.0, "version": launch.version, "artifacts": launch.artifacts, "pid": pid,
        }));
        let server = Arc::new(Server {
            rpc,
            launch,
            state: Arc::new(Mutex::new(ServerState {
                ready: false,
                documents: HashMap::new(),
                next_version: 1,
                used: Instant::now(),
            })),
        });
        slots.entry(key.clone()).or_default().active = Some(Arc::clone(&server));
        let closed = server.rpc.closed.clone();
        let weak_server = Arc::downgrade(&server);
        let weak_manager = self.weak.clone();
        let watch_key = key.clone();
        tokio::spawn(async move {
            closed.cancelled().await;
            if let Some(manager) = weak_manager.upgrade()
                && let Some(server) = weak_server.upgrade()
            {
                manager
                    .fail_active(&watch_key, &server, "Language server exited".into())
                    .await;
            }
        });
        // Initialization outlives a timed-out diagnostics snapshot. Future
        // callers wait for the same initialization instead of sending it twice.
        let workspace = workspace.clone();
        let initialization = Arc::clone(&server);
        let mut state = Arc::clone(&server.state).lock_owned().await;
        let weak_manager = self.weak.clone();
        let initialize_key = key.clone();
        tokio::spawn(async move {
            let result = tokio::time::timeout(
                QUERY_TIMEOUT,
                initialization.initialize(&workspace, language, &mut state),
            )
            .await;
            let Some(manager) = weak_manager.upgrade() else {
                return;
            };
            match result {
                Ok(Ok(version)) => {
                    // State is still locked so Ready is observed before a query.
                    manager.emit(
                        &initialize_key,
                        LspServerState::Ready,
                        Some(&initialization.launch),
                        version,
                        None,
                    );
                }
                Ok(Err(error)) => {
                    initialization.rpc.closed.cancel();
                    drop(state);
                    manager
                        .fail_active(&initialize_key, &initialization, error)
                        .await;
                }
                Err(_) => {
                    initialization.rpc.closed.cancel();
                    drop(state);
                    manager
                        .fail_active(
                            &initialize_key,
                            &initialization,
                            "LSP initialization timed out".into(),
                        )
                        .await;
                }
            }
        });
        Ok((key, server))
    }

    fn existing(
        &self,
        slots: &mut HashMap<Key, Slot>,
        key: &Key,
    ) -> Result<Option<Arc<Server>>, String> {
        let settings = self.config();
        if !settings.enabled {
            return Err("LSP is disabled in Settings".into());
        }
        if settings.max_servers.get() == 0 {
            return Err("LSP server limit is zero. Increase max_servers in Settings.".into());
        }
        if let Some(server) = slots.get(key).and_then(|slot| slot.active.clone())
            && server.rpc.closed.is_cancelled()
        {
            self.fail(
                slots,
                key,
                Some(&server.launch),
                "Language server exited".into(),
            );
        }
        let slot = slots.entry(key.clone()).or_default();
        if slot.blocked {
            return Err(
                "Language server crashed twice in 60 seconds. Retry it in Settings (lsp/install)."
                    .into(),
            );
        }
        Ok(slot.active.clone())
    }

    fn fail(
        &self,
        slots: &mut HashMap<Key, Slot>,
        key: &Key,
        launch: Option<&Launch>,
        reason: String,
    ) {
        self.supervisor.close(&process_key(key));
        let slot = slots.entry(key.clone()).or_default();
        if let Some(active) = slot.active.take() {
            active.rpc.closed.cancel();
        }
        if slot
            .first_crash
            .is_some_and(|first| first.elapsed() < CRASH_WINDOW)
        {
            slot.blocked = true;
        } else {
            slot.first_crash = Some(Instant::now());
        }
        self.emit(key, LspServerState::Failed, launch, None, Some(reason));
    }

    async fn fail_active(&self, key: &Key, server: &Arc<Server>, reason: String) {
        let mut slots = self.slots.lock().await;
        if active_is(&slots, key, server) {
            self.fail(&mut slots, key, Some(&server.launch), reason);
        }
    }

    async fn stop_server(&self, slots: &mut HashMap<Key, Slot>, key: &Key) {
        if let Some(server) = slots.get(key).and_then(|slot| slot.active.as_ref()) {
            // Keep the slot reserved until its Job is closed.
            let _ = tokio::time::timeout(STOP_TIMEOUT, server.graceful_stop()).await;
            self.supervisor.close(&process_key(key));
            server.rpc.closed.cancel();
            self.emit(
                key,
                LspServerState::Stopped,
                Some(&server.launch),
                None,
                None,
            );
        }
        if let Some(slot) = slots.get_mut(key) {
            slot.active = None;
        }
    }

    async fn stop_idle(&self) {
        let idle = Duration::from_secs(self.config().idle_stop_s.get());
        let mut slots = self.slots.lock().await;
        let expired: Vec<_> = slots
            .iter()
            .filter(|(_, slot)| idle_candidate(slot).is_some_and(|used| used.elapsed() >= idle))
            .map(|(key, _)| key.clone())
            .collect();
        for key in expired {
            self.stop_server(&mut slots, &key).await;
        }
    }

    async fn stop_matching(
        &self,
        slots: &mut HashMap<Key, Slot>,
        predicate: impl Fn(&Key) -> bool,
    ) {
        let keys: Vec<_> = slots.keys().filter(|key| predicate(key)).cloned().collect();
        for key in keys {
            self.stop_server(slots, &key).await;
            slots.remove(&key);
        }
    }

    fn closes_of(&self, id: &WorkspaceId) -> u64 {
        let closes = self
            .closes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        closes.get(id).copied().unwrap_or(0)
    }

    pub async fn close_workspace(&self, id: &WorkspaceId) {
        *self
            .closes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(id.clone())
            .or_default() += 1;
        self.stop_matching(&mut *self.slots.lock().await, |key| &key.0 == id)
            .await;
    }

    pub async fn shutdown(&self) {
        let mut slots = self.slots.lock().await;
        self.settings
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .enabled = false;
        self.stop_matching(&mut slots, |_| true).await;
    }

    /// Whether a server runs or is being installed.
    pub fn busy(&self) -> bool {
        self.install_lock.try_lock().is_err()
            || self.slots.try_lock().map_or(true, |slots| {
                slots.values().any(|slot| slot.active.is_some())
            })
    }

    /// Reports to `workspaces` while it downloads.
    pub async fn install(
        &self,
        language: LspLanguage,
        workspaces: &[WorkspaceId],
    ) -> Result<LspInstallResult, InstallError> {
        let _install = self.install_lock.lock().await;
        let found = self.discover(None, language).await;
        let mut downloaded = false;
        let result = async {
            if let Some(launch) =
                found.map_err(|message| InstallError::new(InstallErrorCode::NotFound, message))?
            {
                return Ok(launch);
            }
            let entry = install::catalog(language)
                .ok_or_else(|| InstallError::new(InstallErrorCode::NotFound, missing(language)))?;
            self.install_status(workspaces, language, LspServerState::Starting, None, None)
                .await;
            let profile = self.host.profile_root();
            install::install(&profile, entry, &self.host).await?;
            downloaded = true;
            installed_launch(&profile, entry)
                .map_err(|error| InstallError::new(InstallErrorCode::NotFound, error))?
                .ok_or_else(|| {
                    InstallError::new(
                        InstallErrorCode::Internal,
                        "Verified LSP entry point is missing",
                    )
                })
        }
        .await;
        let launch = match result {
            Ok(launch) => launch,
            Err(error) => {
                let state = if error.code == InstallErrorCode::NotFound {
                    LspServerState::Missing
                } else {
                    LspServerState::Failed
                };
                self.install_status(
                    workspaces,
                    language,
                    state,
                    None,
                    Some(error.message.clone()),
                )
                .await;
                return Err(error);
            }
        };
        {
            let mut slots = self.slots.lock().await;
            for ((_, entry_language), slot) in slots.iter_mut() {
                if *entry_language == language {
                    slot.first_crash = None;
                    slot.blocked = false;
                }
            }
        }
        self.install_status(
            workspaces,
            language,
            LspServerState::Stopped,
            Some(&launch),
            None,
        )
        .await;
        Ok(LspInstallResult {
            language,
            path: launch.path.to_string_lossy().into_owned(),
            downloaded,
            version: launch.version.unwrap_or_else(|| "unknown".into()),
            artifacts: launch.artifacts,
        })
    }

    async fn install_status(
        &self,
        workspaces: &[WorkspaceId],
        language: LspLanguage,
        state: LspServerState,
        launch: Option<&Launch>,
        error: Option<String>,
    ) {
        // Installation is profile-wide. Only send workspace notifications
        // where there is no active server to report its own running state.
        let slots = self.slots.lock().await;
        for workspace in workspaces {
            let key = (workspace.clone(), language);
            if slots.get(&key).is_none_or(|slot| slot.active.is_none()) {
                self.emit(&key, state, launch, None, error.clone());
            }
        }
    }
}

impl Drop for LspManager {
    fn drop(&mut self) {
        for (key, slot) in self.slots.get_mut() {
            if let Some(server) = &slot.active {
                self.supervisor.close(&process_key(key));
                server.rpc.closed.cancel();
            }
        }
    }
}

fn active_is(slots: &HashMap<Key, Slot>, key: &Key, server: &Arc<Server>) -> bool {
    slots
        .get(key)
        .and_then(|slot| slot.active.as_ref())
        .is_some_and(|active| Arc::ptr_eq(server, active))
}

fn idle_candidate(slot: &Slot) -> Option<Instant> {
    let server = slot.active.as_ref()?;
    if Arc::strong_count(server) > 1 || server.rpc.closed.is_cancelled() {
        return None;
    }
    let state = server.state.try_lock().ok()?;
    Some(state.used)
}

fn process_key(key: &Key) -> ProcessKey {
    ProcessKey::Lsp {
        workspace_id: key.0.as_str().into(),
        language: language_name(key.1).into(),
    }
}

fn missing(language: LspLanguage) -> String {
    if language == LspLanguage::Rust {
        "rust-analyzer was not found on PATH or in the active rustup toolchain. Configure it in your Rust toolchain.".into()
    } else {
        format!(
            "{} is missing. Open Settings > LSP to approve the pinned installation.",
            server_id(language)
        )
    }
}

impl LspManager {
    pub async fn request(
        &self,
        workspace: &WorkspaceRef,
        request: LspRequest,
    ) -> Result<Value, String> {
        tokio::time::timeout(QUERY_TIMEOUT, async {
            let (_, server) = self.get(workspace, request.language).await?;
            let mut state = server.state.lock().await;
            if !state.ready {
                return Err("Language server initialization failed".into());
            }
            state.used = Instant::now();
            if let Some((path, text)) = request.document {
                server.sync_document(&mut state, &path, text).await?;
            }
            let result = server.rpc.request(&request.method, request.params).await;
            state.used = Instant::now();
            let result = result?;
            if request.method == "textDocument/rename" && !result.is_null() {
                serde_json::from_value::<WorkspaceEdit>(result.clone())
                    .map_err(|e| e.to_string())?;
                Server::check_edit_versions(&state, &result)?;
            }
            Ok(result)
        })
        .await
        .map_err(|_| "Language server request timed out".to_owned())?
    }

    pub async fn diagnostics(
        &self,
        workspace: &WorkspaceRef,
        path: &Path,
        text: String,
    ) -> Result<Vec<Diagnostic>, String> {
        tokio::time::timeout(QUERY_TIMEOUT, async {
            let (language, _) = language_id(path).ok_or("Unsupported LSP language")?;
            let (_, server) = self.get(workspace, language).await?;
            let mut changed = server.rpc.publications.subscribe();
            let (uri, version) = {
                let mut state = server.state.lock().await;
                if !state.ready {
                    return Err("Language server initialization failed".into());
                }
                state.used = Instant::now();
                server.sync_document(&mut state, path, text).await?
            };
            let result = loop {
                match server.rpc.publications.get(&uri, version) {
                    Some(report) if report.diagnostics.is_some() => {
                        break Ok(report.diagnostics.unwrap_or_default());
                    }
                    None => {
                        break Err("LSP document changed while waiting for diagnostics".into());
                    }
                    _ => {}
                }
                tokio::select! {
                    () = server.rpc.closed.cancelled() => break Err("LSP connection closed".into()),
                    result = changed.changed() => result.map_err(|_| "LSP connection closed")?,
                }
            };
            server.state.lock().await.used = Instant::now();
            result
        })
        .await
        .map_err(|_| "Language server diagnostics timed out".to_owned())?
    }

    pub async fn close_document(&self, workspace: &WorkspaceRef, path: &Path) {
        let Some((language, _)) = language_id(path) else {
            return;
        };
        let Ok(uri) = file_uri(path) else { return };
        let server = self
            .slots
            .lock()
            .await
            .get(&(workspace.id.clone(), language))
            .and_then(|slot| slot.active.clone());
        if let Some(server) = server {
            let mut state = server.state.lock().await;
            server.close_document(&mut state, &uri).await;
        }
    }

    pub fn attach_diagnostics(&self) -> bool {
        let config = self.config();
        config.enabled && config.attach_diagnostics
    }

    pub async fn sync_existing(&self, workspace: &WorkspaceRef, path: &Path, text: String) {
        let Some((language, _)) = language_id(path) else {
            return;
        };
        let server = self
            .slots
            .lock()
            .await
            .get(&(workspace.id.clone(), language))
            .and_then(|slot| slot.active.clone());
        if let Some(server) = server {
            let mut state = server.state.lock().await;
            if state.ready {
                let _ = server.sync_document(&mut state, path, text).await;
            }
        }
    }
}
