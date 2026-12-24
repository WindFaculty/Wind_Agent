//! A host that answers from a list, and folders to remember in.
#![allow(dead_code)]

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use windagent_memory::{
    FinishedSession, Memory, MemoryChange, MemoryConfig, MemoryHost, ModelCall, Said,
    TranscriptLine, add_entry,
};
use windagent_memory_api::{MemoryEntry, MemoryScope, MemorySettings, MemorySource};
use windagent_types::{ErrorCode, ModelRef, SafeU64, SessionId, WorkspaceId};

pub const WORKSPACE: &str = "ws-1";

pub struct Folders {
    pub root: tempfile::TempDir,
    pub user: PathBuf,
    pub workspace: PathBuf,
}

impl Folders {
    pub fn new() -> Self {
        let root = tempfile::tempdir().expect("temp dir");
        let user = root.path().join("profile/memory");
        let workspace = root.path().join("repo/.windagent/memory");
        std::fs::create_dir_all(&user).expect("user memory");
        std::fs::create_dir_all(&workspace).expect("workspace memory");
        Self {
            root,
            user,
            workspace,
        }
    }

    pub fn dir(&self, scope: MemoryScope) -> &Path {
        match scope {
            MemoryScope::User => &self.user,
            MemoryScope::Workspace => &self.workspace,
        }
    }

    pub fn add(&self, scope: MemoryScope, source: MemorySource, text: &str) -> MemoryEntry {
        add_entry(self.dir(scope), scope, text, None, source, false)
            .expect("seed entry")
            .0
    }
}

pub fn read(dir: &Path, name: &str) -> String {
    std::fs::read_to_string(dir.join(name)).unwrap_or_default()
}

pub fn model(id: &str) -> ModelRef {
    ModelRef {
        provider_id: "mock".into(),
        model_id: id.into(),
    }
}

pub fn user_says(seq: u64, text: &str) -> TranscriptLine {
    TranscriptLine {
        seq,
        said: Said::User(text.to_string()),
    }
}

/// Holds back the answer to a call whose system prompt starts this way.
pub struct Pause {
    pub system: &'static str,
    pub entered: Notify,
    pub release: Notify,
}

pub struct FakeHost {
    root: PathBuf,
    pub config: Mutex<MemoryConfig>,
    answers: Mutex<VecDeque<Result<String, String>>>,
    pub calls: Mutex<Vec<ModelCall>>,
    pub prompts: Mutex<Vec<String>>,
    pub changes: Mutex<Vec<(Option<WorkspaceId>, MemoryChange)>>,
    pub logs: Mutex<Vec<String>>,
    pub audits: Mutex<Vec<Value>>,
    pub pause: Option<Pause>,
}

impl FakeHost {
    pub fn new(folders: &Folders, answers: &[&str]) -> Self {
        let mut memory = MemorySettings {
            enabled: true,
            idle_after_s: SafeU64::saturating(0),
            ..MemorySettings::default()
        };
        memory.upkeep.enabled = true;
        memory.upkeep.only_when_changed = false;
        Self {
            root: folders.root.path().to_path_buf(),
            config: Mutex::new(MemoryConfig {
                memory,
                summary_model: Some(model("summary")),
                upkeep_timeout: Duration::from_secs(30),
            }),
            answers: Mutex::new(answers.iter().map(|text| Ok(text.to_string())).collect()),
            calls: Mutex::default(),
            prompts: Mutex::default(),
            changes: Mutex::default(),
            logs: Mutex::default(),
            audits: Mutex::default(),
            pause: None,
        }
    }

    pub fn pausing_at(mut self, system: &'static str) -> Self {
        self.pause = Some(Pause {
            system,
            entered: Notify::new(),
            release: Notify::new(),
        });
        self
    }

    pub fn fail_first(self, error: &str) -> Self {
        self.answers
            .lock()
            .unwrap()
            .push_front(Err(error.to_string()));
        self
    }

    pub fn answer(&self, text: impl Into<String>) {
        self.answers.lock().unwrap().push_back(Ok(text.into()));
    }

    fn next_answer(&self) -> Result<String, String> {
        let next = self.answers.lock().unwrap().pop_front();
        next.unwrap_or_else(|| Err("no answer left".to_string()))
    }

    pub fn open(self: &Arc<Self>) -> Arc<Memory> {
        let profile = windagent_disk::ProfileRoot::new(self.root.join("profile"));
        let db = Arc::new(windagent_db::Db::open(profile.library_db()).expect("open database"));
        Memory::open(db, profile, self.clone(), CancellationToken::new()).expect("open memory")
    }
}

impl MemoryHost for FakeHost {
    fn config(&self) -> MemoryConfig {
        self.config.lock().unwrap().clone()
    }

    fn workspace_root(&self, workspace: &WorkspaceId) -> Option<PathBuf> {
        (workspace.as_str() == WORKSPACE).then(|| self.root.join("repo"))
    }

    fn workspaces(&self) -> Vec<(WorkspaceId, PathBuf)> {
        vec![(WorkspaceId::new(WORKSPACE), self.root.join("repo"))]
    }

    fn reading_model(&self, model: ModelRef) -> BoxFuture<'_, Result<ModelRef, String>> {
        Box::pin(async move { Ok(model) })
    }

    fn complete<'a>(
        &'a self,
        call: ModelCall,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move {
            let pause = self
                .pause
                .as_ref()
                .filter(|pause| call.system.starts_with(pause.system));
            self.calls.lock().unwrap().push(call);
            if let Some(pause) = pause {
                pause.entered.notify_one();
                tokio::select! {
                    () = pause.release.notified() => {}
                    () = cancel.cancelled() => return Err("cancelled".to_string()),
                }
            }
            self.next_answer()
        })
    }

    fn upkeep_model<'a>(
        &'a self,
        chosen: Option<&'a ModelRef>,
    ) -> BoxFuture<'a, Result<ModelRef, ErrorCode>> {
        Box::pin(async move { Ok(chosen.cloned().unwrap_or_else(|| model("free"))) })
    }

    fn run_upkeep_prompt(
        &self,
        _model: ModelRef,
        prompt: String,
        _timeout: Duration,
    ) -> BoxFuture<'_, Result<String, ErrorCode>> {
        Box::pin(async move {
            self.prompts.lock().unwrap().push(prompt);
            self.next_answer().map_err(|_| ErrorCode::Timeout)
        })
    }

    fn changed<'a>(
        &'a self,
        workspace: Option<&'a WorkspaceId>,
        change: MemoryChange,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let change = (workspace.cloned(), change);
            self.changes.lock().unwrap().push(change);
        })
    }

    fn log(&self, event: &str, _data: Value) {
        self.logs.lock().unwrap().push(event.to_string());
    }

    fn audit(&self, data: Value) {
        self.audits.lock().unwrap().push(data);
    }
}

pub struct FakeSession {
    pub id: SessionId,
    pub root: PathBuf,
    pub lines: Vec<TranscriptLine>,
    pub idle: bool,
    pub published: Mutex<Vec<MemoryChange>>,
}

impl FakeSession {
    pub fn new(folders: &Folders, lines: Vec<TranscriptLine>) -> Arc<Self> {
        Arc::new(Self {
            id: SessionId::from("session-1"),
            root: folders.root.path().join("repo"),
            lines,
            idle: true,
            published: Mutex::default(),
        })
    }
}

impl FinishedSession for FakeSession {
    fn id(&self) -> &SessionId {
        &self.id
    }

    fn workspace_root(&self) -> PathBuf {
        self.root.clone()
    }

    fn is_background(&self) -> bool {
        false
    }

    fn is_idle(&self) -> bool {
        self.idle
    }

    fn transcript(&self) -> Option<Vec<TranscriptLine>> {
        Some(self.lines.clone())
    }

    fn publish(&self, changes: Vec<MemoryChange>) -> BoxFuture<'_, ()> {
        Box::pin(async move { self.published.lock().unwrap().extend(changes) })
    }
}

/// Waits, a moment at a time, until `done` says so.
pub async fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..500 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting: {what}");
}
