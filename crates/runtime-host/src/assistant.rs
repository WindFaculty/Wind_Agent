//! Real-time Gemini 4 Live Virtual Assistant service.
//!
//! Owns a persistent bidirectional WebSocket connection to Google's Gemini Live API
//! (`BidiGenerateContent`), streams microphone PCM 16 kHz audio and Windows screen/window
//! frames (1 FPS), forwards 24 kHz PCM voice output and live transcripts to the Desktop UI,
//! enables native Google Search grounding, and executes workspace/agent collaboration tools.

mod executor;
mod instant;
mod planner;
mod prompt;
mod stt;
mod tasks;

use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use async_tungstenite::tungstenite::Message as WsMessage;
use async_tungstenite::tungstenite::client::IntoClientRequest;
use async_tungstenite::tungstenite::http::header::{AUTHORIZATION, HeaderName, HeaderValue};
use flate2::{Compression, write::ZlibEncoder};
use futures_util::StreamExt;
use serde_json::{Map, Value, json};
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use windagent_assistant_api::{
    AssistantCaptureMode, AssistantListSourcesResult, AssistantMode, AssistantPlannerState,
    AssistantRunTaskParams, AssistantRunTaskResult, AssistantScreenSource,
    AssistantSetConfigParams, AssistantSetConfigResult, AssistantSource, AssistantStartParams,
    AssistantStartResult, AssistantState, AssistantStatusResult, AssistantTask,
    AssistantTaskStatus, AssistantToolStatus, AssistantUpdate, AssistantWindowSource,
    DEFAULT_ASSISTANT_MODEL, DEFAULT_ASSISTANT_STT_MODEL, DEFAULT_ASSISTANT_VOICE,
};
use windagent_gateway::providers::{Provider, is_secure_base_url};
use windagent_gateway_api::{AuthKind, Protocol};
use windagent_platform::screen_capture::{
    RawRgbImage, capture_screen, capture_window, list_screens, list_windows, resize_rgb,
};
use windagent_session_api::ContentBlock;
use windagent_types::{ProviderId, SafeU64, SessionId, WorkspaceId};
use windagent_workspace::{GrepOptions, ReadResult, list_tree, paths::resolve, read_text_range};

use crate::base::Base;
use crate::models::Models;
use crate::orchestration::Orchestrator;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const CAPTURE_INTERVAL: Duration = Duration::from_millis(1000);
const HEARTBEAT_EVERY_TICKS: u32 = 5;
const GEMINI_FRAME_MAX_WIDTH: u32 = 1024;
const GEMINI_FRAME_FALLBACK_WIDTH: u32 = 768;
const PREVIEW_FRAME_MAX_WIDTH: u32 = 480;
const MAX_GEMINI_PNG_BYTES: usize = 420 * 1024;
const MAX_PREVIEW_PNG_BYTES: usize = 220 * 1024;
const COMMAND_QUEUE_CAPACITY: usize = 256;

const DEFAULT_SYSTEM_PROMPT: &str = "\
Bạn là Trợ lý ảo thông minh tích hợp trực tiếp trong WindAgent V2, chạy trên Google Gemini 4 Live API.\n\
Bạn có thể nghe giọng nói người dùng theo thời gian thực, nhìn thấy màn hình hoặc cửa sổ Windows mà người dùng đang chia sẻ, tra cứu web trực tiếp bằng Google Search, đọc và tìm kiếm mã nguồn trong workspace hiện tại, và giao việc trực tiếp cho tác tử lập trình chính của WindAgent (`delegate_to_agent`).\n\
Nguyên tắc làm việc:\n\
- Trả lời ngắn gọn, tự nhiên, rõ ràng bằng tiếng Việt (hoặc ngôn ngữ người dùng đang nói).\n\
- Khi người dùng hỏi về nội dung đang hiển thị trên màn hình, hãy quan sát kỹ ảnh màn hình gần nhất và trả lời trực tiếp, chính xác.\n\
- Khi cần thông tin cập nhật, tài liệu, lỗi mới hoặc tra cứu ngoài workspace, hãy dùng Google Search.\n\
- Khi người dùng hỏi về dự án hoặc mã nguồn, hãy dùng các công cụ `workspace_tree`, `workspace_search`, `workspace_read_file`, `workspace_recent_changes`, `session_summary`.\n\
- Khi người dùng nhờ sửa code, tạo tính năng, chạy lệnh hay làm tác vụ trong dự án, hãy dùng `delegate_to_agent` để gửi chỉ dẫn rõ ràng sang phiên WindAgent chính thực thi an toàn, rồi báo lại cho người dùng.";

enum LiveCommand {
    SendAudio(String),
    SendVideo {
        mime_type: String,
        data_base64: String,
    },
    SendText(String),
    SendToolResponse {
        call_id: String,
        name: String,
        response: Value,
    },
    Stop,
}

#[derive(Debug, Clone)]
struct CaptureConfig {
    mode: AssistantCaptureMode,
    target_id: Option<String>,
    target_title: Option<String>,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            mode: AssistantCaptureMode::Off,
            target_id: None,
            target_title: None,
        }
    }
}

#[derive(Debug, Clone, Default)]
struct ActiveContext {
    workspace_id: Option<WorkspaceId>,
    session_id: Option<SessionId>,
}

#[derive(Debug, Clone)]
struct SnapshotState {
    state: AssistantState,
    model_id: String,
    voice_name: String,
    capture: CaptureConfig,
    error: Option<String>,
}

impl Default for SnapshotState {
    fn default() -> Self {
        Self {
            state: AssistantState::Idle,
            model_id: DEFAULT_ASSISTANT_MODEL.to_string(),
            voice_name: DEFAULT_ASSISTANT_VOICE.to_string(),
            capture: CaptureConfig::default(),
            error: None,
        }
    }
}

struct RunningSession {
    cmd_tx: mpsc::Sender<LiveCommand>,
    capture_tx: watch::Sender<CaptureConfig>,
    cancel: CancellationToken,
    ws_task: JoinHandle<()>,
    capture_task: JoinHandle<()>,
}

/// Planner configuration managed by the service (persistable via RPC later).
#[derive(Debug, Clone)]
pub(crate) struct PlannerConfig {
    /// `None` / `"auto"` uses host default model or gateway auto routing.
    pub planner_model: Option<String>,
    /// `"local"` or `backend:model` (gemini / openrouter / ollama).
    pub decision_model: String,
    pub stt_model: Option<String>,
    /// Confirmation prompts for risky desktop actions.
    pub confirmations: bool,
}

impl Default for PlannerConfig {
    fn default() -> Self {
        Self {
            planner_model: None,
            decision_model: "local".to_string(),
            stt_model: None,
            confirmations: true,
        }
    }
}

#[derive(Debug, Clone)]
struct PlannerStatus {
    state: AssistantPlannerState,
    detail: Option<String>,
}

struct PlannerHandle {
    cancel: CancellationToken,
    task: JoinHandle<()>,
}

/// Host-owned manager for the Live Virtual Assistant and the Freefall-style
/// desktop planner loop.
pub struct AssistantService {
    snapshot: RwLock<SnapshotState>,
    context: RwLock<ActiveContext>,
    running: AsyncMutex<Option<RunningSession>>,
    mode: RwLock<AssistantMode>,
    planner_status: RwLock<PlannerStatus>,
    planner_running: AsyncMutex<Option<PlannerHandle>>,
    config: RwLock<PlannerConfig>,
    tasks: Mutex<tasks::TaskStore>,
    pub(crate) pending_confirms: Mutex<HashMap<String, oneshot::Sender<bool>>>,
    confirm_seq: AtomicU64,
    stop_reason: Mutex<Option<String>>,
}

impl Default for AssistantService {
    fn default() -> Self {
        Self::new()
    }
}

impl AssistantService {
    #[must_use]
    pub fn new() -> Self {
        Self {
            snapshot: RwLock::new(SnapshotState::default()),
            context: RwLock::new(ActiveContext::default()),
            running: AsyncMutex::new(None),
            mode: RwLock::new(AssistantMode::DryRun),
            planner_status: RwLock::new(PlannerStatus {
                state: AssistantPlannerState::Idle,
                detail: None,
            }),
            planner_running: AsyncMutex::new(None),
            config: RwLock::new(PlannerConfig::default()),
            tasks: Mutex::new(tasks::TaskStore::new()),
            pending_confirms: Mutex::new(HashMap::new()),
            confirm_seq: AtomicU64::new(0),
            stop_reason: Mutex::new(None),
        }
    }

    pub fn status(&self, state: &Models) -> AssistantStatusResult {
        let snap = self.read_snapshot();
        let has_gemini_key = state.credentials.exists(&ProviderId::from("gemini"));
        let config = self.config_snapshot();
        let planner = self
            .planner_status
            .read()
            .map(|status| status.clone())
            .unwrap_or(PlannerStatus {
                state: AssistantPlannerState::Idle,
                detail: None,
            });
        let stt_model = config
            .stt_model
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(DEFAULT_ASSISTANT_STT_MODEL)
            .to_string();
        AssistantStatusResult {
            state: snap.state,
            model_id: snap.model_id,
            voice_name: snap.voice_name,
            capture_mode: snap.capture.mode,
            capture_target_id: snap.capture.target_id,
            capture_target_title: snap.capture.target_title,
            has_gemini_key,
            mode: self.current_mode(),
            planner_state: planner.state,
            planner_detail: planner.detail,
            planner_model: config
                .planner_model
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or("auto")
                .to_string(),
            decision_model: config.decision_model,
            stt_model: Some(stt_model),
            tasks: self.tasks_snapshot(),
            error: snap.error,
        }
    }

    #[must_use]
    pub fn current_mode(&self) -> AssistantMode {
        self.mode
            .read()
            .map(|mode| *mode)
            .unwrap_or(AssistantMode::DryRun)
    }

    #[must_use]
    pub(crate) fn config_snapshot(&self) -> PlannerConfig {
        self.config
            .read()
            .map(|config| config.clone())
            .unwrap_or_default()
    }

    #[must_use]
    pub(crate) fn tasks_snapshot(&self) -> Vec<AssistantTask> {
        self.tasks
            .lock()
            .map(|store| store.tasks())
            .unwrap_or_default()
    }

    #[must_use]
    pub(crate) fn tasks_summary(&self) -> String {
        self.tasks
            .lock()
            .map(|store| store.summary())
            .unwrap_or_default()
    }

    #[must_use]
    pub(crate) fn notes_snapshot(&self) -> Vec<String> {
        self.tasks
            .lock()
            .map(|store| store.notes().to_vec())
            .unwrap_or_default()
    }

    pub(crate) fn add_note(&self, text: String) {
        if let Ok(mut store) = self.tasks.lock() {
            store.add_note(text);
        }
    }

    pub(crate) fn task_add(&self, title: String, activate: bool) -> AssistantTask {
        if let Ok(mut store) = self.tasks.lock() {
            store.add(title, activate)
        } else {
            AssistantTask {
                id: SafeU64::saturating(0),
                title,
                status: AssistantTaskStatus::Queued,
                outcome: None,
            }
        }
    }

    pub(crate) fn task_activate(&self, id: u64) -> Option<AssistantTask> {
        self.tasks.lock().ok()?.activate(id)
    }

    pub(crate) fn task_finish(
        &self,
        id: u64,
        status: AssistantTaskStatus,
        outcome: Option<String>,
    ) -> Option<AssistantTask> {
        self.tasks.lock().ok()?.finish(id, status, outcome)
    }

    pub(crate) fn next_confirm_id(&self) -> String {
        let seq = self.confirm_seq.fetch_add(1, Ordering::SeqCst) + 1;
        format!("confirm-{seq}")
    }

    pub(crate) fn take_stop_reason(&self) -> Option<String> {
        self.stop_reason
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
    }

    /// Answers a pending confirmation request. Returns false when the id is
    /// unknown (already answered, timed out or cancelled).
    pub fn confirm_reply(&self, confirm_id: &str, approved: bool) -> bool {
        let sender = self
            .pending_confirms
            .lock()
            .ok()
            .and_then(|mut pending| pending.remove(confirm_id));
        match sender {
            Some(tx) => {
                let _ = tx.send(approved);
                true
            }
            None => false,
        }
    }

    pub(crate) async fn set_planner_status(
        &self,
        state: &Base,
        new_state: AssistantPlannerState,
        detail: Option<String>,
    ) {
        if let Ok(mut status) = self.planner_status.write() {
            status.state = new_state;
            status.detail = detail.clone();
        }
        if let Some(notifier) = state.notifier() {
            notifier
                .notify_assistant(AssistantUpdate::PlannerState {
                    state: new_state,
                    detail,
                })
                .await;
        }
    }

    pub async fn set_mode(&self, state: &Base, mode: AssistantMode) -> AssistantMode {
        if let Ok(mut slot) = self.mode.write() {
            *slot = mode;
        }
        if let Some(notifier) = state.notifier() {
            notifier
                .notify_assistant(AssistantUpdate::ModeChanged { mode })
                .await;
        }
        mode
    }

    /// Updates planner settings and returns the effective values.
    pub fn set_config(&self, params: AssistantSetConfigParams) -> AssistantSetConfigResult {
        if let Ok(mut config) = self.config.write() {
            if let Some(planner_model) = params.planner_model {
                let trimmed = planner_model.trim().to_string();
                config.planner_model = (!trimmed.is_empty()).then_some(trimmed);
            }
            if let Some(decision_model) = params.decision_model {
                let trimmed = decision_model.trim().to_lowercase();
                if !trimmed.is_empty() {
                    config.decision_model = trimmed;
                }
            }
            if let Some(stt_model) = params.stt_model {
                let trimmed = stt_model.trim().to_string();
                config.stt_model = (!trimmed.is_empty()).then_some(trimmed);
            }
        }
        let config = self.config_snapshot();
        AssistantSetConfigResult {
            planner_model: config.planner_model.unwrap_or_else(|| "auto".to_string()),
            decision_model: config.decision_model,
            stt_model: Some(
                config
                    .stt_model
                    .unwrap_or_else(|| DEFAULT_ASSISTANT_STT_MODEL.to_string()),
            ),
        }
    }

    /// Starts a planner task on the desktop (Freefall-style).
    pub async fn run_task(
        self: &Arc<Self>,
        state: Arc<Orchestrator>,
        params: AssistantRunTaskParams,
    ) -> Result<AssistantRunTaskResult, String> {
        let text = params.text.trim().to_string();
        if text.is_empty() {
            return Err("Nội dung tác vụ đang trống.".to_string());
        }
        if let Some(mode) = params.mode {
            self.set_mode(&state, mode).await;
        }
        let desktop = {
            let rerun = {
                let mut guard = self.planner_running.lock().await;
                if let Some(handle) = guard.as_ref()
                    && !handle.task.is_finished()
                {
                    return Err(
                        "Trợ lý đang chạy một tác vụ khác. Hãy dừng tác vụ hiện tại trước."
                            .to_string(),
                    );
                }
                guard.take()
            };
            // One holder of the desktop: refused while a worker controls it.
            let desktop = state.worker_desktop.assistant_claim()?;
            if let Some(previous) = rerun {
                previous.cancel.cancel();
                let _ = tokio::time::timeout(Duration::from_millis(800), previous.task).await;
            }
            desktop
        };
        if let Ok(mut reason) = self.stop_reason.lock() {
            *reason = None;
        }
        windagent_desktop_control::init_process_dpi_awareness();

        // Planner tasks need vision: auto-enable primary-screen sharing when off.
        let needs_capture = {
            let snap = self.read_snapshot();
            snap.capture.mode == AssistantCaptureMode::Off
        };
        windagent_desktop_control::init_process_dpi_awareness();
        if needs_capture {
            let resolved = resolve_capture_config(AssistantCaptureMode::Screen, None).await;
            if let Ok(mut snap) = self.snapshot.write() {
                snap.capture = resolved;
            }
            self.emit_state(&state).await;
        }

        let title = truncate_chars(&text, 140);
        let task = self.task_add(title, true);
        if let Some(notifier) = state.notifier() {
            notifier
                .notify_assistant(AssistantUpdate::TaskList {
                    tasks: self.tasks_snapshot(),
                })
                .await;
        }
        self.set_planner_status(
            &state,
            AssistantPlannerState::Planning,
            Some("Đang chuẩn bị tác vụ…".to_string()),
        )
        .await;

        let cancel = CancellationToken::new();
        let task_id = task.id.get();
        let service = Arc::clone(self);
        let loop_state = Arc::clone(&state);
        let loop_cancel = cancel.clone();
        let loop_text = text.clone();
        let handle = tokio::spawn(async move {
            let _desktop = desktop;
            planner::run_planner(service, loop_state, task_id, loop_text, loop_cancel).await;
        });
        {
            let mut guard = self.planner_running.lock().await;
            *guard = Some(PlannerHandle {
                cancel,
                task: handle,
            });
        }
        Ok(AssistantRunTaskResult { task })
    }

    /// Stops the active planner task, releasing held keys/mouse when the loop exits.
    pub async fn stop_task(&self, state: Option<&Base>) -> AssistantPlannerState {
        if let Ok(mut reason) = self.stop_reason.lock() {
            *reason = Some("Đã dừng theo yêu cầu.".to_string());
        }
        let handle = {
            let mut guard = self.planner_running.lock().await;
            guard.take()
        };
        let mut had_task = false;
        if let Some(handle) = handle {
            had_task = true;
            handle.cancel.cancel();
            let _ = tokio::time::timeout(Duration::from_millis(1_200), handle.task).await;
        }
        if let Some(state) = state {
            if had_task {
                self.set_planner_status(
                    state,
                    AssistantPlannerState::Stopped,
                    Some("Đã dừng theo yêu cầu.".to_string()),
                )
                .await;
            } else if let Ok(status) = self.planner_status.read() {
                return status.state;
            }
        }
        self.planner_status
            .read()
            .map(|status| status.state)
            .unwrap_or(AssistantPlannerState::Idle)
    }

    /// Transcribes a push-to-talk PCM16k base64 clip via STT.
    pub async fn transcribe(
        self: &Arc<Self>,
        state: &Models,
        pcm16k_base64: String,
    ) -> Result<String, String> {
        let model = self.config_snapshot().stt_model;
        stt::transcribe_pcm(state, model.as_deref(), &pcm16k_base64).await
    }

    pub async fn list_sources() -> AssistantListSourcesResult {
        tokio::task::spawn_blocking(|| {
            let screens = list_screens()
                .into_iter()
                .map(|s| AssistantScreenSource {
                    id: s.id,
                    title: s.title,
                    width: SafeU64::saturating(u64::from(s.width)),
                    height: SafeU64::saturating(u64::from(s.height)),
                    is_primary: s.is_primary,
                })
                .collect();
            let windows = list_windows()
                .into_iter()
                .map(|w| AssistantWindowSource {
                    id: w.id,
                    title: w.title,
                    width: SafeU64::saturating(u64::from(w.width)),
                    height: SafeU64::saturating(u64::from(w.height)),
                })
                .collect();
            AssistantListSourcesResult { screens, windows }
        })
        .await
        .unwrap_or(AssistantListSourcesResult {
            screens: Vec::new(),
            windows: Vec::new(),
        })
    }

    pub fn set_context(&self, workspace_id: Option<WorkspaceId>, session_id: Option<SessionId>) {
        if let Ok(mut ctx) = self.context.write() {
            if workspace_id.is_some() {
                ctx.workspace_id = workspace_id;
            }
            if session_id.is_some() {
                ctx.session_id = session_id;
            }
        }
    }

    pub async fn set_capture(
        &self,
        state: &Base,
        mode: AssistantCaptureMode,
        target_id: Option<String>,
    ) -> Result<(AssistantCaptureMode, Option<String>, Option<String>), String> {
        let resolved = resolve_capture_config(mode, target_id).await;
        {
            if let Ok(mut snap) = self.snapshot.write() {
                snap.capture = resolved.clone();
            }
        }
        {
            let guard = self.running.lock().await;
            if let Some(session) = guard.as_ref() {
                let _ = session.capture_tx.send(resolved.clone());
            }
        }
        self.emit_state(state).await;

        // Send one immediate preview frame when enabled so the user sees what is selected
        // even before starting the voice call.
        if resolved.mode != AssistantCaptureMode::Off {
            let cap = resolved.clone();
            if let Ok(Ok(img)) = tokio::task::spawn_blocking(move || capture_raw(&cap)).await
                && let Some(preview) = encode_preview_frame(&img)
                && let Some(notifier) = state.notifier()
            {
                notifier.notify_assistant(preview).await;
            }
        }

        Ok((resolved.mode, resolved.target_id, resolved.target_title))
    }

    pub async fn start(
        self: &Arc<Self>,
        state: Arc<Orchestrator>,
        params: AssistantStartParams,
    ) -> Result<AssistantStartResult, String> {
        self.stop_inner(Some(&state), false).await;

        if params.workspace_id.is_some() || params.session_id.is_some() {
            self.set_context(params.workspace_id, params.session_id);
        }

        let model_id = params
            .model_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_ASSISTANT_MODEL)
            .to_string();
        let voice_name = params
            .voice_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_ASSISTANT_VOICE)
            .to_string();
        let system_prompt = params
            .system_prompt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_SYSTEM_PROMPT)
            .to_string();

        let capture_config = match params.capture_mode {
            Some(mode) => resolve_capture_config(mode, params.capture_target_id).await,
            None => self.read_snapshot().capture,
        };

        let provider = resolve_gemini_provider(&state);
        if !is_secure_base_url(&provider.base_url) {
            return Err("URL máy chủ Gemini không an toàn (yêu cầu HTTPS/WSS).".to_string());
        }
        let key = if provider.auth_for(Protocol::GeminiLive) == AuthKind::None {
            zeroize::Zeroizing::new(String::new())
        } else {
            read_gemini_key(&state)?
        };

        {
            if let Ok(mut snap) = self.snapshot.write() {
                snap.state = AssistantState::Connecting;
                snap.model_id = model_id.clone();
                snap.voice_name = voice_name.clone();
                snap.capture = capture_config.clone();
                snap.error = None;
            }
        }
        self.emit_state(&state).await;

        let (cmd_tx, cmd_rx) = mpsc::channel::<LiveCommand>(COMMAND_QUEUE_CAPACITY);
        let (capture_tx, capture_rx) = watch::channel(capture_config);
        let (ready_tx, ready_rx) = oneshot::channel::<Result<(), String>>();
        let cancel = CancellationToken::new();

        let service_ws = Arc::clone(self);
        let state_ws = Arc::clone(&state);
        let cancel_ws = cancel.clone();
        let cmd_tx_ws = cmd_tx.clone();
        let model_ws = model_id.clone();
        let voice_ws = voice_name.clone();
        let ws_task = tokio::spawn(async move {
            let mut ready_slot = Some(ready_tx);
            let outcome = run_live_websocket(
                Arc::clone(&service_ws),
                Arc::clone(&state_ws),
                provider,
                key,
                model_ws,
                voice_ws,
                system_prompt,
                cmd_tx_ws,
                cmd_rx,
                &mut ready_slot,
                cancel_ws.clone(),
            )
            .await;
            cancel_ws.cancel();
            match outcome {
                Ok(()) => {
                    if let Some(tx) = ready_slot.take() {
                        let _ = tx.send(Err("Kết nối Gemini Live đã đóng sớm.".to_string()));
                    }
                    if let Ok(mut snap) = service_ws.snapshot.write()
                        && snap.state != AssistantState::Error
                    {
                        snap.state = AssistantState::Idle;
                        snap.error = None;
                    }
                }
                Err(message) => {
                    state_ws
                        .log
                        .log("assistant_session_error", json!({ "error": message }));
                    if let Some(tx) = ready_slot.take() {
                        let _ = tx.send(Err(message.clone()));
                    }
                    if let Ok(mut snap) = service_ws.snapshot.write() {
                        snap.state = AssistantState::Error;
                        snap.error = Some(message);
                    }
                }
            }
            service_ws.emit_state(&state_ws).await;
        });

        let ready_res =
            tokio::time::timeout(CONNECT_TIMEOUT + Duration::from_secs(2), ready_rx).await;
        match ready_res {
            Ok(Ok(Ok(()))) => {}
            Ok(Ok(Err(message))) => {
                cancel.cancel();
                ws_task.abort();
                if let Ok(mut snap) = self.snapshot.write() {
                    snap.state = AssistantState::Error;
                    snap.error = Some(message.clone());
                }
                self.emit_state(&state).await;
                return Err(message);
            }
            Ok(Err(_)) => {
                cancel.cancel();
                ws_task.abort();
                let message =
                    "Tác vụ kết nối Gemini Live dừng đột ngột trước khi hoàn tất thiết lập."
                        .to_string();
                state
                    .log
                    .log("assistant_session_error", json!({ "error": message }));
                if let Ok(mut snap) = self.snapshot.write() {
                    snap.state = AssistantState::Error;
                    snap.error = Some(message.clone());
                }
                self.emit_state(&state).await;
                return Err(message);
            }
            Err(_) => {
                cancel.cancel();
                ws_task.abort();
                let message = "Quá thời gian kết nối tới Google Gemini Live API.".to_string();
                state
                    .log
                    .log("assistant_session_error", json!({ "error": message }));
                if let Ok(mut snap) = self.snapshot.write() {
                    snap.state = AssistantState::Error;
                    snap.error = Some(message.clone());
                }
                self.emit_state(&state).await;
                return Err(message);
            }
        }

        let state_cap = Arc::clone(&state);
        let cancel_cap = cancel.clone();
        let cmd_tx_cap = cmd_tx.clone();
        let capture_task = tokio::spawn(async move {
            run_capture_loop(state_cap, cmd_tx_cap, capture_rx, cancel_cap).await;
        });

        {
            let mut guard = self.running.lock().await;
            *guard = Some(RunningSession {
                cmd_tx,
                capture_tx,
                cancel,
                ws_task,
                capture_task,
            });
        }

        Ok(AssistantStartResult {
            state: AssistantState::Connected,
            model_id,
            voice_name,
        })
    }

    pub async fn stop(&self, state: Option<&Base>) {
        self.stop_inner(state, true).await;
    }

    async fn stop_inner(&self, state: Option<&Base>, emit: bool) {
        let prev = {
            let mut guard = self.running.lock().await;
            guard.take()
        };
        if let Some(session) = prev {
            let _ = session.cmd_tx.try_send(LiveCommand::Stop);
            session.cancel.cancel();
            session.capture_task.abort();
            let _ = tokio::time::timeout(Duration::from_millis(800), session.ws_task).await;
        }
        if let Ok(mut snap) = self.snapshot.write() {
            snap.state = AssistantState::Idle;
            snap.error = None;
        }
        if emit && let Some(state) = state {
            self.emit_state(state).await;
        }
    }

    pub async fn send_audio(&self, pcm16k_base64: String) -> Result<(), String> {
        if pcm16k_base64.is_empty() {
            return Ok(());
        }
        let tx = {
            let guard = self.running.lock().await;
            guard.as_ref().map(|s| s.cmd_tx.clone())
        };
        let Some(tx) = tx else {
            return Err("Phiên Trợ lý ảo chưa được bật.".to_string());
        };
        // Drop oldest/overflow gracefully for live audio rather than stalling RPC callers.
        let _ = tx.try_send(LiveCommand::SendAudio(pcm16k_base64));
        Ok(())
    }

    pub async fn send_text(&self, text: String) -> Result<(), String> {
        let trimmed = text.trim().to_string();
        if trimmed.is_empty() {
            return Ok(());
        }
        let tx = {
            let guard = self.running.lock().await;
            guard.as_ref().map(|s| s.cmd_tx.clone())
        };
        let Some(tx) = tx else {
            return Err("Phiên Trợ lý ảo chưa được bật.".to_string());
        };
        tx.send(LiveCommand::SendText(trimmed))
            .await
            .map_err(|_| "Kết nối Trợ lý ảo đã đóng.".to_string())
    }

    fn read_snapshot(&self) -> SnapshotState {
        self.snapshot.read().map(|s| s.clone()).unwrap_or_default()
    }

    fn read_context(&self) -> ActiveContext {
        self.context.read().map(|c| c.clone()).unwrap_or_default()
    }

    async fn emit_state(&self, state: &Base) {
        let snap = self.read_snapshot();
        if let Some(notifier) = state.notifier() {
            notifier
                .notify_assistant(AssistantUpdate::StateChanged {
                    state: snap.state,
                    model_id: snap.model_id,
                    voice_name: snap.voice_name,
                    capture_mode: snap.capture.mode,
                    capture_target_id: snap.capture.target_id,
                    capture_target_title: snap.capture.target_title,
                    error: snap.error,
                })
                .await;
        }
    }
}

pub(crate) fn truncate_chars(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        value.to_string()
    } else {
        let mut out: String = value.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

pub(crate) fn truncate_for_error(value: &str) -> String {
    truncate_chars(value.trim(), 240)
}

fn read_gemini_key(state: &Models) -> Result<zeroize::Zeroizing<String>, String> {
    let key = state
        .credentials
        .read(&ProviderId::from("gemini"))
        .map_err(|_| {
            "Không đọc được API key cho nhà cung cấp Gemini từ kho bảo mật Windows.".to_string()
        })?
        .ok_or_else(|| {
            "Chưa cấu hình API key cho nhà cung cấp Gemini. Hãy nhập Gemini API key trước khi bật Trợ lý ảo."
                .to_string()
        })?;
    if key.trim().is_empty() {
        return Err(
            "Gemini API key đang trống. Hãy thiết lập API key trong mục Nhà cung cấp.".to_string(),
        );
    }
    Ok(key)
}

pub(crate) fn resolve_gemini_provider(state: &Models) -> Provider {
    let provider = state
        .gateway
        .providers()
        .into_iter()
        .find(|p| p.id.as_str() == "gemini")
        .or_else(|| {
            Provider::builtins()
                .into_iter()
                .find(|p| p.id.as_str() == "gemini")
        })
        .expect("builtin gemini provider must exist");
    #[cfg(debug_assertions)]
    if let Ok(base) = std::env::var("WINDAGENT_TEST_GEMINI_BASE_URL") {
        let base = base.trim();
        if !base.is_empty() && is_secure_base_url(base) {
            return Provider {
                base_url: base.to_owned(),
                auth: AuthKind::None,
                ..provider
            };
        }
    }
    provider
}

async fn resolve_capture_config(
    mode: AssistantCaptureMode,
    target_id: Option<String>,
) -> CaptureConfig {
    match mode {
        AssistantCaptureMode::Off => CaptureConfig::default(),
        AssistantCaptureMode::Screen => {
            let target = target_id.clone();
            tokio::task::spawn_blocking(move || {
                let screens = list_screens();
                let chosen = target
                    .as_deref()
                    .and_then(|id| screens.iter().find(|s| s.id == id))
                    .or_else(|| screens.iter().find(|s| s.is_primary))
                    .or_else(|| screens.first());
                match chosen {
                    Some(screen) => CaptureConfig {
                        mode: AssistantCaptureMode::Screen,
                        target_id: Some(screen.id.clone()),
                        target_title: Some(screen.title.clone()),
                    },
                    None => CaptureConfig {
                        mode: AssistantCaptureMode::Screen,
                        target_id: target,
                        target_title: Some("Toàn màn hình".to_string()),
                    },
                }
            })
            .await
            .unwrap_or(CaptureConfig {
                mode: AssistantCaptureMode::Screen,
                target_id,
                target_title: Some("Toàn màn hình".to_string()),
            })
        }
        AssistantCaptureMode::Window => {
            let target = target_id.clone();
            tokio::task::spawn_blocking(move || {
                let windows = list_windows();
                let chosen = target
                    .as_deref()
                    .and_then(|id| windows.iter().find(|w| w.id == id))
                    .or_else(|| windows.first());
                match chosen {
                    Some(win) => CaptureConfig {
                        mode: AssistantCaptureMode::Window,
                        target_id: Some(win.id.clone()),
                        target_title: Some(win.title.clone()),
                    },
                    None => CaptureConfig {
                        mode: AssistantCaptureMode::Window,
                        target_id: target,
                        target_title: Some("Cửa sổ Windows".to_string()),
                    },
                }
            })
            .await
            .unwrap_or(CaptureConfig {
                mode: AssistantCaptureMode::Window,
                target_id,
                target_title: Some("Cửa sổ Windows".to_string()),
            })
        }
    }
}

fn capture_raw(config: &CaptureConfig) -> Result<RawRgbImage, String> {
    match config.mode {
        AssistantCaptureMode::Off => Err("Chia sẻ màn hình đang tắt.".to_string()),
        AssistantCaptureMode::Screen => {
            capture_screen(config.target_id.as_deref(), GEMINI_FRAME_MAX_WIDTH)
        }
        AssistantCaptureMode::Window => {
            let target = config
                .target_id
                .as_deref()
                .ok_or_else(|| "Chưa chọn cửa sổ để chia sẻ.".to_string())?;
            capture_window(target, GEMINI_FRAME_MAX_WIDTH)
        }
    }
}

fn encode_gemini_png(img: &RawRgbImage) -> Vec<u8> {
    let png = encode_png_rgb(img.width, img.height, &img.rgb);
    if png.len() <= MAX_GEMINI_PNG_BYTES || img.width <= GEMINI_FRAME_FALLBACK_WIDTH {
        return png;
    }
    let (w, h, smaller) = resize_rgb(img.width, img.height, &img.rgb, GEMINI_FRAME_FALLBACK_WIDTH);
    encode_png_rgb(w, h, &smaller)
}

fn encode_preview_frame(img: &RawRgbImage) -> Option<AssistantUpdate> {
    let (pw, ph, prgb) = resize_rgb(img.width, img.height, &img.rgb, PREVIEW_FRAME_MAX_WIDTH);
    if pw == 0 || ph == 0 {
        return None;
    }
    let png = encode_png_rgb(pw, ph, &prgb);
    if png.len() > MAX_PREVIEW_PNG_BYTES {
        let (pw2, ph2, prgb2) = resize_rgb(img.width, img.height, &img.rgb, 360);
        let png2 = encode_png_rgb(pw2, ph2, &prgb2);
        return Some(AssistantUpdate::ScreenFrame {
            mime_type: "image/png".to_string(),
            data_base64: encode_base64(&png2),
            width: SafeU64::saturating(u64::from(pw2)),
            height: SafeU64::saturating(u64::from(ph2)),
            source_title: img.source_title.clone(),
        });
    }
    Some(AssistantUpdate::ScreenFrame {
        mime_type: "image/png".to_string(),
        data_base64: encode_base64(&png),
        width: SafeU64::saturating(u64::from(pw)),
        height: SafeU64::saturating(u64::from(ph)),
        source_title: img.source_title.clone(),
    })
}

async fn run_capture_loop(
    state: Arc<Orchestrator>,
    cmd_tx: mpsc::Sender<LiveCommand>,
    mut capture_rx: watch::Receiver<CaptureConfig>,
    cancel: CancellationToken,
) {
    let mut interval = tokio::time::interval(CAPTURE_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_hash: Option<u64> = None;
    let mut unchanged_ticks: u32 = 0;

    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            changed = capture_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                last_hash = None;
                unchanged_ticks = HEARTBEAT_EVERY_TICKS;
            }
            _ = interval.tick() => {}
        }

        let config = capture_rx.borrow().clone();
        if config.mode == AssistantCaptureMode::Off {
            last_hash = None;
            continue;
        }

        let captured = tokio::task::spawn_blocking(move || capture_raw(&config)).await;
        let Ok(Ok(img)) = captured else {
            continue;
        };

        let frame_hash = hash_rgb_sample(&img.rgb);
        let changed = last_hash != Some(frame_hash);
        if !changed {
            unchanged_ticks = unchanged_ticks.saturating_add(1);
            if unchanged_ticks < HEARTBEAT_EVERY_TICKS {
                continue;
            }
        }
        last_hash = Some(frame_hash);
        unchanged_ticks = 0;

        let encoded = tokio::task::spawn_blocking(move || {
            let gemini_png = encode_gemini_png(&img);
            let gemini_b64 = encode_base64(&gemini_png);
            let preview = encode_preview_frame(&img);
            (gemini_b64, preview)
        })
        .await;

        let Ok((gemini_b64, preview)) = encoded else {
            continue;
        };

        let _ = cmd_tx.try_send(LiveCommand::SendVideo {
            mime_type: "image/png".to_string(),
            data_base64: gemini_b64,
        });

        if changed
            && let Some(preview_update) = preview
            && let Some(notifier) = state.notifier()
        {
            notifier.notify_assistant(preview_update).await;
        }
    }
}

/// Ensures a single default rustls `CryptoProvider` (`aws-lc-rs`) is installed before
/// opening TLS WebSocket connections (required when both `ring` and `aws-lc-rs`
/// are present in the dependency graph).
pub(crate) fn ensure_rustls_crypto_provider() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

pub(crate) fn build_ws_request(
    provider: &Provider,
    key: &str,
) -> Result<async_tungstenite::tungstenite::http::Request<()>, String> {
    let mut ws_req = provider
        .gemini_live_ws_url()
        .into_client_request()
        .map_err(|error| format!("URL Gemini Live không hợp lệ: {error}"))?;
    let headers = ws_req.headers_mut();
    match provider.auth_for(Protocol::GeminiLive) {
        AuthKind::XGoogApiKey => {
            let value = HeaderValue::from_str(key)
                .map_err(|_| "API key Gemini chứa ký tự không hợp lệ.".to_string())?;
            headers.insert(HeaderName::from_static("x-goog-api-key"), value);
        }
        AuthKind::Bearer => {
            let value = HeaderValue::from_str(&format!("Bearer {key}"))
                .map_err(|_| "API key không hợp lệ.".to_string())?;
            headers.insert(AUTHORIZATION, value);
        }
        AuthKind::XApiKey => {
            let value =
                HeaderValue::from_str(key).map_err(|_| "API key không hợp lệ.".to_string())?;
            headers.insert(HeaderName::from_static("x-api-key"), value);
        }
        AuthKind::None => {}
    }
    Ok(ws_req)
}

/// True when Gemini rejected the session because of quota / billing limits.
fn is_quota_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("quota") || lower.contains("exhausted") || lower.contains("billing")
}

#[allow(clippy::too_many_arguments)]
async fn run_live_websocket(
    service: Arc<AssistantService>,
    state: Arc<Orchestrator>,
    provider: Provider,
    key: zeroize::Zeroizing<String>,
    model_id: String,
    voice_name: String,
    system_prompt: String,
    cmd_tx: mpsc::Sender<LiveCommand>,
    mut cmd_rx: mpsc::Receiver<LiveCommand>,
    ready_slot: &mut Option<oneshot::Sender<Result<(), String>>>,
    cancel: CancellationToken,
) -> Result<(), String> {
    ensure_rustls_crypto_provider();
    // Gemini closes the socket with a quota error at setup when the key has no Search-grounding
    // quota for the model. Retry once without `googleSearch` so the voice assistant still works.
    let mut use_google_search = true;
    let mut socket = 'attempt: loop {
        let ws_req = build_ws_request(&provider, key.as_str())?;
        let (mut socket, _resp) = tokio::select! {
            biased;
            () = cancel.cancelled() => return Ok(()),
            res = tokio::time::timeout(CONNECT_TIMEOUT, async_tungstenite::tokio::connect_async(ws_req)) => {
                match res {
                    Err(_) => return Err("Quá thời gian kết nối tới Google Gemini Live API.".to_string()),
                    Ok(Err(error)) => return Err(format!("Không thể kết nối Gemini Live API: {error}")),
                    Ok(Ok(pair)) => pair,
                }
            }
        };

        // 1. Send `BidiGenerateContentSetup`.
        let setup = build_setup_frame(&model_id, &voice_name, &system_prompt, use_google_search);
        let setup_text = serde_json::to_string(&setup)
            .map_err(|error| format!("Không mã hóa được cấu hình setup: {error}"))?;
        socket
            .send(WsMessage::Text(setup_text.into()))
            .await
            .map_err(|error| format!("Gửi cấu hình Gemini Live thất bại: {error}"))?;

        // 2. Await `setupComplete`; a server-side rejection breaks out with its message.
        let failure: String = loop {
            let next = tokio::select! {
                biased;
                () = cancel.cancelled() => return Ok(()),
                msg = tokio::time::timeout(CONNECT_TIMEOUT, socket.next()) => match msg {
                    Err(_) => return Err("Quá thời gian chờ setupComplete từ Gemini Live.".to_string()),
                    Ok(None) => return Err("Kết nối Gemini Live đã đóng trước khi hoàn tất thiết lập.".to_string()),
                    Ok(Some(Err(error))) => return Err(format!("Lỗi WebSocket Gemini Live: {error}")),
                    Ok(Some(Ok(message))) => message,
                }
            };
            match next {
                WsMessage::Text(text) => {
                    let value: Value = serde_json::from_str(text.as_str()).map_err(|error| {
                        format!("Khung JSON không hợp lệ từ Gemini Live: {error}")
                    })?;
                    if let Some(error) = value.get("error").filter(|v| !v.is_null()) {
                        break extract_error_message(error);
                    }
                    if value.get("setupComplete").is_some() {
                        break 'attempt socket;
                    }
                }
                WsMessage::Binary(bytes) => {
                    let value: Value = serde_json::from_slice(&bytes)
                        .map_err(|error| format!("Khung binary JSON không hợp lệ: {error}"))?;
                    if let Some(error) = value.get("error").filter(|v| !v.is_null()) {
                        break extract_error_message(error);
                    }
                    if value.get("setupComplete").is_some() {
                        break 'attempt socket;
                    }
                }
                WsMessage::Ping(payload) => {
                    let _ = socket.send(WsMessage::Pong(payload)).await;
                }
                WsMessage::Close(frame) => {
                    let reason = frame
                        .map(|f| format!("({}) {}", u16::from(f.code), f.reason))
                        .unwrap_or_else(|| "không rõ lý do".to_string());
                    break format!("Gemini Live từ chối kết nối: {reason}");
                }
                WsMessage::Pong(_) | WsMessage::Frame(_) => {}
            }
        };

        if use_google_search && is_quota_error(&failure) {
            use_google_search = false;
            state.log.log(
                "assistant_google_search_disabled",
                json!({ "model": model_id, "reason": failure }),
            );
            if let Some(notifier) = state.notifier() {
                notifier
                    .notify_assistant(AssistantUpdate::ToolActivity {
                        call_id: "setup-google-search".to_string(),
                        name: "google_search".to_string(),
                        status: AssistantToolStatus::Failed,
                        summary: "Google Search không khả dụng với API key này (hết quota); trợ lý chạy không có tra cứu web."
                            .to_string(),
                    })
                    .await;
            }
            continue 'attempt;
        }
        return Err(failure);
    };
    drop(key);

    {
        if let Ok(mut snap) = service.snapshot.write() {
            snap.state = AssistantState::Connected;
            snap.error = None;
        }
    }
    state.log.log(
        "assistant_connected",
        json!({ "model": model_id, "voice": voice_name }),
    );
    service.emit_state(&state).await;
    if let Some(tx) = ready_slot.take() {
        let _ = tx.send(Ok(()));
    }

    let mut saw_output_transcription = false;
    let mut pending_tool_calls = HashSet::<String>::new();

    // 3. Full-duplex bidirectional event loop.
    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else { break };
                match cmd {
                    LiveCommand::Stop => break,
                    LiveCommand::SendAudio(data) => {
                        // Gemini Live closes with 1008 if `realtimeInput` arrives while a toolCall is pending.
                        if !pending_tool_calls.is_empty() {
                            continue;
                        }
                        let payload = json!({
                            "realtimeInput": {
                                "audio": {
                                    "mimeType": "audio/pcm;rate=16000",
                                    "data": data,
                                }
                            }
                        });
                        if let Ok(text) = serde_json::to_string(&payload)
                            && let Err(error) = socket.send(WsMessage::Text(text.into())).await
                        {
                            return Err(format!("Mất kết nối khi gửi âm thanh: {error}"));
                        }
                    }
                    LiveCommand::SendVideo { mime_type, data_base64 } => {
                        if !pending_tool_calls.is_empty() {
                            continue;
                        }
                        let payload = json!({
                            "realtimeInput": {
                                "video": {
                                    "mimeType": mime_type,
                                    "data": data_base64,
                                }
                            }
                        });
                        if let Ok(text) = serde_json::to_string(&payload)
                            && let Err(error) = socket.send(WsMessage::Text(text.into())).await
                        {
                            return Err(format!("Mất kết nối khi gửi khung màn hình: {error}"));
                        }
                    }
                    LiveCommand::SendText(user_text) => {
                        let payload = json!({
                            "clientContent": {
                                "turns": [{
                                    "role": "user",
                                    "parts": [{ "text": user_text }]
                                }],
                                "turnComplete": true
                            }
                        });
                        if let Ok(text) = serde_json::to_string(&payload)
                            && let Err(error) = socket.send(WsMessage::Text(text.into())).await
                        {
                            return Err(format!("Mất kết nối khi gửi tin nhắn: {error}"));
                        }
                    }
                    LiveCommand::SendToolResponse { call_id, name, response } => {
                        pending_tool_calls.remove(&call_id);
                        let payload = json!({
                            "toolResponse": {
                                "functionResponses": [{
                                    "id": call_id,
                                    "name": name,
                                    "response": response,
                                }]
                            }
                        });
                        if let Ok(text) = serde_json::to_string(&payload)
                            && let Err(error) = socket.send(WsMessage::Text(text.into())).await
                        {
                            return Err(format!("Mất kết nối khi gửi kết quả công cụ: {error}"));
                        }
                    }
                }
            }
            incoming = socket.next() => {
                let Some(message) = incoming else {
                    break;
                };
                let message = message.map_err(|error| format!("Lỗi nhận dữ liệu từ Gemini Live: {error}"))?;
                let frame_value: Option<Value> = match message {
                    WsMessage::Text(text) => serde_json::from_str(text.as_str()).ok(),
                    WsMessage::Binary(bytes) => serde_json::from_slice(&bytes).ok(),
                    WsMessage::Ping(payload) => {
                        let _ = socket.send(WsMessage::Pong(payload)).await;
                        None
                    }
                    WsMessage::Close(frame) => {
                        if let Some(frame) = frame {
                            let code = u16::from(frame.code);
                            if code != 1000 && code != 1001 {
                                return Err(format!(
                                    "Gemini Live đóng kết nối ({code}): {}",
                                    frame.reason
                                ));
                            }
                        }
                        break;
                    }
                    WsMessage::Pong(_) | WsMessage::Frame(_) => None,
                };

                let Some(value) = frame_value else { continue };
                if let Some(error) = value.get("error").filter(|v| !v.is_null()) {
                    return Err(extract_error_message(error));
                }
                if let Some(ids) = value
                    .get("toolCallCancellation")
                    .and_then(|c| c.get("ids"))
                    .and_then(Value::as_array)
                {
                    for id in ids.iter().filter_map(Value::as_str) {
                        pending_tool_calls.remove(id);
                    }
                }

                let parsed = parse_server_frame(&value, &mut saw_output_transcription);
                if let Some(notifier) = state.notifier() {
                    for update in parsed.updates {
                        notifier.notify_assistant(update).await;
                    }
                }
                for call in parsed.tool_calls {
                    pending_tool_calls.insert(call.id.clone());
                    let svc = Arc::clone(&service);
                    let st = Arc::clone(&state);
                    let tx = cmd_tx.clone();
                    tokio::spawn(async move {
                        execute_assistant_tool(svc, st, tx, call).await;
                    });
                }
            }
        }
    }

    let _ = tokio::time::timeout(Duration::from_millis(600), socket.close(None)).await;
    Ok(())
}

/// Builds the initial `BidiGenerateContentSetup` payload for Gemini 4 Live.
pub(crate) fn build_setup_frame(
    model_id: &str,
    voice_name: &str,
    system_prompt: &str,
    google_search: bool,
) -> Value {
    let trimmed = model_id.trim();
    let model = if trimmed.starts_with("models/") {
        trimmed.to_string()
    } else {
        format!("models/{trimmed}")
    };
    let mut tools = Vec::new();
    let mut prompt = system_prompt.to_string();
    if google_search {
        tools.push(json!({ "googleSearch": {} }));
    } else {
        prompt.push_str(
            "\nLưu ý: Google Search hiện không khả dụng. Nếu cần thông tin trên web, hãy nói rõ bạn không tra cứu được thay vì đoán.",
        );
    }
    tools.push(json!({ "functionDeclarations": assistant_tool_declarations() }));

    json!({
        "setup": {
            "model": model,
            "generationConfig": {
                "responseModalities": ["AUDIO"],
                "speechConfig": {
                    "voiceConfig": {
                        "prebuiltVoiceConfig": {
                            "voiceName": voice_name
                        }
                    }
                }
            },
            "systemInstruction": {
                "parts": [{ "text": prompt }]
            },
            "inputAudioTranscription": {},
            "outputAudioTranscription": {},
            "tools": tools
        }
    })
}

fn assistant_tool_declarations() -> Value {
    json!([
        {
            "name": "workspace_tree",
            "description": "Liệt kê cây thư mục và tệp trong workspace đang mở của WindAgent.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "path": {
                        "type": "STRING",
                        "description": "Đường dẫn tương đối trong workspace (để trống là thư mục gốc)."
                    },
                    "depth": {
                        "type": "INTEGER",
                        "description": "Độ sâu duyệt thư mục (1 đến 3, mặc định 2)."
                    }
                }
            }
        },
        {
            "name": "workspace_read_file",
            "description": "Đọc nội dung một tệp văn bản/mã nguồn trong workspace đang mở.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "path": {
                        "type": "STRING",
                        "description": "Đường dẫn tương đối của tệp cần đọc."
                    },
                    "start_line": {
                        "type": "INTEGER",
                        "description": "Dòng bắt đầu (bắt đầu từ 1, mặc định 1)."
                    },
                    "max_lines": {
                        "type": "INTEGER",
                        "description": "Số dòng tối đa cần đọc (mặc định 180, tối đa 400)."
                    }
                },
                "required": ["path"]
            }
        },
        {
            "name": "workspace_search",
            "description": "Tìm kiếm chuỗi hoặc biểu thức chính quy trong mã nguồn workspace đang mở.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "query": {
                        "type": "STRING",
                        "description": "Từ khóa hoặc mẫu tìm kiếm."
                    },
                    "glob": {
                        "type": "STRING",
                        "description": "Bộ lọc tệp tùy chọn, ví dụ '*.ts' hoặc '*.rs'."
                    }
                },
                "required": ["query"]
            }
        },
        {
            "name": "workspace_recent_changes",
            "description": "Xem danh sách các tập thay đổi (changesets) gần nhất trong workspace hiện tại.",
            "parameters": {
                "type": "OBJECT",
                "properties": {}
            }
        },
        {
            "name": "session_summary",
            "description": "Xem các tin nhắn và trạng thái gần nhất của phiên lập trình WindAgent đang mở.",
            "parameters": {
                "type": "OBJECT",
                "properties": {}
            }
        },
        {
            "name": "delegate_to_agent",
            "description": "Giao một yêu cầu lập trình, sửa mã, chạy kiểm thử hoặc thực hiện tác vụ trực tiếp cho tác tử WindAgent chính trong phiên đang mở.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "prompt": {
                        "type": "STRING",
                        "description": "Chỉ dẫn rõ ràng, cụ thể để tác tử WindAgent chính thực thi."
                    }
                },
                "required": ["prompt"]
            }
        },
        {
            "name": "capture_screen_now",
            "description": "Chụp ngay một khung hình mới nhất từ màn hình hoặc cửa sổ đang chia sẻ để quan sát rõ hơn.",
            "parameters": {
                "type": "OBJECT",
                "properties": {}
            }
        }
    ])
}

#[derive(Debug, Clone)]
pub(crate) struct IncomingToolCall {
    pub id: String,
    pub name: String,
    pub args: Value,
}

#[derive(Debug, Default)]
pub(crate) struct ParsedServerFrame {
    pub updates: Vec<AssistantUpdate>,
    pub tool_calls: Vec<IncomingToolCall>,
}

pub(crate) fn parse_server_frame(
    value: &Value,
    saw_output_transcription: &mut bool,
) -> ParsedServerFrame {
    let mut out = ParsedServerFrame::default();

    if let Some(tool_call) = value.get("toolCall").and_then(Value::as_object)
        && let Some(calls) = tool_call.get("functionCalls").and_then(Value::as_array)
    {
        for (idx, call) in calls.iter().enumerate() {
            if let Some(map) = call.as_object() {
                let name = map
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let id = map
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("live-call-{idx}"));
                let args = map.get("args").cloned().unwrap_or_else(|| json!({}));
                if !name.is_empty() {
                    out.tool_calls.push(IncomingToolCall { id, name, args });
                }
            }
        }
    }

    if let Some(server) = value.get("serverContent").and_then(Value::as_object) {
        if server.get("interrupted").and_then(Value::as_bool) == Some(true) {
            *saw_output_transcription = false;
            out.updates.push(AssistantUpdate::Interrupted);
        }

        if let Some(input_tr) = server.get("inputTranscription").and_then(Value::as_object) {
            let text = input_tr
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let finished = input_tr
                .get("finished")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if !text.is_empty() || finished {
                out.updates.push(AssistantUpdate::InputTranscript {
                    text: text.to_string(),
                    finished,
                });
            }
        }

        if let Some(output_tr) = server.get("outputTranscription").and_then(Value::as_object) {
            let text = output_tr
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let finished = output_tr
                .get("finished")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if !text.is_empty() || finished {
                *saw_output_transcription = true;
                out.updates.push(AssistantUpdate::OutputTranscript {
                    text: text.to_string(),
                    finished,
                });
            }
        }

        if let Some(parts) = server
            .get("modelTurn")
            .and_then(|turn| turn.get("parts"))
            .and_then(Value::as_array)
        {
            for part in parts {
                if let Some(inline) = part.get("inlineData").and_then(Value::as_object) {
                    let mime = inline
                        .get("mimeType")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if mime.starts_with("audio/")
                        && let Some(data) = inline.get("data").and_then(Value::as_str)
                        && !data.is_empty()
                    {
                        out.updates.push(AssistantUpdate::AudioChunk {
                            pcm24k_base64: data.to_string(),
                        });
                    }
                }
                let is_thought = part.get("thought").and_then(Value::as_bool) == Some(true);
                if !is_thought
                    && !*saw_output_transcription
                    && let Some(text) = part.get("text").and_then(Value::as_str)
                    && !text.is_empty()
                {
                    out.updates.push(AssistantUpdate::OutputTranscript {
                        text: text.to_string(),
                        finished: false,
                    });
                }
            }
        }

        if let Some(sources) = parse_grounding_sources(server.get("groundingMetadata"))
            && !sources.is_empty()
        {
            out.updates
                .push(AssistantUpdate::GroundingSources { sources });
        }

        if server.get("turnComplete").and_then(Value::as_bool) == Some(true) {
            *saw_output_transcription = false;
            out.updates.push(AssistantUpdate::TurnComplete);
        }
    }

    out
}

fn parse_grounding_sources(meta: Option<&Value>) -> Option<Vec<AssistantSource>> {
    let chunks = meta?.get("groundingChunks")?.as_array()?;
    let mut sources = Vec::new();
    for chunk in chunks {
        let Some(web) = chunk.get("web").and_then(Value::as_object) else {
            continue;
        };
        let Some(url) = web
            .get("uri")
            .and_then(Value::as_str)
            .filter(|u| !u.is_empty())
        else {
            continue;
        };
        let title = web
            .get("title")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .unwrap_or(url);
        sources.push(AssistantSource {
            title: title.to_string(),
            url: url.to_string(),
        });
    }
    Some(sources)
}

async fn execute_assistant_tool(
    service: Arc<AssistantService>,
    state: Arc<Orchestrator>,
    cmd_tx: mpsc::Sender<LiveCommand>,
    call: IncomingToolCall,
) {
    let summary = tool_running_summary(&call.name, &call.args);
    if let Some(notifier) = state.notifier() {
        notifier
            .notify_assistant(AssistantUpdate::ToolActivity {
                call_id: call.id.clone(),
                name: call.name.clone(),
                status: AssistantToolStatus::Running,
                summary,
            })
            .await;
    }

    let outcome = run_tool(&service, &state, &cmd_tx, &call).await;
    let (status, done_summary, response_value) = match outcome {
        Ok((done_summary, value)) => (AssistantToolStatus::Completed, done_summary, value),
        Err(error_msg) => (
            AssistantToolStatus::Failed,
            error_msg.clone(),
            json!({ "ok": false, "error": error_msg }),
        ),
    };

    if let Some(notifier) = state.notifier() {
        notifier
            .notify_assistant(AssistantUpdate::ToolActivity {
                call_id: call.id.clone(),
                name: call.name.clone(),
                status,
                summary: done_summary,
            })
            .await;
    }

    let _ = cmd_tx
        .send(LiveCommand::SendToolResponse {
            call_id: call.id,
            name: call.name,
            response: response_value,
        })
        .await;
}

fn tool_running_summary(name: &str, args: &Value) -> String {
    match name {
        "workspace_tree" => {
            let p = args.get("path").and_then(Value::as_str).unwrap_or("");
            if p.is_empty() {
                "Đang xem cây thư mục workspace…".to_string()
            } else {
                format!("Đang xem thư mục {p}…")
            }
        }
        "workspace_read_file" => {
            let p = args.get("path").and_then(Value::as_str).unwrap_or("tệp");
            format!("Đang đọc tệp {p}…")
        }
        "workspace_search" => {
            let q = args.get("query").and_then(Value::as_str).unwrap_or("");
            format!("Đang tìm kiếm \"{q}\" trong workspace…")
        }
        "workspace_recent_changes" => "Đang kiểm tra thay đổi gần đây…".to_string(),
        "session_summary" => "Đang đọc trạng thái phiên WindAgent…".to_string(),
        "delegate_to_agent" => "Đang giao việc sang tác tử WindAgent chính…".to_string(),
        "capture_screen_now" => "Đang chụp ảnh màn hình tức thời…".to_string(),
        other => format!("Đang chạy công cụ {other}…"),
    }
}

async fn run_tool(
    service: &Arc<AssistantService>,
    state: &crate::vm::Machines,
    cmd_tx: &mpsc::Sender<LiveCommand>,
    call: &IncomingToolCall,
) -> Result<(String, Value), String> {
    let ctx = service.read_context();
    match call.name.as_str() {
        "workspace_tree" => {
            let ws_id = ctx
                .workspace_id
                .ok_or_else(|| "Hiện chưa có workspace nào được mở.".to_string())?;
            let actor = state
                .ensure_workspace(&ws_id)
                .await
                .map_err(|_| "Không mở được workspace hiện tại.".to_string())?;
            let workspace = Arc::clone(&actor.workspace);
            let path = call
                .args
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let depth = call
                .args
                .get("depth")
                .and_then(Value::as_u64)
                .unwrap_or(2)
                .clamp(1, 3) as u32;
            let entries = tokio::task::spawn_blocking(move || {
                let resolved = resolve(&workspace, &path, None).map_err(|e| format!("{e:?}"))?;
                list_tree(&workspace, &resolved, depth, false).map_err(|e| format!("{e:?}"))
            })
            .await
            .map_err(|_| "Lỗi thực thi liệt kê thư mục.".to_string())??;
            let total = entries.len();
            let limited: Vec<Value> = entries
                .into_iter()
                .take(200)
                .map(|e| json!({ "path": e.path, "kind": format!("{:?}", e.kind).to_lowercase() }))
                .collect();
            Ok((
                format!("Đã liệt kê {} mục trong workspace.", limited.len()),
                json!({ "ok": true, "total": total, "entries": limited }),
            ))
        }
        "workspace_read_file" => {
            let ws_id = ctx
                .workspace_id
                .ok_or_else(|| "Hiện chưa có workspace nào được mở.".to_string())?;
            let path = call
                .args
                .get("path")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| "Thiếu tham số `path`.".to_string())?
                .to_string();
            let start_line = call
                .args
                .get("start_line")
                .and_then(Value::as_u64)
                .map(|v| v.max(1));
            let max_lines = call
                .args
                .get("max_lines")
                .and_then(Value::as_u64)
                .unwrap_or(180)
                .clamp(1, 400);
            let actor = state
                .ensure_workspace(&ws_id)
                .await
                .map_err(|_| "Không mở được workspace hiện tại.".to_string())?;
            let workspace = Arc::clone(&actor.workspace);
            let path_clone = path.clone();
            let read = tokio::task::spawn_blocking(move || {
                let resolved =
                    resolve(&workspace, &path_clone, None).map_err(|e| format!("{e:?}"))?;
                read_text_range(&workspace, &resolved, start_line, Some(max_lines))
                    .map_err(|e| format!("{e:?}"))
            })
            .await
            .map_err(|_| "Lỗi đọc tệp.".to_string())??;
            match read {
                ReadResult::Text(text) => Ok((
                    format!("Đã đọc {path} ({} dòng).", text.total_lines),
                    json!({
                        "ok": true,
                        "path": path,
                        "total_lines": text.total_lines,
                        "truncated": text.truncated,
                        "content": text.text,
                    }),
                )),
                ReadResult::Binary(_) => Ok((
                    format!("{path} là tệp nhị phân."),
                    json!({ "ok": true, "path": path, "binary": true }),
                )),
            }
        }
        "workspace_search" => {
            let ws_id = ctx
                .workspace_id
                .ok_or_else(|| "Hiện chưa có workspace nào được mở.".to_string())?;
            let query = call
                .args
                .get("query")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| "Thiếu tham số `query`.".to_string())?
                .to_string();
            let glob = call
                .args
                .get("glob")
                .and_then(Value::as_str)
                .map(str::to_string);
            let actor = state
                .ensure_workspace(&ws_id)
                .await
                .map_err(|_| "Không mở được workspace hiện tại.".to_string())?;
            let workspace = Arc::clone(&actor.workspace);
            let q_clone = query.clone();
            let grep_res = tokio::task::spawn_blocking(move || {
                windagent_workspace::grep(
                    &workspace,
                    &GrepOptions {
                        pattern: &q_clone,
                        glob: glob.as_deref(),
                        case_insensitive: true,
                        max_results: 40,
                        include_secret: false,
                        path_prefix: None,
                    },
                )
                .map_err(|e| format!("{e:?}"))
            })
            .await
            .map_err(|_| "Lỗi tìm kiếm workspace.".to_string())??;
            let hits: Vec<Value> = grep_res
                .matches
                .into_iter()
                .map(|m| json!({ "path": m.path, "line": m.line, "preview": m.preview }))
                .collect();
            Ok((
                format!("Tìm thấy {} kết quả cho \"{query}\".", hits.len()),
                json!({ "ok": true, "matches": hits, "truncated": grep_res.truncated }),
            ))
        }
        "workspace_recent_changes" => {
            let ws_id = ctx
                .workspace_id
                .ok_or_else(|| "Hiện chưa có workspace nào được mở.".to_string())?;
            let actor = state
                .ensure_workspace(&ws_id)
                .await
                .map_err(|_| "Không mở được workspace hiện tại.".to_string())?;
            let mut stored = actor.workspace.changesets();
            stored.sort_by_key(|b| std::cmp::Reverse(b.changeset.created_ms));
            let recent: Vec<Value> = stored
                .into_iter()
                .take(15)
                .map(|entry| {
                    let files: Vec<String> = entry
                        .changeset
                        .ops
                        .iter()
                        .map(|op| op.path.to_string_lossy().into_owned())
                        .collect();
                    json!({
                        "changeset_id": entry.changeset.id,
                        "source": format!("{:?}", entry.changeset.source).to_lowercase(),
                        "files": files,
                    })
                })
                .collect();
            Ok((
                format!("Đã lấy {} tập thay đổi gần đây.", recent.len()),
                json!({ "ok": true, "changesets": recent }),
            ))
        }
        "session_summary" => {
            let sid = ctx
                .session_id
                .ok_or_else(|| "Hiện chưa có phiên lập trình WindAgent nào đang mở.".to_string())?;
            let actor = state
                .ensure_session(&sid)
                .await
                .map_err(|_| "Không tải được phiên lập trình hiện tại.".to_string())?;
            let page = actor
                .session
                .snapshot_page(None, None, 30)
                .map_err(|e| format!("Không đọc được lịch sử phiên: {:?}", e.code()))?;
            let tail: Vec<Value> = page
                .items
                .into_iter()
                .rev()
                .take(10)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .map(|item| {
                    serde_json::to_value(item).unwrap_or_else(|_| Value::Object(Map::new()))
                })
                .collect();
            Ok((
                format!("Đã đọc {} mục gần nhất của phiên.", tail.len()),
                json!({ "ok": true, "session_id": sid, "recent_items": tail }),
            ))
        }
        "delegate_to_agent" => {
            let prompt_text = call
                .args
                .get("prompt")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Thiếu nội dung `prompt` cần giao cho WindAgent.".to_string())?
                .to_string();
            let sid = ctx
                .session_id
                .ok_or_else(|| {
                    "Chưa có phiên chat WindAgent nào đang mở để giao việc. Hãy mở hoặc tạo một phiên chat trước."
                        .to_string()
                })?;
            let actor = state
                .ensure_session(&sid)
                .await
                .map_err(|_| "Không tìm thấy phiên WindAgent đang mở.".to_string())?;
            if let Some(hooks) = state.hooks() {
                hooks.turn_starting(actor.session.id());
            }
            let content = vec![ContentBlock::Text {
                text: prompt_text.clone(),
            }];
            let turn_id =
                actor.session.prompt(content, None).await.map_err(|e| {
                    format!("Không gửi được yêu cầu sang WindAgent: {:?}", e.code())
                })?;
            if let Some(workspace) = state.workspace(&actor.workspace_id) {
                workspace.begin_turn(&turn_id).await;
            }
            actor.index_now().await;
            state.run_turn(&actor, &turn_id);
            Ok((
                "Đã gửi nhiệm vụ sang tác tử WindAgent chính.".to_string(),
                json!({
                    "ok": true,
                    "session_id": sid,
                    "turn_id": turn_id,
                    "message": "Đã gửi yêu cầu sang phiên WindAgent chính để thực thi."
                }),
            ))
        }
        "capture_screen_now" => {
            let snap = service.read_snapshot();
            let cap = if snap.capture.mode == AssistantCaptureMode::Off {
                CaptureConfig {
                    mode: AssistantCaptureMode::Screen,
                    target_id: None,
                    target_title: Some("Màn hình chính".to_string()),
                }
            } else {
                snap.capture
            };
            let img = tokio::task::spawn_blocking(move || capture_raw(&cap))
                .await
                .map_err(|_| "Lỗi khi chụp màn hình.".to_string())??;
            let title = img.source_title.clone();
            let (gemini_b64, preview) = tokio::task::spawn_blocking(move || {
                let png = encode_gemini_png(&img);
                let b64 = encode_base64(&png);
                let prev = encode_preview_frame(&img);
                (b64, prev)
            })
            .await
            .map_err(|_| "Lỗi mã hóa ảnh màn hình.".to_string())?;
            let _ = cmd_tx
                .send(LiveCommand::SendVideo {
                    mime_type: "image/png".to_string(),
                    data_base64: gemini_b64,
                })
                .await;
            if let Some(prev) = preview
                && let Some(notifier) = state.notifier()
            {
                notifier.notify_assistant(prev).await;
            }
            Ok((
                format!("Đã chụp khung hình từ {title}."),
                json!({ "ok": true, "source": title }),
            ))
        }
        unknown => Err(format!("Công cụ không được hỗ trợ: {unknown}")),
    }
}

fn extract_error_message(error: &Value) -> String {
    error
        .get("message")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| error.to_string())
}

/// Fast FNV-1a sampled hash to detect unchanged desktop frames without reading every pixel.
fn hash_rgb_sample(rgb: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let step = (rgb.len() / 2048).max(1);
    let mut idx = 0;
    while idx < rgb.len() {
        hash ^= u64::from(rgb[idx]);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        idx += step;
    }
    hash ^= rgb.len() as u64;
    hash
}

/// Pure-Rust lossless 24-bit RGB PNG encoder using `flate2` (Sub scanline filter).
pub(crate) fn encode_png_rgb(width: u32, height: u32, rgb: &[u8]) -> Vec<u8> {
    let row_bytes = (width as usize) * 3;
    let mut raw = Vec::with_capacity((row_bytes + 1) * (height as usize));
    for y in 0..(height as usize) {
        let start = y * row_bytes;
        let row = &rgb[start..start + row_bytes];
        raw.push(1); // Filter type 1 = Sub (fast & compresses desktop UI gradients/flat regions well)
        for (i, &byte) in row.iter().enumerate() {
            let left = if i >= 3 { row[i - 3] } else { 0 };
            raw.push(byte.wrapping_sub(left));
        }
    }

    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    let _ = encoder.write_all(&raw);
    let compressed = encoder.finish().unwrap_or_default();

    let mut png = Vec::with_capacity(64 + compressed.len());
    png.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 2; // truecolor RGB
    ihdr[10] = 0;
    ihdr[11] = 0;
    ihdr[12] = 0;
    write_png_chunk(&mut png, b"IHDR", &ihdr);
    write_png_chunk(&mut png, b"IDAT", &compressed);
    write_png_chunk(&mut png, b"IEND", &[]);
    png
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let crc = crc32_ieee(chunk_type, data);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn crc32_ieee(chunk_type: &[u8; 4], data: &[u8]) -> u32 {
    let mut crc: u32 = 0xffff_ffff;
    for &byte in chunk_type.iter().chain(data.iter()) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

/// Standard RFC 4648 base64 encoder.
pub(crate) fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rustls_crypto_provider_installs_without_panicking() {
        ensure_rustls_crypto_provider();
        let _builder = rustls::ClientConfig::builder();
    }

    #[test]
    fn base64_encodes_rfc_vectors() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn png_encoder_writes_valid_signature_and_chunks() {
        let rgb = [255u8, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255];
        let png = encode_png_rgb(2, 2, &rgb);
        assert_eq!(&png[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        assert_eq!(&png[12..16], b"IHDR");
        assert!(png.windows(4).any(|w| w == b"IDAT"));
        assert_eq!(&png[png.len() - 8..png.len() - 4], b"IEND");
    }

    #[test]
    fn setup_frame_uses_gemini_4_live_audio_google_search_and_tools() {
        let frame = build_setup_frame("gemini-4-live", "Fola", "Xin chào", true);
        assert_eq!(frame["setup"]["model"], "models/gemini-4-live");
        assert_eq!(
            frame["setup"]["generationConfig"]["responseModalities"][0],
            "AUDIO"
        );
        assert_eq!(
            frame["setup"]["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]
                ["voiceName"],
            "Fola"
        );
        assert!(frame["setup"]["inputAudioTranscription"].is_object());
        assert!(frame["setup"]["outputAudioTranscription"].is_object());
        let tools = frame["setup"]["tools"].as_array().expect("tools array");
        assert!(tools.iter().any(|t| t.get("googleSearch").is_some()));
        let decls = tools
            .iter()
            .find_map(|t| t.get("functionDeclarations")?.as_array())
            .expect("functionDeclarations");
        assert!(decls.iter().any(|d| d["name"] == "delegate_to_agent"));
        assert!(decls.iter().any(|d| d["name"] == "workspace_read_file"));
    }

    #[test]
    fn setup_frame_without_google_search_keeps_function_tools() {
        let frame = build_setup_frame("gemini-4-live", "Fola", "Xin chào", false);
        let tools = frame["setup"]["tools"].as_array().expect("tools array");
        assert!(tools.iter().all(|t| t.get("googleSearch").is_none()));
        assert!(
            tools
                .iter()
                .any(|t| t.get("functionDeclarations").is_some())
        );
        let prompt = frame["setup"]["systemInstruction"]["parts"][0]["text"]
            .as_str()
            .expect("prompt");
        assert!(prompt.starts_with("Xin chào"));
        assert!(prompt.contains("Google Search hiện không khả dụng"));
    }

    #[test]
    fn quota_errors_are_detected() {
        assert!(is_quota_error(
            "Gemini Live từ chối kết nối: (1011) You exceeded your current quota, please check your plan"
        ));
        assert!(is_quota_error("RESOURCE_EXHAUSTED"));
        assert!(!is_quota_error("API key not valid"));
    }

    #[test]
    fn parse_server_frame_extracts_audio_transcripts_grounding_and_tool_calls() {
        let mut saw_out = false;
        let frame = json!({
            "serverContent": {
                "inputTranscription": { "text": "Kiểm tra file này giúp tôi", "finished": true },
                "outputTranscription": { "text": "Để tôi xem ngay.", "finished": false },
                "modelTurn": {
                    "parts": [
                        { "inlineData": { "mimeType": "audio/pcm;rate=24000", "data": "AAAA" } },
                        { "text": "duplicate text ignored once outputTranscription seen" }
                    ]
                },
                "groundingMetadata": {
                    "groundingChunks": [
                        { "web": { "title": "Gemini Live API", "uri": "https://ai.google.dev" } }
                    ]
                }
            },
            "toolCall": {
                "functionCalls": [
                    { "id": "c1", "name": "workspace_search", "args": { "query": "InfoPane" } }
                ]
            }
        });
        let parsed = parse_server_frame(&frame, &mut saw_out);
        assert!(saw_out);
        assert_eq!(parsed.tool_calls.len(), 1);
        assert_eq!(parsed.tool_calls[0].id, "c1");
        assert_eq!(parsed.tool_calls[0].name, "workspace_search");
        assert!(parsed.updates.iter().any(|u| matches!(
            u,
            AssistantUpdate::InputTranscript { text, finished: true } if text == "Kiểm tra file này giúp tôi"
        )));
        assert!(parsed.updates.iter().any(|u| matches!(
            u,
            AssistantUpdate::OutputTranscript { text, finished: false } if text == "Để tôi xem ngay."
        )));
        assert!(parsed.updates.iter().any(|u| matches!(
            u,
            AssistantUpdate::AudioChunk { pcm24k_base64 } if pcm24k_base64 == "AAAA"
        )));
        assert!(parsed.updates.iter().any(|u| matches!(
            u,
            AssistantUpdate::GroundingSources { sources } if sources.len() == 1 && sources[0].url == "https://ai.google.dev"
        )));
    }
}
