#![allow(dead_code)]

//! Shared helpers for the runtime-host end-to-end tests: a temp profile, a
//! scripted OpenAI-chat mock provider and a blocking stdio host client.

pub mod v4;

use std::{
    collections::VecDeque,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const FRAME_LIMIT: usize = 1_048_576;

// ---------------------------------------------------------------------------
// Profile and workspace fixtures
// ---------------------------------------------------------------------------

pub struct ProfileFixture {
    pub root: tempfile::TempDir,
}

impl ProfileFixture {
    pub fn new() -> Self {
        let root = tempfile::tempdir().expect("create profile temp dir");
        for directory in [
            root.path().join("config"),
            root.path().join("catalog"),
            root.path().join("logs"),
        ] {
            fs::create_dir_all(directory).expect("create profile directories");
        }
        Self { root }
    }

    pub fn root(&self) -> &Path {
        self.root.path()
    }

    /// Writes `catalog/models.user.json` with one provider/model per entry.
    pub fn write_catalog(&self, providers: &[(String, u16)]) {
        let mut provider_entries = Vec::new();
        let mut model_entries = Vec::new();
        for (id, port) in providers {
            provider_entries.push(json!({
                "id": id,
                "name": format!("Mock {id}"),
                "protocol": "openai_chat",
                "base_url": format!("http://127.0.0.1:{port}/v1"),
                "auth": "bearer",
                "include_usage": false,
            }));
            model_entries.push(json!({
                "provider_id": id,
                "model_id": id,
                "display_name": format!("Mock {id}"),
                "context_window": 128000,
                "max_output_tokens": 4096,
                "supports_tools": true,
                "supports_reasoning": false,
            }));
        }
        let catalog = json!({ "providers": provider_entries, "models": model_entries });
        fs::write(
            self.root().join("catalog").join("models.user.json"),
            serde_json::to_vec_pretty(&catalog).expect("encode catalog"),
        )
        .expect("write catalog");
    }
}

pub struct WorkspaceFixture {
    pub root: tempfile::TempDir,
}

impl WorkspaceFixture {
    pub fn new(files: &[(&str, &str)]) -> Self {
        let root = tempfile::tempdir().expect("create workspace temp dir");
        for (path, content) in files {
            let target = root.path().join(path);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).expect("create fixture directory");
            }
            fs::write(target, content).expect("write fixture file");
        }
        Self { root }
    }

    pub fn path(&self) -> &Path {
        self.root.path()
    }

    pub fn read(&self, path: &str) -> Vec<u8> {
        fs::read(self.root.path().join(path)).expect("read workspace file")
    }

    pub fn write(&self, path: &str, content: &str) {
        fs::write(self.root.path().join(path), content).expect("write workspace file");
    }
}

// ---------------------------------------------------------------------------
// Mock OpenAI-chat provider
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ToolCallSpec {
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone)]
pub enum MockStep {
    ToolCalls(Vec<ToolCallSpec>),
    ToolCallsWithUsage(Vec<ToolCallSpec>),
    Text(String),
    /// Sends one text delta and then never finishes the stream.
    Stall,
    /// Wait for a test to release the mock reply.
    WaitFor(Arc<AtomicBool>, String),
    /// Wait until the test publishes a tool-call list, then return it.
    ToolCallsWhen(Arc<std::sync::Mutex<Option<Vec<ToolCallSpec>>>>),
    /// Returns HTTP 500 with an error body.
    Error(String),
}

#[derive(Clone)]
struct MockState {
    steps: Arc<Mutex<Vec<MockStep>>>,
    authorization: Arc<Mutex<Option<String>>>,
    requests: Arc<Mutex<Vec<Value>>>,
}

pub struct MockProvider {
    pub port: u16,
    steps: Arc<Mutex<Vec<MockStep>>>,
    authorization: Arc<Mutex<Option<String>>>,
    requests: Arc<Mutex<Vec<Value>>>,
    shutdown: Arc<AtomicBool>,
    runtime: Option<tokio::runtime::Runtime>,
    handle: Option<tokio::task::JoinHandle<()>>,
}

impl MockProvider {
    pub fn start(steps: Vec<MockStep>) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind mock provider");
        listener
            .set_nonblocking(true)
            .expect("set mock listener non-blocking");
        let port = listener.local_addr().expect("mock address").port();
        let state = MockState {
            steps: Arc::new(Mutex::new(steps)),
            authorization: Arc::new(Mutex::new(None)),
            requests: Arc::new(Mutex::new(Vec::new())),
        };
        let steps = Arc::clone(&state.steps);
        let authorization = Arc::clone(&state.authorization);
        let requests = Arc::clone(&state.requests);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("mock runtime");
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_flag = Arc::clone(&shutdown);
        let app = Router::new()
            .route("/v1/chat/completions", post(chat_handler))
            .route("/v1/models", axum::routing::get(models_handler))
            .with_state(state);
        let handle = runtime.spawn(async move {
            let listener =
                tokio::net::TcpListener::from_std(listener).expect("adopt mock listener");
            let server = axum::serve(listener, app);
            tokio::spawn(async move {
                while !shutdown_flag.load(Ordering::SeqCst) {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            });
            let _ = server.await;
        });
        Self {
            port,
            steps,
            authorization,
            requests,
            shutdown,
            runtime: Some(runtime),
            handle: Some(handle),
        }
    }

    pub fn set_steps(&self, steps: Vec<MockStep>) {
        *self.steps.lock().expect("mock steps") = steps;
    }

    pub fn authorization_header(&self) -> Option<String> {
        self.authorization
            .lock()
            .expect("mock authorization")
            .clone()
    }

    pub fn requests(&self) -> Vec<Value> {
        self.requests.lock().expect("mock requests").clone()
    }
}

impl Drop for MockProvider {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(Duration::from_millis(200));
        }
    }
}

async fn models_handler(headers: HeaderMap) -> Response {
    if headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("bad-key"))
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    axum::Json(json!({
        "data": [{ "id": "mock", "context_length": 128000, "supports_tools": true }]
    }))
    .into_response()
}

async fn chat_handler(State(state): State<MockState>, headers: HeaderMap, body: Bytes) -> Response {
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    if let Some(authorization) = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
    {
        *state.authorization.lock().expect("store authorization") = Some(authorization.to_string());
    }
    state
        .requests
        .lock()
        .expect("store request")
        .push(body.clone());
    let assistant_turns = body
        .get("messages")
        .and_then(Value::as_array)
        .map(|messages| {
            messages
                .iter()
                .filter(|message| message.get("role").and_then(Value::as_str) == Some("assistant"))
                .count()
        })
        .unwrap_or(0);
    let step = {
        let steps = state.steps.lock().expect("mock steps");
        if steps.is_empty() {
            MockStep::Text("ok".to_string())
        } else {
            steps[assistant_turns.min(steps.len() - 1)].clone()
        }
    };
    match step {
        MockStep::Text(text) => sse_response(text_events(&text)),
        MockStep::ToolCalls(calls) => sse_response(tool_events(&calls)),
        MockStep::ToolCallsWhen(calls) => loop {
            let calls = calls.lock().expect("dynamic tool calls").clone();
            if let Some(calls) = calls {
                return sse_response(tool_events(&calls));
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        },
        MockStep::ToolCallsWithUsage(calls) => {
            let mut events = tool_events(&calls);
            events.push(json!({
                "id": "mock-tools", "choices": [],
                "usage": { "prompt_tokens": 3, "completion_tokens": 5, "total_tokens": 8 },
            }));
            sse_response(events)
        }
        MockStep::Error(message) => (StatusCode::INTERNAL_SERVER_ERROR, message).into_response(),
        MockStep::WaitFor(released, text) => {
            while !released.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            sse_response(text_events(&text))
        }
        MockStep::Stall => {
            let body = format!(
                "data: {}\n\n",
                json!({
                    "id": "mock-stall",
                    "model": "mock",
                    "choices": [{ "delta": { "content": "dang chay" } }],
                })
            );
            let first = Ok::<_, std::convert::Infallible>(body.into_bytes());
            let stream = futures_util::stream::iter([first]).chain(futures_util::stream::pending());
            Response::builder()
                .header(header::CONTENT_TYPE, "text/event-stream")
                .body(axum::body::Body::from_stream(stream))
                .expect("stall response")
        }
    }
}

fn sse_response(events: Vec<Value>) -> Response {
    Response::builder()
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(axum::body::Body::from(sse_body(&events)))
        .expect("sse response")
}

fn sse_body(events: &[Value]) -> String {
    let mut body = String::new();
    for event in events {
        body.push_str("data: ");
        body.push_str(&event.to_string());
        body.push_str("\n\n");
    }
    body.push_str("data: [DONE]\n\n");
    body
}

fn text_events(text: &str) -> Vec<Value> {
    vec![
        json!({
            "id": "mock-text",
            "model": "mock",
            "choices": [{ "delta": { "content": text } }],
        }),
        json!({
            "id": "mock-text",
            "choices": [{ "delta": {}, "finish_reason": "stop" }],
        }),
        json!({
            "id": "mock-text",
            "choices": [],
            "usage": { "prompt_tokens": 3, "completion_tokens": 5, "total_tokens": 8 },
        }),
    ]
}

fn tool_events(calls: &[ToolCallSpec]) -> Vec<Value> {
    let tool_calls: Vec<Value> = calls
        .iter()
        .enumerate()
        .map(|(index, call)| {
            json!({
                "index": index,
                "id": format!("call-{index}"),
                "type": "function",
                "function": {
                    "name": call.name,
                    "arguments": call.arguments.to_string(),
                },
            })
        })
        .collect();
    vec![
        json!({
            "id": "mock-tools",
            "model": "mock",
            "choices": [{ "delta": { "tool_calls": tool_calls } }],
        }),
        json!({
            "id": "mock-tools",
            "choices": [{ "delta": {}, "finish_reason": "tool_calls" }],
        }),
    ]
}

pub fn tool(name: &str, arguments: Value) -> ToolCallSpec {
    ToolCallSpec {
        name: name.to_string(),
        arguments,
    }
}

// ---------------------------------------------------------------------------
// Host process over stdio
// ---------------------------------------------------------------------------

pub struct HostProcess {
    child: Child,
    input: ChildStdin,
    frames: std::sync::mpsc::Receiver<Value>,
    reader: Option<JoinHandle<()>>,
    received: Arc<Mutex<Vec<Value>>>,
    pending: VecDeque<Value>,
    next_id: u64,
}

/// Settings mặc định của profile test dùng test credentials, gọi một lần
/// trước khi spawn host:
///
/// 1. G7 đổi mặc định phiên sang VM + Host auto (bộ phán xét an toàn): máy
///    test không có WHP/gói nvx nên `session/new` fallback sang Host và ép
///    `host_permission_mode = auto`, rồi bộ phán xét Ollama cục bộ không có
///    (`WINDAGENT_TEST_OLLAMA_BASE` trỏ cổng chết) nên mọi `Ask` bị chặn
///    fail-closed thay vì hỏi người duyệt hay park `needs_approval`. Các test
///    tích hợp runtime-host kiểm đúng luồng duyệt Ask (`permission_requested`,
///    `approvals/decide`, `needs_approval`) — một chế độ hợp lệ của sản phẩm —
///    nên profile test mặc định dùng Host + Ask. Chỉ đặt khi `settings.json`
///    của test chưa có khóa tương ứng để test tự đặt Auto hay VM giữ nguyên.
/// 2. Model trong catalog test là mock loopback không có price metadata nên
///    gateway xếp vào loại paid/không rõ giá và host tắt mặc định
///    (`enabled_paid_models` rỗng). Opt-in các model đó một lần ở đây để test
///    tới được mock thay vì 403 "Model đã tắt"; hành vi với provider thật
///    không đổi.
fn configure_test_profile_settings(profile: &ProfileFixture) {
    let config_dir = profile.root().join("config");
    let settings_path = config_dir.join("settings.json");
    let mut settings: Value = match fs::read(&settings_path) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(settings) => settings,
            Err(_) => return,
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            serde_json::to_value(windagent_runtime_host::base::settings::default_settings())
                .expect("default settings json")
        }
        Err(_) => return,
    };
    let Some(object) = settings.as_object_mut() else {
        return;
    };
    let mut changed = false;
    if !object.contains_key("default_execution") {
        object.insert("default_execution".to_string(), json!("host"));
        changed = true;
    }
    if !object.contains_key("host_permission_mode") {
        object.insert("host_permission_mode".to_string(), json!("ask"));
        changed = true;
    }
    for entry in catalog_model_refs(profile) {
        let Some(enabled) = object
            .entry("enabled_paid_models".to_string())
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
        else {
            break;
        };
        if !enabled.contains(&entry) {
            enabled.push(entry);
            changed = true;
        }
    }
    if !changed {
        return;
    }
    fs::create_dir_all(&config_dir).expect("create config dir");
    fs::write(
        &settings_path,
        serde_json::to_vec_pretty(&settings).expect("encode settings"),
    )
    .expect("write settings.json");
}

/// Các `ModelRef` của model trong `catalog/models.user.json` của profile test.
fn catalog_model_refs(profile: &ProfileFixture) -> Vec<Value> {
    let catalog_path = profile.root().join("catalog").join("models.user.json");
    let Ok(bytes) = fs::read(&catalog_path) else {
        return Vec::new();
    };
    let Ok(catalog) = serde_json::from_slice::<Value>(&bytes) else {
        return Vec::new();
    };
    let Some(models) = catalog.get("models").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut refs: Vec<Value> = Vec::new();
    for model in models {
        let (Some(provider_id), Some(model_id)) = (
            model.get("provider_id").and_then(Value::as_str),
            model.get("model_id").and_then(Value::as_str),
        ) else {
            continue;
        };
        let entry = json!({ "provider_id": provider_id, "model_id": model_id });
        if !refs.contains(&entry) {
            refs.push(entry);
        }
    }
    refs
}

impl HostProcess {
    pub fn spawn(profile: &ProfileFixture) -> Self {
        Self::spawn_with_test_credentials(profile, true)
    }

    /// Starts the host without the in-memory test credential hook, so it reads
    /// the real Windows Credential Manager entries for the profile.
    pub fn spawn_live(profile: &ProfileFixture) -> Self {
        Self::spawn_with_test_credentials(profile, false)
    }

    fn spawn_with_test_credentials(profile: &ProfileFixture, test_credentials: bool) -> Self {
        Self::spawn_with_env(profile, test_credentials, &[])
    }

    /// Starts the host with extra environment variables (PATH prepends for fake
    /// external agents in tests).
    pub fn spawn_with_env(
        profile: &ProfileFixture,
        test_credentials: bool,
        extra: &[(&str, String)],
    ) -> Self {
        Self::spawn_with_env_and_stderr(profile, test_credentials, extra, None)
    }

    /// Like [`Self::spawn_with_env`], but sends host stderr to `stderr_file`
    /// when given (instead of discarding it via `Stdio::null()`).
    pub fn spawn_with_env_and_stderr(
        profile: &ProfileFixture,
        test_credentials: bool,
        extra: &[(&str, String)],
        stderr_file: Option<&Path>,
    ) -> Self {
        if test_credentials {
            configure_test_profile_settings(profile);
        }
        let mut command = Command::new(env!("CARGO_BIN_EXE_windagent-runtime-host"));
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x08000000);
        command
            .args([
                "--profile",
                "dev",
                "--profile-root",
                &profile.root().to_string_lossy(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(match stderr_file {
                Some(path) => {
                    if let Some(parent) = path.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    Stdio::from(fs::File::create(path).expect("create host stderr file"))
                }
                None => Stdio::null(),
            });
        if test_credentials {
            command
                .env("WINDAGENT_TEST_CREDENTIALS", "memory")
                .env("WINDAGENT_TEST_OLLAMA_BASE", "http://127.0.0.1:1")
                .env("WINDAGENT_TEST_DISABLE_GPU_PROBE", "1");
        }
        for (name, value) in extra {
            if *name == "PATH" {
                let mut paths =
                    std::env::split_paths(std::ffi::OsStr::new(value)).collect::<Vec<_>>();
                if let Some(existing) = std::env::var_os("PATH") {
                    paths.extend(std::env::split_paths(&existing));
                }
                // Callers often pass the inherited PATH too, and cmd.exe stops
                // finding programs once it is several thousand characters long.
                let mut seen = std::collections::HashSet::new();
                paths.retain(|path| seen.insert(path.clone()));
                command.env("PATH", std::env::join_paths(paths).expect("PATH"));
            } else {
                command.env(name, value);
            }
        }
        let mut child = command.spawn().expect("spawn runtime host");
        let mut input = child.stdin.take().expect("host stdin");
        let mut stdout = child.stdout.take().expect("host stdout");
        let (tx, rx) = std::sync::mpsc::channel();
        let received = Arc::new(Mutex::new(Vec::new()));
        let received_for_reader = Arc::clone(&received);
        let reader = std::thread::spawn(move || {
            let mut buffer = [0u8; 4];
            loop {
                if stdout.read_exact(&mut buffer).is_err() {
                    break;
                }
                let size = u32::from_le_bytes(buffer) as usize;
                if size == 0 || size > FRAME_LIMIT * 4 {
                    break;
                }
                let mut body = vec![0u8; size];
                if stdout.read_exact(&mut body).is_err() {
                    break;
                }
                let Ok(value) = serde_json::from_slice::<Value>(&body) else {
                    continue;
                };
                if let Ok(mut received) = received_for_reader.lock() {
                    received.push(value.clone());
                }
                if tx.send(value).is_err() {
                    break;
                }
            }
        });
        let _ = input.flush();
        Self {
            child,
            input,
            frames: rx,
            reader: Some(reader),
            received,
            pending: VecDeque::new(),
            next_id: 1,
        }
    }

    pub fn send(&mut self, message: &Value) {
        let body = serde_json::to_vec(message).expect("encode request");
        self.input
            .write_all(&(body.len() as u32).to_le_bytes())
            .expect("write frame length");
        self.input.write_all(&body).expect("write frame body");
        self.input.flush().expect("flush frame");
    }

    pub fn request(&mut self, method: &str, params: Value) -> Value {
        self.request_with_timeout(method, params, Duration::from_secs(60))
            .unwrap_or_else(|| panic!("no response for {method}"))
    }

    /// Like [`Self::request`] but returns `None` on timeout instead of
    /// panicking (for slow calls such as `vm/import` on large workspaces).
    pub fn request_with_timeout(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Option<Value> {
        let id = self.next_id;
        self.next_id += 1;
        // Unlike send(), a dead host (broken stdin) yields None, not a panic.
        let body = serde_json::to_vec(
            &json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }),
        )
        .ok()?;
        let length = u32::try_from(body.len()).ok()?.to_le_bytes();
        self.input.write_all(&length).ok()?;
        self.input.write_all(&body).ok()?;
        self.input.flush().ok()?;
        self.receive_matching(id, timeout)
    }

    pub fn try_request(&mut self, method: &str, params: Value) -> Result<Value, Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        let response = self
            .receive_matching(id, Duration::from_secs(60))
            .unwrap_or_else(|| panic!("no response for {method}"));
        match response.get("error") {
            Some(error) => Err(error.clone()),
            None => Ok(response.get("result").cloned().unwrap_or(Value::Null)),
        }
    }

    fn receive_matching(&mut self, id: u64, timeout: Duration) -> Option<Value> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(position) = self
                .pending
                .iter()
                .position(|message| message.get("id").and_then(Value::as_u64) == Some(id))
            {
                return self.pending.remove(position);
            }
            let message = self.next_frame(deadline)?;
            if message.get("id").and_then(Value::as_u64) == Some(id) {
                return Some(message);
            }
            self.pending.push_back(message);
        }
    }

    pub fn next_frame(&mut self, deadline: Instant) -> Option<Value> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return None;
        }
        self.frames.recv_timeout(remaining).ok()
    }

    pub fn initialize(&mut self) -> Value {
        let response = self.request(
            "initialize",
            json!({
                "protocol_versions": [3],
                "client_info": { "name": "e2e", "version": "0.1.0" },
                "requested_capabilities": [
                    "workspace", "fs", "session", "permission", "changeset",
                    "models", "credentials", "usage", "settings", "agents", "blob", "hooks",
                    "schedules", "runs", "orch", "vm", "acp"
                ],
            }),
        );
        assert!(
            response.get("error").is_none(),
            "initialize failed: {response}"
        );
        response["result"].clone()
    }

    pub fn open_workspace(&mut self, path: &Path) -> String {
        let result = self.request("workspace/open", json!({ "path": path.to_string_lossy() }));
        assert!(
            result.get("error").is_none(),
            "workspace/open failed: {result}"
        );
        result["result"]["workspace_id"]
            .as_str()
            .expect("workspace id")
            .to_string()
    }

    pub fn new_session(&mut self, workspace_id: &str, model: &str) -> String {
        self.new_session_with(
            workspace_id,
            json!({ "provider_id": model, "model_id": model }),
        )
    }

    #[allow(dead_code)]
    pub fn new_session_with(&mut self, workspace_id: &str, model_ref: Value) -> String {
        let result = self.request(
            "session/new",
            json!({
                "workspace_id": workspace_id,
                "model_ref": model_ref,
            }),
        );
        assert!(
            result.get("error").is_none(),
            "session/new failed: {result}"
        );
        result["result"]["session_id"]
            .as_str()
            .expect("session id")
            .to_string()
    }

    pub fn prompt(&mut self, session_id: &str, text: &str) -> String {
        let result = self.request(
            "session/prompt",
            json!({
                "session_id": session_id,
                "client_request_id": uuid::Uuid::new_v4().to_string(),
                "content": [{ "type": "text", "text": text }],
            }),
        );
        assert!(
            result.get("error").is_none(),
            "session/prompt failed: {result}"
        );
        result["result"]["turn_id"]
            .as_str()
            .expect("turn id")
            .to_string()
    }

    /// Waits for a notification matching `predicate`, in arrival order.
    pub fn wait_for(
        &mut self,
        timeout: Duration,
        predicate: impl Fn(&Value) -> bool,
    ) -> Option<Value> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(position) = self.pending.iter().position(&predicate) {
                return self.pending.remove(position);
            }
            let message = self.next_frame(deadline)?;
            if predicate(&message) {
                return Some(message);
            }
            self.pending.push_back(message);
        }
    }

    pub fn wait_for_session_update(
        &mut self,
        session_id: &str,
        timeout: Duration,
        predicate: impl Fn(&Value) -> bool,
    ) -> Option<Value> {
        self.wait_for(timeout, |message| {
            message.get("method").and_then(Value::as_str) == Some("session/update")
                && message["params"]["session_id"].as_str() == Some(session_id)
                && predicate(&message["params"]["update"])
        })
    }

    pub fn wait_for_turn_completed(&mut self, session_id: &str, timeout: Duration) -> Value {
        self.wait_for_session_update(session_id, timeout, |update| {
            update["type"] == "turn_completed"
        })
        .unwrap_or_else(|| panic!("no turn_completed for {session_id}"))
    }

    pub fn shutdown(&mut self) -> std::process::ExitStatus {
        let response = self.request("shutdown", json!({}));
        assert!(
            response.get("error").is_none(),
            "shutdown failed: {response}"
        );
        self.wait_for_exit(Duration::from_secs(5))
            .expect("host exits after shutdown")
    }

    /// Sends `shutdown` (best effort, never panics) and waits up to `timeout`
    /// for the host to exit. Returns `Some(status)` on a clean exit; when the
    /// host does not exit in time the child is killed, waited for, and `None`
    /// is returned so callers can record a timeout and keep going.
    pub fn shutdown_with_timeout(&mut self, timeout: Duration) -> Option<std::process::ExitStatus> {
        let id = self.next_id;
        self.next_id += 1;
        let body = serde_json::to_vec(
            &json!({ "jsonrpc": "2.0", "id": id, "method": "shutdown", "params": {} }),
        )
        .ok();
        if let Some(body) = body {
            let _ = self.input.write_all(&(body.len() as u32).to_le_bytes());
            let _ = self.input.write_all(&body);
            let _ = self.input.flush();
        }
        let deadline = Instant::now() + timeout;
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => return Some(status),
                Ok(None) => {}
                Err(_) => break,
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        None
    }

    pub fn wait_for_exit(&mut self, timeout: Duration) -> Option<std::process::ExitStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child.try_wait().expect("poll child") {
                return Some(status);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    pub fn received_frames(&self) -> Vec<Value> {
        self.received
            .lock()
            .map(|frames| frames.clone())
            .unwrap_or_default()
    }

    /// Session updates of one session, in arrival order.
    pub fn session_updates(&self, session_id: &str) -> Vec<Value> {
        self.received_frames()
            .into_iter()
            .filter(|message| {
                message.get("method").and_then(Value::as_str) == Some("session/update")
                    && message["params"]["session_id"].as_str() == Some(session_id)
            })
            .map(|message| message["params"].clone())
            .collect()
    }

    pub fn workspace_updates(&self, workspace_id: &str) -> Vec<Value> {
        self.received_frames()
            .into_iter()
            .filter(|message| {
                message.get("method").and_then(Value::as_str) == Some("workspace/update")
                    && message["params"]["workspace_id"].as_str() == Some(workspace_id)
            })
            .map(|message| message["params"].clone())
            .collect()
    }
}

impl Drop for HostProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

// ---------------------------------------------------------------------------
// Small assertions helpers
// ---------------------------------------------------------------------------

pub fn error_code(response: &Value) -> &str {
    response
        .pointer("/error/data/code")
        .and_then(Value::as_str)
        .unwrap_or("")
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut text = String::with_capacity(64);
    for byte in digest {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

pub fn wait_until(timeout: Duration, mut predicate: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if predicate() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    predicate()
}

/// Recursively scans every file below `root` for `needle`.
pub fn scan_tree_for(root: &Path, needle: &str) -> Vec<PathBuf> {
    let mut hits = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(directory) = stack.pop() {
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let Ok(bytes) = fs::read(&path) else {
                continue;
            };
            if bytes
                .windows(needle.len())
                .any(|window| window == needle.as_bytes())
            {
                hits.push(path);
            }
        }
    }
    hits
}

/// Flattened request text for substring assertions.
pub fn request_text(request: &Value) -> String {
    request.to_string()
}
