//! What the interface asks of the assistant.

use std::ops::Deref;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use windagent_assistant_api::{
    AssistantCaptureMode, AssistantListSourcesResult, AssistantPlannerState,
    AssistantRunTaskParams, AssistantRunTaskResult, AssistantScreenSource, AssistantStartParams,
    AssistantStartResult, AssistantState, AssistantUpdate, AssistantWindowSource,
    DEFAULT_ASSISTANT_MODEL, DEFAULT_ASSISTANT_VOICE,
};
use windagent_platform::screen_capture::{list_screens, list_windows};
use windagent_text::clip_chars;
use windagent_types::{ErrorCode, Failure, SafeU64};

use crate::capture::{capture_raw, encode_preview_frame, resolve_capture_config, run_capture_loop};
use crate::frames::LiveCommand;
use crate::live::{self, LiveStart};
use crate::state::{CaptureConfig, Deps, Shared};
use crate::{planner, stt};

const START_TIMEOUT: Duration = Duration::from_secs(22);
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

struct RunningSession {
    cmd_tx: mpsc::Sender<LiveCommand>,
    capture_tx: watch::Sender<CaptureConfig>,
    cancel: CancellationToken,
    live_task: JoinHandle<()>,
    capture_task: JoinHandle<()>,
}

struct PlannerHandle {
    cancel: CancellationToken,
    task: JoinHandle<()>,
}

/// The assistant; see the crate docs.
pub struct Assistant {
    shared: Arc<Shared>,
    running: AsyncMutex<Option<RunningSession>>,
    planner_running: AsyncMutex<Option<PlannerHandle>>,
}

/// Its settings, its status and the answers to its questions.
impl Deref for Assistant {
    type Target = Shared;

    fn deref(&self) -> &Shared {
        &self.shared
    }
}

impl Assistant {
    #[must_use]
    pub fn new(deps: Deps) -> Self {
        Self {
            shared: Arc::new(Shared::new(deps)),
            running: AsyncMutex::new(None),
            planner_running: AsyncMutex::new(None),
        }
    }

    /// Starts a planner task on the desktop (Freefall-style).
    pub async fn run_task(
        &self,
        params: AssistantRunTaskParams,
    ) -> Result<AssistantRunTaskResult, Failure> {
        let text = params.text.trim().to_string();
        if text.is_empty() {
            return Err(Failure::new(
                ErrorCode::InvalidParams,
                "Nội dung tác vụ đang trống.",
            ));
        }
        if let Some(mode) = params.mode {
            self.set_mode(mode).await;
        }
        let desktop = {
            let rerun = {
                let mut guard = self.planner_running.lock().await;
                if let Some(handle) = guard.as_ref()
                    && !handle.task.is_finished()
                {
                    return Err(refused(
                        "Trợ lý đang chạy một tác vụ khác. Hãy dừng tác vụ hiện tại trước.",
                    ));
                }
                guard.take()
            };
            // One holder of the desktop: refused while a worker controls it.
            let desktop = self.deps.host.claim_desktop().map_err(refused)?;
            if let Some(previous) = rerun {
                previous.cancel.cancel();
                let _ = tokio::time::timeout(Duration::from_millis(800), previous.task).await;
            }
            desktop
        };
        if let Ok(mut reason) = self.stop_reason.lock() {
            *reason = None;
        }
        // Planner tasks need vision: auto-enable primary-screen sharing when off.
        let needs_capture = {
            let snap = self.read_snapshot();
            snap.capture.mode == AssistantCaptureMode::Off
        };
        self.deps.desktop.prepare();
        if needs_capture {
            let resolved = resolve_capture_config(AssistantCaptureMode::Screen, None).await;
            if let Ok(mut snap) = self.snapshot.write() {
                snap.capture = resolved;
            }
            self.emit_state().await;
        }

        let title = clip_chars(&text, 140);
        let task = self.task_add(title, true);
        self.emit(AssistantUpdate::TaskList {
            tasks: self.tasks_snapshot(),
        })
        .await;
        self.set_planner_status(
            AssistantPlannerState::Planning,
            Some("Đang chuẩn bị tác vụ…".to_string()),
        )
        .await;

        let cancel = CancellationToken::new();
        let task_id = task.id.get();
        let service = Arc::clone(&self.shared);
        let loop_cancel = cancel.clone();
        let loop_text = text.clone();
        let handle = tokio::spawn(async move {
            let _desktop = desktop;
            planner::run_planner(service, task_id, loop_text, loop_cancel).await;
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
    pub async fn stop_task(&self) -> AssistantPlannerState {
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
        if had_task {
            self.set_planner_status(
                AssistantPlannerState::Stopped,
                Some("Đã dừng theo yêu cầu.".to_string()),
            )
            .await;
        }
        self.planner_status
            .read()
            .map(|status| status.state)
            .unwrap_or(AssistantPlannerState::Idle)
    }

    /// Transcribes a push-to-talk PCM16k base64 clip via STT.
    pub async fn transcribe(&self, pcm16k_base64: String) -> Result<String, Failure> {
        let model = self.config_snapshot().stt_model;
        stt::transcribe_pcm(&*self.deps.models, model.as_deref(), &pcm16k_base64).await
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

    pub async fn set_capture(
        &self,
        mode: AssistantCaptureMode,
        target_id: Option<String>,
    ) -> Result<(AssistantCaptureMode, Option<String>, Option<String>), Failure> {
        let resolved = resolve_capture_config(mode, target_id.clone()).await;
        // Another window must not be watched in place of the one that is gone.
        if mode != AssistantCaptureMode::Off
            && target_id.is_some()
            && resolved.target_id != target_id
        {
            return Err(Failure::new(
                ErrorCode::NotFound,
                "Không tìm thấy màn hình hoặc cửa sổ này.",
            ));
        }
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
        self.emit_state().await;

        // Send one immediate preview frame when enabled so the user sees what is selected
        // even before starting the voice call.
        if resolved.mode != AssistantCaptureMode::Off {
            let cap = resolved.clone();
            if let Ok(Ok(img)) = tokio::task::spawn_blocking(move || capture_raw(&cap)).await
                && let Some(preview) = encode_preview_frame(&img)
            {
                self.emit(preview).await;
            }
        }

        Ok((resolved.mode, resolved.target_id, resolved.target_title))
    }

    pub async fn start(
        &self,
        params: AssistantStartParams,
    ) -> Result<AssistantStartResult, String> {
        self.hang_up().await;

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

        {
            if let Ok(mut snap) = self.snapshot.write() {
                snap.state = AssistantState::Connecting;
                snap.model_id = model_id.clone();
                snap.voice_name = voice_name.clone();
                snap.capture = capture_config.clone();
                snap.error = None;
            }
        }
        self.emit_state().await;

        let (cmd_tx, cmd_rx) = mpsc::channel::<LiveCommand>(COMMAND_QUEUE_CAPACITY);
        let (capture_tx, capture_rx) = watch::channel(capture_config);
        let (ready, ready_rx) = oneshot::channel();
        let cancel = CancellationToken::new();
        let conversation = LiveStart {
            model_id: model_id.clone(),
            voice_name: voice_name.clone(),
            system_prompt,
            commands: cmd_tx.clone(),
            ready,
        };
        let (service, ended) = (Arc::clone(&self.shared), cancel.clone());
        let live_task = tokio::spawn(async move {
            let outcome = live::run(&service, conversation, cmd_rx, ended.clone()).await;
            ended.cancel();
            match outcome {
                Ok(()) => service.settle(AssistantState::Idle, None),
                Err(message) => {
                    service.log("assistant_session_error", json!({ "error": message }));
                    service.settle(AssistantState::Error, Some(message));
                }
            }
            service.emit_state().await;
        });

        let failure = match tokio::time::timeout(START_TIMEOUT, ready_rx).await {
            Ok(Ok(())) => None,
            // The conversation ended first and has said why, unless it was
            // stopped while it opened.
            Ok(Err(_)) => {
                let _ = live_task.await;
                let reason = self.read_snapshot().error;
                return Err(
                    reason.unwrap_or_else(|| "Kết nối Gemini Live đã đóng sớm.".to_string())
                );
            }
            Err(_) => Some("Quá thời gian kết nối tới Google Gemini Live API.".to_string()),
        };
        if let Some(message) = failure {
            live_task.abort();
            self.log("assistant_session_error", json!({ "error": message }));
            self.settle(AssistantState::Error, Some(message.clone()));
            self.emit_state().await;
            return Err(message);
        }

        let capture_task = tokio::spawn(run_capture_loop(
            Arc::clone(&self.shared),
            cmd_tx.clone(),
            capture_rx,
            cancel.clone(),
        ));
        *self.running.lock().await = Some(RunningSession {
            cmd_tx,
            capture_tx,
            cancel,
            live_task,
            capture_task,
        });

        Ok(AssistantStartResult {
            state: AssistantState::Connected,
            model_id,
            voice_name,
        })
    }

    pub async fn stop(&self) {
        self.hang_up().await;
        self.emit_state().await;
    }

    /// Ends the voice conversation without telling the interface.
    pub async fn hang_up(&self) {
        let previous = self.running.lock().await.take();
        if let Some(session) = previous {
            let _ = session.cmd_tx.try_send(LiveCommand::Stop);
            session.cancel.cancel();
            session.capture_task.abort();
            let _ = tokio::time::timeout(Duration::from_millis(800), session.live_task).await;
        }
        self.settle(AssistantState::Idle, None);
    }

    pub async fn send_audio(&self, pcm16k_base64: String) -> Result<(), Failure> {
        if pcm16k_base64.is_empty() {
            return Ok(());
        }
        let tx = {
            let guard = self.running.lock().await;
            guard.as_ref().map(|s| s.cmd_tx.clone())
        };
        let Some(tx) = tx else {
            return Err(refused("Phiên Trợ lý ảo chưa được bật."));
        };
        // Drop oldest/overflow gracefully for live audio rather than stalling RPC callers.
        let _ = tx.try_send(LiveCommand::Audio(pcm16k_base64));
        Ok(())
    }

    /// Whether a conversation is open and still takes messages.
    pub async fn is_talking(&self) -> bool {
        self.running
            .lock()
            .await
            .as_ref()
            .is_some_and(|session| !session.live_task.is_finished())
    }

    pub async fn send_text(&self, text: String) -> Result<(), Failure> {
        let trimmed = text.trim().to_string();
        if trimmed.is_empty() {
            return Ok(());
        }
        let tx = {
            let guard = self.running.lock().await;
            guard.as_ref().map(|s| s.cmd_tx.clone())
        };
        let Some(tx) = tx else {
            return Err(refused("Phiên Trợ lý ảo chưa được bật."));
        };
        tx.send(LiveCommand::Text(trimmed))
            .await
            .map_err(|_| refused("Kết nối Trợ lý ảo đã đóng."))
    }
}

/// The assistant is not in a state to do this now.
fn refused(message: impl Into<Box<str>>) -> Failure {
    Failure::new(ErrorCode::LifecycleConflict, message)
}
