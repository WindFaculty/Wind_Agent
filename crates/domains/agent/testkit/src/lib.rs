//! What the tests of the agent need: a workspace on disk, the real services of
//! a session and a model that follows a script.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::stream::{self, BoxStream};
use serde_json::Value;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use windagent_agent::session::{Session, SessionParams};
use windagent_agent_api::sink::MemorySink;
use windagent_disk::ProfileRoot;
use windagent_gateway::{
    FinishReason, GatewayError, ModelEvent, ModelGateway, ModelRequest, Usage,
};
use windagent_session_api::{SessionUpdate, SessionUpdateNotification, TurnState};
use windagent_types::ModelRef;
use windagent_workspace::registry::WorkspaceRegistry;
use windagent_workspace_api::Workspace;

pub struct Fixture {
    _dir: TempDir,
    pub workspace: Arc<dyn Workspace>,
    /// The same workspace with everything the engine can do.
    pub engine: Arc<windagent_workspace::Workspace>,
    pub log_path: PathBuf,
}

impl Fixture {
    #[must_use]
    pub fn temp_root(&self) -> &Path {
        self._dir.path()
    }
}

pub fn fixture(files: &[(&str, &str)]) -> Fixture {
    let dir = tempfile::tempdir().expect("temp dir");
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).expect("repo dir");
    for (path, content) in files {
        let target = repo.join(path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).expect("parent dir");
        }
        std::fs::write(&target, content).expect("write fixture");
    }
    let profile = ProfileRoot::new(dir.path().join("profile"));
    let registry = WorkspaceRegistry::new(profile);
    let workspace = registry.open(&repo).expect("open workspace");
    let log_path = dir.path().join("session.jsonl");
    Fixture {
        _dir: dir,
        workspace: workspace.clone(),
        engine: workspace,
        log_path,
    }
}

/// The rules, skills and memory a real host gives a session.
pub fn services() -> windagent_agent_api::SessionServices {
    windagent_agent_api::SessionServices {
        policy: Arc::new(windagent_policy::BuiltinPolicy),
        skills: Arc::new(windagent_skill::SkillFiles),
        memories: Arc::new(windagent_memory::MemoryFiles),
        logs: Arc::new(windagent_session_store::LogFiles),
        tools: Arc::new(windagent_toolset::Builtin),
    }
}

pub fn model_ref(model: &str) -> ModelRef {
    ModelRef {
        provider_id: windagent_types::ProviderId::from("mock"),
        model_id: windagent_types::ModelId::from(model),
    }
}

pub async fn new_session(fixture: &Fixture, model: &str) -> (Arc<Session>, Arc<MemorySink>) {
    let sink = Arc::new(MemorySink::new());
    let session = Session::create(SessionParams {
        services: services(),
        workspace: fixture.workspace.clone(),
        model_ref: model_ref(model),
        title: Some("test".to_string()),
        kind: windagent_session_api::log::SessionKind::Main,
        parent_session_id: None,
        sink: sink.clone(),
        workspace_sink: Arc::new(windagent_agent_api::sink::MemoryWorkspaceSink::new()),
        log_path: Some(fixture.log_path.clone()),
        log_dir: None,
        record_workspace_id: None,
        context_window: Some(128_000),
        max_steps: None,
        summary_model: None,
        mode: None,
        context: None,
    })
    .await
    .expect("create session");
    (session, sink)
}

pub enum Script {
    Events(Vec<Result<ModelEvent, GatewayError>>),
    Stall,
}

#[derive(Clone, Default)]
pub struct ScriptedGateway {
    scripts: Arc<Mutex<VecDeque<Script>>>,
    requests: Arc<Mutex<Vec<ModelRequest>>>,
    cancel_seen: Arc<AtomicBool>,
    auto_resolutions: Arc<Mutex<VecDeque<Result<windagent_gateway::AutoResolution, GatewayError>>>>,
    auto_calls: Arc<AtomicUsize>,
}

impl ScriptedGateway {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&self, events: Vec<Result<ModelEvent, GatewayError>>) {
        self.scripts
            .lock()
            .expect("scripts")
            .push_back(Script::Events(events));
    }

    pub fn push_auto(&self, resolution: Result<windagent_gateway::AutoResolution, GatewayError>) {
        self.auto_resolutions
            .lock()
            .expect("auto resolutions")
            .push_back(resolution);
    }

    #[must_use]
    pub fn auto_call_count(&self) -> usize {
        self.auto_calls.load(Ordering::SeqCst)
    }

    pub fn stall(&self) {
        self.scripts
            .lock()
            .expect("scripts")
            .push_back(Script::Stall);
    }

    #[must_use]
    pub fn requests(&self) -> Vec<ModelRequest> {
        self.requests.lock().expect("requests").clone()
    }

    #[must_use]
    pub fn call_count(&self) -> usize {
        self.requests.lock().expect("requests").len()
    }

    #[must_use]
    pub fn cancel_seen(&self) -> bool {
        self.cancel_seen.load(Ordering::SeqCst)
    }
}

impl ModelGateway for ScriptedGateway {
    fn stream(
        &self,
        req: ModelRequest,
        cancel: CancellationToken,
    ) -> impl futures_util::Stream<Item = Result<ModelEvent, GatewayError>> + Send + 'static {
        self.requests.lock().expect("requests").push(req);
        let script = self
            .scripts
            .lock()
            .expect("scripts")
            .pop_front()
            .unwrap_or(Script::Events(vec![Ok(ModelEvent::Finish {
                reason: FinishReason::Stop,
            })]));
        let cancel_seen = Arc::clone(&self.cancel_seen);
        match script {
            Script::Events(events) => {
                let stream: BoxStream<'static, Result<ModelEvent, GatewayError>> =
                    Box::pin(stream::iter(events));
                stream
            }
            Script::Stall => {
                let watcher = Arc::clone(&cancel_seen);
                let watched = cancel.clone();
                tokio::spawn(async move {
                    watched.cancelled().await;
                    watcher.store(true, Ordering::SeqCst);
                });
                let stream = stream::unfold((cancel_seen, cancel), |(seen, cancel)| async move {
                    cancel.cancelled().await;
                    seen.store(true, Ordering::SeqCst);
                    None::<(
                        Result<ModelEvent, GatewayError>,
                        (Arc<AtomicBool>, CancellationToken),
                    )>
                });
                let stream: BoxStream<'static, Result<ModelEvent, GatewayError>> = Box::pin(stream);
                stream
            }
        }
    }

    fn resolve_auto(
        &self,
        _input: windagent_gateway::AutoResolveInput,
    ) -> impl std::future::Future<Output = Result<windagent_gateway::AutoResolution, GatewayError>> + Send
    {
        self.auto_calls.fetch_add(1, Ordering::SeqCst);
        let result = self
            .auto_resolutions
            .lock()
            .expect("auto resolutions")
            .pop_front()
            .unwrap_or_else(|| {
                Err(GatewayError::Client {
                    status: 400,
                    body: "Không có model nào phù hợp cho chế độ tự động (Auto).".to_string(),
                })
            });
        std::future::ready(result)
    }
}

pub fn ok(event: ModelEvent) -> Result<ModelEvent, GatewayError> {
    Ok(event)
}

pub fn text_reply(text: &str) -> Vec<Result<ModelEvent, GatewayError>> {
    vec![
        ok(ModelEvent::TextDelta(text.to_string())),
        ok(ModelEvent::Finish {
            reason: FinishReason::Stop,
        }),
    ]
}

pub fn tool_calls(calls: &[(&str, Value)]) -> Vec<Result<ModelEvent, GatewayError>> {
    let mut events = Vec::new();
    for (index, (name, args)) in calls.iter().enumerate() {
        let index = index as u32;
        events.push(ok(ModelEvent::ToolCallStart {
            index,
            id: format!("call-{index}-{name}"),
            name: name.to_string(),
        }));
        events.push(ok(ModelEvent::ToolCallArgsDelta {
            index,
            delta: args.to_string(),
        }));
    }
    events.push(ok(ModelEvent::Finish {
        reason: FinishReason::ToolCalls,
    }));
    events
}

pub fn usage(input: u64, output: u64) -> ModelEvent {
    ModelEvent::Usage(Usage {
        input,
        output,
        reasoning: None,
        cache_read: None,
        cache_write: None,
    })
}

pub fn request_text(request: &ModelRequest) -> String {
    let mut text = String::new();
    for message in &request.messages {
        for part in &message.parts {
            match part {
                windagent_gateway::Part::Text(value) => {
                    text.push_str(value);
                    text.push('\n');
                }
                windagent_gateway::Part::ToolResult { content, .. } => {
                    text.push_str(content);
                    text.push('\n');
                }
                windagent_gateway::Part::ToolCall {
                    name,
                    arguments_json,
                    ..
                } => {
                    text.push_str(name);
                    text.push_str(arguments_json);
                    text.push('\n');
                }
                windagent_gateway::Part::Reasoning { text: value, .. } => {
                    text.push_str(value);
                    text.push('\n');
                }
                windagent_gateway::Part::Image { .. } => {}
            }
        }
    }
    text
}

pub fn session_updates(sink: &MemorySink) -> Vec<SessionUpdateNotification> {
    sink.updates()
}

#[derive(Clone)]
pub struct PermissionEvent {
    pub request_id: String,
    pub token: String,
    pub tool_call_id: String,
    pub category: String,
}

pub fn permission_events(sink: &MemorySink) -> Vec<PermissionEvent> {
    sink.updates()
        .into_iter()
        .filter_map(|notification| match notification.update {
            SessionUpdate::PermissionRequested {
                request_id,
                approval_token,
                tool_call_id,
                category,
                ..
            } => Some(PermissionEvent {
                request_id: request_id.to_string(),
                token: approval_token,
                tool_call_id: tool_call_id.to_string(),
                category: format!("{category:?}"),
            }),
            _ => None,
        })
        .collect()
}

pub fn permission_categories(sink: &MemorySink) -> Vec<String> {
    permission_events(sink)
        .into_iter()
        .map(|event| event.category)
        .collect()
}

pub fn turn_completed(sink: &MemorySink) -> Vec<(TurnState, String)> {
    sink.updates()
        .into_iter()
        .filter_map(|notification| match notification.update {
            SessionUpdate::TurnCompleted {
                state, stop_reason, ..
            } => Some((state, stop_reason)),
            _ => None,
        })
        .collect()
}

pub async fn wait_for<F: Fn() -> bool>(timeout: Duration, predicate: F) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    while tokio::time::Instant::now() < deadline {
        if predicate() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    predicate()
}

pub fn read_jsonl(path: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// A tool whose completion waits for a release signal, used by the model-switch
/// test.
pub struct GateTool {
    manifest: windagent_agent_api::tool::ToolManifest,
    pub started: Arc<tokio::sync::Notify>,
    pub release: Arc<tokio::sync::Notify>,
}

impl Default for GateTool {
    fn default() -> Self {
        Self::new()
    }
}

impl GateTool {
    #[must_use]
    pub fn new() -> Self {
        Self {
            manifest: windagent_agent_api::tool::ToolManifest {
                name: "gate".to_string(),
                description: "Test gate".to_string(),
                parameters: serde_json::json!({"type": "object", "additionalProperties": false}),
                kind: windagent_session_api::ToolKind::Other,
                default_policy: windagent_agent_api::tool::DefaultPolicy::Auto,
            },
            started: Arc::new(tokio::sync::Notify::new()),
            release: Arc::new(tokio::sync::Notify::new()),
        }
    }
}

impl windagent_agent_api::tool::Tool for GateTool {
    fn manifest(&self) -> &windagent_agent_api::tool::ToolManifest {
        &self.manifest
    }

    fn execute<'a>(
        &'a self,
        _ctx: &'a windagent_agent_api::tool::ToolContext,
        _args: Value,
    ) -> futures_util::future::BoxFuture<'a, windagent_agent_api::tool::ToolOutcome> {
        let started = Arc::clone(&self.started);
        let release = Arc::clone(&self.release);
        Box::pin(async move {
            started.notify_one();
            release.notified().await;
            windagent_agent_api::tool::ToolOutcome::ok("released")
        })
    }
}

pub fn count_tool_results(request: &ModelRequest) -> usize {
    request
        .messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .filter(|part| matches!(part, windagent_gateway::Part::ToolResult { .. }))
        .count()
}

pub fn unique_counter() -> Arc<AtomicUsize> {
    Arc::new(AtomicUsize::new(0))
}
