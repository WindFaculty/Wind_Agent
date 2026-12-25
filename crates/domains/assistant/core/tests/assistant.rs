//! The assistant with a scripted model, desktop and app.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use windagent_assistant::{Assistant, AssistantHost, Change, Deps, FileEntry, FileText, Found};
use windagent_assistant_api::{
    AssistantMode, AssistantPlannerState, AssistantRunTaskParams, AssistantStartParams,
    AssistantState, AssistantToolStatus, AssistantUpdate,
};
use windagent_desktop_api::{
    AxSnapshot, CaptureTarget, CapturedFrame, DesktopControl, InputEvent, MouseButton, WindowInfo,
};
use windagent_events::{AnyEvent, Events, Listener};
use windagent_gateway_api::{
    AutoResolution, AutoResolveInput, BoxFuture, DecisionClient, FinishReason, GatewayError,
    LiveError, LiveEvent, LiveSocket, ModelEvent, ModelRequest, ModelService, ModelStream,
};
use windagent_log::HostLog;
use windagent_testkit::TempDir;
use windagent_types::{ModelRef, ProviderId, SessionId, TurnId, WorkspaceId};

type Shared<T> = Arc<Mutex<T>>;

/// The far end of a voice conversation.
struct Gemini {
    heard: mpsc::Receiver<Value>,
    say: mpsc::UnboundedSender<LiveEvent>,
}

#[derive(Default)]
struct Models {
    /// One reply for each question of the planner.
    replies: Mutex<VecDeque<String>>,
    /// Refusals of the next conversations; after them they open.
    refusals: Mutex<VecDeque<LiveError>>,
    setups: Mutex<Vec<Value>>,
    gemini: Mutex<Option<Gemini>>,
}

impl ModelService for Models {
    fn has_key(&self, _: &ProviderId) -> bool {
        true
    }

    fn max_output_tokens(&self, _: &ModelRef) -> Option<u64> {
        None
    }

    fn call(&self, _: ModelRequest, _: CancellationToken) -> ModelStream {
        let reply = self.replies.lock().unwrap().pop_front();
        let reply = reply.expect("the planner asked more often than scripted");
        Box::pin(futures_util::stream::iter([
            Ok(ModelEvent::TextDelta(reply)),
            Ok(ModelEvent::Finish {
                reason: FinishReason::Stop,
            }),
        ]))
    }

    fn choose(&self, _: AutoResolveInput) -> BoxFuture<'_, Result<AutoResolution, GatewayError>> {
        unreachable!("the app has a default model")
    }

    fn decider(&self, _: &str) -> Result<Arc<dyn DecisionClient>, String> {
        Err("không có".to_string())
    }

    fn browser_decider<'a>(
        &'a self,
        _: Option<&'a windagent_gateway_api::DecisionBackendRef>,
    ) -> BoxFuture<'a, Result<Arc<dyn DecisionClient>, String>> {
        unreachable!()
    }

    fn open_live(&self, setup: Value) -> BoxFuture<'_, Result<LiveSocket, LiveError>> {
        self.setups.lock().unwrap().push(setup);
        let refusal = self.refusals.lock().unwrap().pop_front();
        Box::pin(async move {
            if let Some(refusal) = refusal {
                return Err(refusal);
            }
            let (out, heard) = mpsc::channel(16);
            let (say, events) = mpsc::unbounded_channel();
            *self.gemini.lock().unwrap() = Some(Gemini { heard, say });
            Ok(LiveSocket { out, events })
        })
    }

    fn transcribe(&self, _: String, _: Vec<u8>) -> BoxFuture<'_, Result<String, String>> {
        Box::pin(async { Ok("xin chào".to_string()) })
    }
}

/// Writes down what reaches the keyboard and the mouse.
#[derive(Default)]
struct Desktop {
    done: Shared<Vec<String>>,
}

impl Desktop {
    fn note(&self, what: String) -> Result<(), String> {
        self.done.lock().unwrap().push(what);
        Ok(())
    }
}

fn notepad() -> WindowInfo {
    WindowInfo {
        id: "window:7".to_string(),
        hwnd: 7,
        title: "Ghi chú".to_string(),
        pid: 7,
        process_name: "notepad.exe".to_string(),
        rect: windagent_desktop_api::Rect::default(),
        is_foreground: true,
    }
}

impl DesktopControl for Desktop {
    fn prepare(&self) {}

    fn process_path<'a>(&'a self, _: u32) -> BoxFuture<'a, Option<String>> {
        Box::pin(async { None })
    }

    fn hosted_pid<'a>(&'a self, _: usize) -> BoxFuture<'a, Option<u32>> {
        Box::pin(async { None })
    }

    fn capture<'a>(
        &'a self,
        _: &'a CaptureTarget,
        _: u32,
    ) -> BoxFuture<'a, Result<CapturedFrame, String>> {
        Box::pin(async move {
            Ok(CapturedFrame {
                width: 64,
                height: 48,
                origin_x: 0,
                origin_y: 0,
                source_width: 64,
                source_height: 48,
                rgb: vec![200; 64 * 48 * 3],
                source_title: "Màn hình".to_string(),
                captured_ms: 1,
            })
        })
    }

    fn cursor<'a>(&'a self) -> BoxFuture<'a, Option<(i32, i32)>> {
        Box::pin(async move { Some((1, 1)) })
    }

    fn foreground_window<'a>(&'a self) -> BoxFuture<'a, Option<WindowInfo>> {
        Box::pin(async move { Some(notepad()) })
    }

    fn windows<'a>(&'a self) -> BoxFuture<'a, Vec<WindowInfo>> {
        Box::pin(async move { vec![notepad()] })
    }

    fn window<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<WindowInfo, String>> {
        Box::pin(async move { Ok(notepad()) })
    }

    fn focus_window<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move { Ok(()) })
    }

    fn read_ax<'a>(&'a self, _: &'a str, _: usize) -> BoxFuture<'a, Result<AxSnapshot, String>> {
        Box::pin(async move { Err("không đọc được".to_string()) })
    }

    fn invoke<'a>(&'a self, _: &'a str, _: u32) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move { unreachable!() })
    }

    fn set_value<'a>(
        &'a self,
        _: &'a str,
        _: u32,
        _: &'a str,
    ) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move { unreachable!() })
    }

    fn focus_element<'a>(&'a self, _: &'a str, _: u32) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move { unreachable!() })
    }

    fn move_to<'a>(&'a self, x: i32, y: i32) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move { self.note(format!("move {x} {y}")) })
    }

    fn click<'a>(
        &'a self,
        x: i32,
        y: i32,
        _: MouseButton,
        count: u32,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move { self.note(format!("click {x} {y} x{count}")) })
    }

    fn drag<'a>(
        &'a self,
        _: (i32, i32),
        _: (i32, i32),
        _: MouseButton,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move { self.note("drag".to_string()) })
    }

    fn scroll<'a>(&'a self, _: i32, _: i32, _: i32, _: i32) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move { self.note("scroll".to_string()) })
    }

    fn type_text<'a>(&'a self, text: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move { self.note(format!("type {text}")) })
    }

    fn press<'a>(&'a self, chord: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move { self.note(format!("press {chord}")) })
    }

    fn key_down<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move { self.note(format!("down {key}")) })
    }

    fn key_up<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move { self.note(format!("up {key}")) })
    }

    fn mouse_down<'a>(&'a self, _: MouseButton) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move { self.note("mouse down".to_string()) })
    }

    fn mouse_up<'a>(&'a self, _: MouseButton) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move { self.note("mouse up".to_string()) })
    }

    fn open<'a>(&'a self, target: &'a str) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move {
            self.note(format!("open {target}"))?;
            Ok(target.to_string())
        })
    }

    fn watch_input<'a>(
        &'a self,
        events: mpsc::UnboundedSender<InputEvent>,
    ) -> BoxFuture<'a, Result<Box<dyn Send>, String>> {
        Box::pin(async move { Ok(Box::new(events) as Box<dyn Send>) })
    }
}

#[derive(Default)]
struct App {
    /// Why the desktop is taken.
    taken: Mutex<Option<String>>,
    delegated: Mutex<Vec<(String, String)>>,
}

impl AssistantHost for App {
    fn default_model(&self) -> Option<ModelRef> {
        Some(ModelRef {
            provider_id: "test".into(),
            model_id: "planner".into(),
        })
    }

    fn claim_desktop(&self) -> Result<Box<dyn Send>, String> {
        match self.taken.lock().unwrap().clone() {
            Some(reason) => Err(reason),
            None => Ok(Box::new(())),
        }
    }

    fn list_files<'a>(
        &'a self,
        _: &'a WorkspaceId,
        _: &'a str,
        _: u32,
    ) -> BoxFuture<'a, Result<Vec<FileEntry>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn read_file<'a>(
        &'a self,
        workspace: &'a WorkspaceId,
        path: &'a str,
        _: Option<u64>,
        _: u64,
    ) -> BoxFuture<'a, Result<FileText, String>> {
        Box::pin(async move {
            Ok(FileText::Text {
                text: format!("{path} của {workspace}"),
                total_lines: 1,
                truncated: false,
            })
        })
    }

    fn search<'a>(
        &'a self,
        _: &'a WorkspaceId,
        _: &'a str,
        _: Option<&'a str>,
        _: usize,
    ) -> BoxFuture<'a, Result<Found, String>> {
        Box::pin(async { Ok(Found::default()) })
    }

    fn recent_changes<'a>(
        &'a self,
        _: &'a WorkspaceId,
        _: usize,
    ) -> BoxFuture<'a, Result<Vec<Change>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn recent_items<'a>(
        &'a self,
        _: &'a SessionId,
        _: usize,
    ) -> BoxFuture<'a, Result<Vec<Value>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn delegate<'a>(
        &'a self,
        session: &'a SessionId,
        prompt: String,
    ) -> BoxFuture<'a, Result<TurnId, String>> {
        let asked = (session.to_string(), prompt);
        self.delegated.lock().unwrap().push(asked);
        Box::pin(async { Ok("turn-1".into()) })
    }
}

#[derive(Default)]
struct Seen(Mutex<Vec<AssistantUpdate>>);

impl Listener for Seen {
    fn hear(&self, event: AnyEvent) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        if let Some(update) = event.get::<AssistantUpdate>() {
            self.0.lock().unwrap().push(update.clone());
        }
        Box::pin(async {})
    }
}

fn start_params() -> AssistantStartParams {
    serde_json::from_value(json!({})).unwrap()
}

struct Stage {
    assistant: Arc<Assistant>,
    models: Arc<Models>,
    app: Arc<App>,
    seen: Arc<Seen>,
    done: Shared<Vec<String>>,
    _logs: TempDir,
}

fn stage() -> Stage {
    let logs = TempDir::new();
    let (models, app) = (Arc::<Models>::default(), Arc::<App>::default());
    let (events, seen) = (Events::default(), Arc::<Seen>::default());
    events.listen(Arc::clone(&seen) as _);
    let desktop = Desktop::default();
    let done = Arc::clone(&desktop.done);
    let assistant = Assistant::new(Deps {
        events,
        log: Arc::new(HostLog::new(logs.path().to_path_buf())),
        shutdown: CancellationToken::new(),
        models: Arc::clone(&models) as _,
        desktop: Arc::new(desktop),
        host: Arc::clone(&app) as _,
    });
    Stage {
        assistant: Arc::new(assistant),
        models,
        app,
        seen,
        done,
        _logs: logs,
    }
}

impl Stage {
    /// Runs a task with these replies and waits for its end.
    async fn run(&self, mode: AssistantMode, replies: &[&str]) -> AssistantPlannerState {
        let replies = replies.iter().map(ToString::to_string);
        self.models.replies.lock().unwrap().extend(replies);
        let params = AssistantRunTaskParams {
            text: "Ghi lời chào vào ghi chú".to_string(),
            mode: Some(mode),
        };
        self.assistant.run_task(params).await.unwrap();
        soon("the task ends", || {
            let state = self.assistant.status().planner_state;
            use AssistantPlannerState::{Done, Error, Stopped};
            matches!(state, Done | Error | Stopped).then_some(state)
        })
        .await
    }

    async fn talk(&self) -> Gemini {
        let params = AssistantStartParams {
            workspace_id: Some("ws-1".into()),
            session_id: Some("s-1".into()),
            ..start_params()
        };
        let started = self.assistant.start(params).await.unwrap();
        assert_eq!(started.state, AssistantState::Connected);
        self.models.gemini.lock().unwrap().take().unwrap()
    }
}

async fn soon<T>(what: &str, mut ready: impl FnMut() -> Option<T>) -> T {
    let wait = async {
        loop {
            if let Some(value) = ready() {
                return value;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let limit = Duration::from_secs(20);
    let value = tokio::time::timeout(limit, wait).await;
    value.unwrap_or_else(|_| panic!("not in time: {what}"))
}

impl Gemini {
    async fn calls(&mut self, name: &str, args: Value) -> Value {
        let call = json!({ "toolCall": { "functionCalls": [
            { "id": "call-1", "name": name, "args": args }
        ] } });
        self.say.send(LiveEvent::Message(call)).unwrap();
        let limit = Duration::from_secs(20);
        let answer = tokio::time::timeout(limit, self.heard.recv()).await;
        let answer = answer.expect("no answer in time").unwrap();
        answer["toolResponse"]["functionResponses"][0].clone()
    }
}

const REPLY: &str = "click 10 20\ntype \"xin chào\"\ndone \"Đã ghi\"";

#[tokio::test]
async fn a_task_reaches_the_desktop_in_drive_mode() {
    let stage = stage();
    let end = stage
        .run(AssistantMode::Drive, &[REPLY, "done \"Đã ghi\""])
        .await;

    let status = stage.assistant.status();
    assert_eq!(end, AssistantPlannerState::Done, "{status:?}");
    let done = stage.done.lock().unwrap().join("; ");
    assert!(done.contains("click 10 20 x1"), "{done}");
    assert!(done.contains("type xin chào"), "{done}");
    assert_eq!(status.tasks[0].outcome.as_deref(), Some("Đã ghi"));
}

#[tokio::test]
async fn a_dry_run_touches_nothing() {
    let stage = stage();
    stage
        .run(AssistantMode::DryRun, &[REPLY, "done \"Đã ghi\""])
        .await;
    assert!(stage.done.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_task_waits_for_the_worker_that_holds_the_desktop() {
    let stage = stage();
    *stage.app.taken.lock().unwrap() = Some("Worker đang dùng máy.".to_string());
    let params = AssistantRunTaskParams {
        text: "Mở ghi chú".to_string(),
        mode: None,
    };
    let refused = stage.assistant.run_task(params).await.unwrap_err();
    assert_eq!(&*refused.message, "Worker đang dùng máy.");
    assert_eq!(refused.code, windagent_types::ErrorCode::LifecycleConflict);
    assert!(stage.assistant.status().tasks.is_empty());
}

#[tokio::test]
async fn gemini_reads_a_file_of_the_open_workspace() {
    let stage = stage();
    let mut gemini = stage.talk().await;
    let answer = gemini
        .calls("workspace_read_file", json!({ "path": "a.txt" }))
        .await;
    assert_eq!(answer["id"], "call-1");
    let text = answer["response"].to_string();
    assert!(text.contains("a.txt của ws-1"), "{text}");
}

#[tokio::test]
async fn gemini_hands_work_to_the_agent_of_the_open_session() {
    let stage = stage();
    let mut gemini = stage.talk().await;
    gemini
        .calls("delegate_to_agent", json!({ "prompt": "Sửa lỗi" }))
        .await;
    let delegated = stage.app.delegated.lock().unwrap().clone();
    assert_eq!(delegated.len(), 1);
    assert_eq!(delegated[0].0, "s-1");
    assert!(delegated[0].1.contains("Sửa lỗi"));
}

#[tokio::test]
async fn a_key_without_search_quota_talks_without_search() {
    let stage = stage();
    let refusal = LiveError::Refused("You exceeded your current quota".to_string());
    stage.models.refusals.lock().unwrap().push_back(refusal);
    let _gemini = stage.talk().await;

    let setups = stage.models.setups.lock().unwrap().clone();
    let searches = |setup: &Value| setup.to_string().contains("googleSearch");
    assert_eq!(
        setups.iter().map(searches).collect::<Vec<_>>(),
        [true, false]
    );
    let seen = stage.seen.0.lock().unwrap();
    assert!(seen.iter().any(|update| matches!(
        update,
        AssistantUpdate::ToolActivity { name, status: AssistantToolStatus::Failed, .. }
            if name == "google_search"
    )));
}

#[tokio::test]
async fn a_refused_conversation_says_why() {
    let stage = stage();
    let refusal = LiveError::Key("Khóa Gemini không đúng.".to_string());
    stage.models.refusals.lock().unwrap().push_back(refusal);
    let params = start_params();
    let refused = stage.assistant.start(params).await.unwrap_err();
    assert_eq!(refused, "Khóa Gemini không đúng.");
    let status = stage.assistant.status();
    assert_eq!(status.state, AssistantState::Error);
    assert_eq!(status.error, Some(refused));
}

#[tokio::test]
async fn the_reason_of_a_lost_conversation_is_kept() {
    let stage = stage();
    let gemini = stage.talk().await;
    let reason = Some("Mạng bị ngắt.".to_string());
    let closed = LiveEvent::Closed {
        reason: reason.clone(),
    };
    gemini.say.send(closed).unwrap();
    let error = soon("the conversation ends", || stage.assistant.status().error).await;
    assert_eq!(Some(error), reason);
}
