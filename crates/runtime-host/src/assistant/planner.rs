//! Planner loop: perceive (capture + accessibility) → plan (planner model) →
//! gate → act (background UIA / drive SendInput / dry-run / guide) → feedback.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;
use serde_json::json;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use windagent_assistant_api::{
    AssistantCaptureMode, AssistantMode, AssistantPlannerState, AssistantTaskStatus,
    AssistantUpdate,
};
use windagent_desktop_control as dc;
use windagent_desktop_control::{CaptureTarget, CapturedFrame, InputEvent, WindowInfo};
use windagent_gateway::{
    AutoResolveInput, ImageSource, Message, ModelEvent, ModelRequest, Part, Role, ToolChoice,
};
use windagent_platform::screen_capture::RawRgbImage;
use windagent_types::{CallId, ModelId, ModelRef, ProviderId, SafeU64};

use crate::base::Base;
use crate::models::Models;
use crate::orchestration::Orchestrator;

use super::AssistantService;
use super::executor::{self, ExecContext, HeldState};
use super::instant;
use super::prompt::{self, ContextInput};
use crate::desktop::commands::{Command, MAX_COMMANDS_PER_TURN};
use crate::desktop::decide::{DecisionEngine, DecisionImages};
use crate::desktop::gate::{self, GateContext, Verdict};

const MAX_TURNS: u32 = 8;
const PLANNER_MODEL_TIMEOUT: Duration = Duration::from_secs(90);
const CONFIRM_TIMEOUT: Duration = Duration::from_secs(120);
const ACTION_SETTLE_MS: u64 = 450;
const OPEN_SETTLE_MS: u64 = 800;
const MAX_AX_ELEMENTS: usize = 180;
const MAX_FRAME_WIDTH: u32 = 1024;

static CALL_SEQ: AtomicU64 = AtomicU64::new(0);

enum PlannerOutcome {
    Done(String),
    Stopped(String),
    Error(String),
}

struct PlannerRun {
    mode: AssistantMode,
    confirmations: bool,
    engine: DecisionEngine,
    planner_model: Option<String>,
    confirmed: Vec<String>,
    feedback: Vec<String>,
    user_said: Vec<String>,
    typed_line: String,
    extra_image: Option<String>,
    recent_target: Option<WindowInfo>,
    snapshot: Option<dc::AxSnapshot>,
    frame: Option<CapturedFrame>,
}

impl PlannerRun {
    fn new(service: &AssistantService, state: &Models, task_text: &str) -> Self {
        let config = service.config_snapshot();
        let engine = DecisionEngine::from_state(state, Some(&config.decision_model));
        if let Some(note) = engine.fallback_note() {
            state
                .log
                .log("assistant_decision_fallback", json!({ "reason": note }));
        }
        Self {
            mode: service.current_mode(),
            confirmations: config.confirmations,
            engine,
            planner_model: config.planner_model,
            confirmed: Vec::new(),
            feedback: Vec::new(),
            user_said: vec![task_text.to_string()],
            typed_line: String::new(),
            extra_image: None,
            recent_target: None,
            snapshot: None,
            frame: None,
        }
    }
}

struct BatchOutcome {
    finished: Option<String>,
    stopped: Option<String>,
    acted: bool,
    had_error: bool,
}

impl BatchOutcome {
    fn empty() -> Self {
        Self {
            finished: None,
            stopped: None,
            acted: false,
            had_error: false,
        }
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

fn is_own_app(window: &WindowInfo) -> bool {
    window.pid == std::process::id()
        || window
            .process_name
            .to_ascii_lowercase()
            .contains("windagent")
}

fn is_browser(target: Option<&WindowInfo>) -> bool {
    let Some(target) = target else {
        return false;
    };
    let name = target.process_name.to_ascii_lowercase();
    [
        "msedge.exe",
        "chrome.exe",
        "firefox.exe",
        "brave.exe",
        "opera.exe",
        "vivaldi.exe",
        "arc.exe",
    ]
    .iter()
    .any(|browser| name == *browser)
}

fn stop_message(service: &AssistantService, watcher_reason: &Arc<Mutex<Option<String>>>) -> String {
    if let Some(reason) = watcher_reason.lock().ok().and_then(|slot| slot.clone()) {
        return reason;
    }
    if let Some(reason) = service.take_stop_reason() {
        return reason;
    }
    "Đã dừng tác vụ.".to_string()
}

async fn emit_update(state: &Base, update: AssistantUpdate) {
    if let Some(notifier) = state.notifier() {
        notifier.notify_assistant(update).await;
    }
}

async fn emit_command_activity(
    state: &Base,
    call_id: &str,
    line: &str,
    status: windagent_assistant_api::AssistantToolStatus,
    summary: String,
) {
    emit_update(
        state,
        AssistantUpdate::CommandActivity {
            call_id: call_id.to_string(),
            line: line.to_string(),
            status,
            summary,
        },
    )
    .await;
}

async fn emit_preview(state: &Base, frame: &CapturedFrame) {
    let raw = RawRgbImage {
        width: frame.width,
        height: frame.height,
        rgb: frame.rgb.clone(),
        source_title: frame.source_title.clone(),
    };
    let Ok(Some(update)) =
        tokio::task::spawn_blocking(move || super::encode_preview_frame(&raw)).await
    else {
        return;
    };
    if let Some(notifier) = state.notifier() {
        notifier.notify_assistant(update).await;
    }
}

async fn encode_frame_png(frame: &CapturedFrame) -> Result<String, String> {
    let width = frame.width;
    let height = frame.height;
    let rgb = frame.rgb.clone();
    tokio::task::spawn_blocking(move || {
        let png = super::encode_png_rgb(width, height, &rgb);
        super::encode_base64(&png)
    })
    .await
    .map_err(|error| format!("không mã hóa được ảnh chụp: {error}"))
}

fn capture_target(capture: &super::CaptureConfig) -> CaptureTarget {
    match capture.mode {
        AssistantCaptureMode::Screen => CaptureTarget::Screen(capture.target_id.clone()),
        AssistantCaptureMode::Window => match &capture.target_id {
            Some(id) => CaptureTarget::Window(id.clone()),
            None => CaptureTarget::Screen(None),
        },
        AssistantCaptureMode::Off => CaptureTarget::Screen(None),
    }
}

async fn capture_now(target: CaptureTarget) -> Result<CapturedFrame, String> {
    tokio::task::spawn_blocking(move || dc::capture_frame(&target, MAX_FRAME_WIDTH))
        .await
        .map_err(|error| format!("tác vụ chụp màn hình lỗi: {error}"))?
}

fn resolve_target(
    recent: Option<&WindowInfo>,
    capture_mode: AssistantCaptureMode,
    capture_target_id: Option<&str>,
) -> Option<WindowInfo> {
    if capture_mode == AssistantCaptureMode::Window
        && let Some(id) = capture_target_id
        && let Ok(info) = dc::window_info(id)
    {
        return Some(info);
    }
    if let Some(foreground) = dc::foreground_window()
        && !is_own_app(&foreground)
        && !foreground.title.trim().is_empty()
    {
        return Some(foreground);
    }
    if let Some(previous) = recent
        && let Ok(info) = dc::window_info(&previous.id)
    {
        return Some(info);
    }
    dc::list_windows_info()
        .into_iter()
        .find(|window| !is_own_app(window) && !window.title.trim().is_empty())
}

async fn resolve_planner_model(
    state: &Models,
    spec: Option<&str>,
    task_text: &str,
) -> Result<ModelRef, String> {
    if let Some(raw) = spec.map(str::trim).filter(|value| !value.is_empty()) {
        if raw.eq_ignore_ascii_case("auto") {
            return resolve_auto_model(state, task_text).await;
        }
        let Some((provider, model)) = raw.split_once(':') else {
            return Err(format!(
                "Model planner '{raw}' không đúng định dạng provider:model."
            ));
        };
        let provider = provider.trim();
        let model = model.trim();
        if provider.is_empty() || model.is_empty() {
            return Err(format!("Model planner '{raw}' thiếu provider hoặc model."));
        }
        return Ok(ModelRef {
            provider_id: ProviderId::from(provider),
            model_id: ModelId::from(model),
        });
    }
    let settings = state.settings_snapshot();
    if let Some(default_model) = settings.default_model
        && !default_model.is_auto()
    {
        return Ok(default_model);
    }
    resolve_auto_model(state, task_text).await
}

async fn resolve_auto_model(state: &Models, task_text: &str) -> Result<ModelRef, String> {
    let resolved = state
        .gateway
        .resolve_auto(AutoResolveInput {
            caller: windagent_gateway::AutoCaller::Assistant,
            user_prompt: task_text.to_string(),
            context_summary: String::new(),
            has_tools: false,
            estimated_tokens: 2_000,
        })
        .await
        .map_err(|error| format!("Không chọn được model planner tự động: {error}"))?;
    Ok(resolved.chosen)
}

async fn call_model_text(
    state: &Models,
    model: ModelRef,
    system: String,
    parts: Vec<Part>,
    cancel: &CancellationToken,
) -> Result<String, String> {
    let sequence = CALL_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    let request = ModelRequest {
        call_id: CallId::from(format!("assistant-plan-{}-{sequence}", now_ms())),
        model,
        system,
        messages: vec![Message {
            role: Role::User,
            parts,
        }],
        tools: Vec::new(),
        tool_choice: ToolChoice::None,
        max_output_tokens: Some(700),
        temperature: None,
        reasoning_effort: None,
        stop: Vec::new(),
        background: false,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    };
    let call_cancel = cancel.child_token();
    let mut stream = state.gateway.stream(request, call_cancel.clone());
    let deadline = tokio::time::sleep(PLANNER_MODEL_TIMEOUT);
    tokio::pin!(deadline);
    let mut text = String::new();
    loop {
        tokio::select! {
            () = cancel.cancelled() => {
                call_cancel.cancel();
                return Err("Đã dừng.".to_string());
            }
            () = state.shutdown.cancelled() => {
                call_cancel.cancel();
                return Err("Host đang tắt.".to_string());
            }
            () = &mut deadline => {
                call_cancel.cancel();
                return Err("Quá thời gian planner model phản hồi.".to_string());
            }
            event = stream.next() => {
                match event {
                    None => break,
                    Some(Ok(ModelEvent::TextDelta(delta))) => text.push_str(&delta),
                    Some(Ok(ModelEvent::Finish { .. })) => {}
                    Some(Ok(_)) => {}
                    Some(Err(error)) => return Err(format!("gateway: {error}")),
                }
            }
        }
    }
    if text.trim().is_empty() {
        return Err("Planner model trả về nội dung rỗng.".to_string());
    }
    Ok(text)
}

async fn request_confirm(
    service: &Arc<AssistantService>,
    state: &Base,
    line: &str,
    reason: &str,
    risk: u32,
    cancel: &CancellationToken,
) -> Result<bool, String> {
    let confirm_id = service.next_confirm_id();
    let (tx, rx) = oneshot::channel::<bool>();
    {
        let Ok(mut pending) = service.pending_confirms.lock() else {
            return Err("Không quản lý được hàng đợi xác nhận.".to_string());
        };
        pending.insert(confirm_id.clone(), tx);
    }
    service
        .set_planner_status(
            state,
            AssistantPlannerState::AwaitingConfirm,
            Some(format!("Chờ xác nhận: {line} — {reason}")),
        )
        .await;
    emit_update(
        state,
        AssistantUpdate::ConfirmRequest {
            confirm_id: confirm_id.clone(),
            line: line.to_string(),
            reason: reason.to_string(),
            risk: SafeU64::saturating(u64::from(risk)),
        },
    )
    .await;

    let answer = tokio::select! {
        result = rx => Ok(result.unwrap_or(false)),
        () = cancel.cancelled() => Err("Đã dừng.".to_string()),
        () = tokio::time::sleep(CONFIRM_TIMEOUT) => {
            state.log.log("assistant_confirm_timeout", json!({ "confirm_id": confirm_id }));
            Ok(false)
        }
    };
    if let Ok(mut pending) = service.pending_confirms.lock() {
        pending.remove(&confirm_id);
    }
    let approved = matches!(answer, Ok(true));
    emit_update(
        state,
        AssistantUpdate::ConfirmResolved {
            confirm_id,
            approved,
        },
    )
    .await;
    match answer {
        Ok(approved) => Ok(approved),
        Err(message) => Err(message),
    }
}

#[allow(clippy::too_many_arguments)]
async fn process_batch(
    service: &Arc<AssistantService>,
    state: &Base,
    run: &mut PlannerRun,
    cancel: &CancellationToken,
    commands: &[(String, Command)],
    frame: &CapturedFrame,
    held: &mut HeldState,
    watcher_reason: &Arc<Mutex<Option<String>>>,
    turn: u32,
) -> BatchOutcome {
    let mut outcome = BatchOutcome::empty();
    let images: DecisionImages = if run.engine.is_remote() {
        executor::decision_images(frame)
    } else {
        DecisionImages::default()
    };
    for (index, (raw, command)) in commands.iter().enumerate() {
        if cancel.is_cancelled() {
            outcome.stopped = Some(stop_message(service, watcher_reason));
            return outcome;
        }
        let call_id = format!("cmd-{turn}-{index}");
        if run.mode == AssistantMode::Guide && command.is_acting() {
            let message = format!("Chế độ Hướng dẫn không thao tác: '{raw}'.");
            run.feedback.push(message.clone());
            outcome.had_error = true;
            emit_command_activity(
                state,
                &call_id,
                raw,
                windagent_assistant_api::AssistantToolStatus::Failed,
                message,
            )
            .await;
            continue;
        }

        let target_info = executor::command_target(run.snapshot.as_ref(), frame, command);
        let target_name = target_info.map(|element| element.name.clone());
        let target_is_password = target_info.is_some_and(|element| element.is_password);
        let gate_ctx = GateContext {
            mode: run.mode,
            confirmations: run.confirmations,
            target_name: target_name.as_deref(),
            target_is_password,
            typed_line: &run.typed_line,
        };
        match gate::assess(&run.engine, command, raw, &gate_ctx, &images).await {
            Verdict::Allow => {}
            Verdict::Deny { reason } => {
                let message = format!("Lệnh bị chặn: '{raw}' — {reason}");
                run.feedback.push(message.clone());
                outcome.had_error = true;
                state.log.log(
                    "assistant_gate_denied",
                    json!({ "line": raw, "reason": reason }),
                );
                emit_command_activity(
                    state,
                    &call_id,
                    raw,
                    windagent_assistant_api::AssistantToolStatus::Failed,
                    message.clone(),
                )
                .await;
                outcome.stopped = Some(message);
                return outcome;
            }
            Verdict::Confirm { reason, risk } => {
                if run.mode == AssistantMode::DryRun {
                    run.feedback.push(format!(
                        "DRY-RUN: lệnh '{raw}' sẽ cần xác nhận ({reason}, rủi ro {risk})."
                    ));
                } else {
                    match request_confirm(service, state, raw, &reason, risk, cancel).await {
                        Ok(true) => {}
                        Ok(false) => {
                            let message = format!("Người dùng từ chối lệnh: '{raw}' ({reason})");
                            run.feedback.push(message.clone());
                            outcome.had_error = true;
                            emit_command_activity(
                                state,
                                &call_id,
                                raw,
                                windagent_assistant_api::AssistantToolStatus::Failed,
                                format!("Bị từ chối: {reason}"),
                            )
                            .await;
                            outcome.stopped = Some(message);
                            return outcome;
                        }
                        Err(stop) => {
                            outcome.stopped = Some(stop);
                            return outcome;
                        }
                    }
                }
            }
        }

        if run.mode == AssistantMode::DryRun && command.is_acting() {
            let summary = format!("DRY-RUN (chưa thực thi): {raw}");
            run.feedback.push(summary.clone());
            run.confirmed.push(format!("[dry-run] {raw}"));
            trim_confirmed(run);
            emit_command_activity(
                state,
                &call_id,
                raw,
                windagent_assistant_api::AssistantToolStatus::Completed,
                summary,
            )
            .await;
            continue;
        }

        emit_command_activity(
            state,
            &call_id,
            raw,
            windagent_assistant_api::AssistantToolStatus::Running,
            format!("Đang thực thi: {raw}"),
        )
        .await;
        if run.mode == AssistantMode::Drive
            && command.is_acting()
            && let Some(target) = run.recent_target.as_ref()
        {
            // A confirmation card / chat click may have moved focus to WindAgent.
            let _ = dc::focus_window(&target.id);
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
        let exec_ctx = ExecContext {
            mode: run.mode,
            frame,
            snapshot: run.snapshot.as_ref(),
        };
        let result = executor::execute_command(service, state, &exec_ctx, command, held).await;
        if result.ok {
            emit_command_activity(
                state,
                &call_id,
                raw,
                windagent_assistant_api::AssistantToolStatus::Completed,
                result.summary.clone(),
            )
            .await;
            run.confirmed.push(raw.clone());
            trim_confirmed(run);
            run.feedback.push(result.feedback.clone());
            if let Some(spoke) = result.spoke {
                emit_update(
                    state,
                    AssistantUpdate::OutputTranscript {
                        text: spoke,
                        finished: true,
                    },
                )
                .await;
            }
            if let Some(image) = result.inspect_image {
                run.extra_image = Some(image);
            }
            match command {
                Command::TypeText { text } => run.typed_line.push_str(text),
                Command::TypeElement { text, .. } => run.typed_line.push_str(text),
                Command::Press { chord } => {
                    let compact: String = chord
                        .chars()
                        .filter(|ch| !ch.is_whitespace())
                        .collect::<String>()
                        .to_ascii_lowercase();
                    if compact.ends_with("enter") || compact.ends_with("return") {
                        run.typed_line.clear();
                    }
                }
                Command::Done { .. } | Command::Answer { .. } | Command::Say { .. } => {}
                _ => {}
            }
            if result.acted {
                outcome.acted = true;
                let settle = if matches!(command, Command::Open { .. }) {
                    OPEN_SETTLE_MS
                } else {
                    ACTION_SETTLE_MS
                };
                tokio::time::sleep(Duration::from_millis(settle)).await;
            }
            if let Some(summary) = result.finished {
                outcome.finished = Some(summary);
                return outcome;
            }
        } else {
            outcome.had_error = true;
            emit_command_activity(
                state,
                &call_id,
                raw,
                windagent_assistant_api::AssistantToolStatus::Failed,
                result.feedback.clone(),
            )
            .await;
            run.feedback
                .push(format!("Lỗi khi chạy '{raw}': {}", result.feedback));
            break;
        }
    }
    outcome
}

fn trim_confirmed(run: &mut PlannerRun) {
    if run.confirmed.len() > 12 {
        let overflow = run.confirmed.len() - 12;
        run.confirmed.drain(0..overflow);
    }
}

async fn run_inner(
    service: &Arc<AssistantService>,
    state: &Models,
    task_text: &str,
    cancel: &CancellationToken,
    run: &mut PlannerRun,
    held: &mut HeldState,
    watcher_reason: &Arc<Mutex<Option<String>>>,
) -> PlannerOutcome {
    let mut instant_checked = false;
    for turn in 1..=MAX_TURNS {
        if cancel.is_cancelled() {
            return PlannerOutcome::Stopped(stop_message(service, watcher_reason));
        }
        // 1. Capture screen/window.
        let capture = {
            let snapshot = service.read_snapshot();
            snapshot.capture
        };
        let frame = match capture_now(capture_target(&capture)).await {
            Ok(frame) => frame,
            Err(error) => {
                return PlannerOutcome::Error(format!("Không chụp được màn hình: {error}"));
            }
        };
        emit_preview(state, &frame).await;
        let frame_png = match encode_frame_png(&frame).await {
            Ok(png) => png,
            Err(error) => return PlannerOutcome::Error(error),
        };
        run.frame = Some(frame.clone());

        // 2. Resolve target window + accessibility snapshot.
        let target = resolve_target(
            run.recent_target.as_ref(),
            capture.mode,
            capture.target_id.as_deref(),
        );
        run.recent_target = target.clone();
        let ax_window_id = target.as_ref().map(|window| window.id.clone());
        let snapshot = match ax_window_id {
            Some(window_id) => {
                let result =
                    tokio::task::spawn_blocking(move || dc::read_ax(&window_id, MAX_AX_ELEMENTS))
                        .await;
                match result {
                    Ok(Ok(snapshot)) => Some(snapshot),
                    Ok(Err(error)) => {
                        state
                            .log
                            .log("assistant_ax_unavailable", json!({ "error": error }));
                        None
                    }
                    Err(_) => None,
                }
            }
            None => None,
        };
        run.snapshot = snapshot;
        let cursor_screen = dc::cursor_position();
        let cursor_frame = cursor_screen.and_then(|(x, y)| {
            frame
                .contains_screen(x, y)
                .then(|| frame.screen_to_frame(x, y))
        });

        // 3. Instant local commands (skip the model) on the first turn.
        if !instant_checked && turn == 1 {
            instant_checked = true;
            if let Some(commands) = instant::match_instant(
                task_text,
                is_browser(target.as_ref()),
                cursor_screen,
                &frame,
            ) {
                let pairs: Vec<(String, Command)> = commands
                    .into_iter()
                    .map(|command| (crate::desktop::commands::render_line(&command), command))
                    .collect();
                state.log.log(
                    "assistant_instant_match",
                    json!({ "commands": pairs.iter().map(|(line, _)| line.clone()).collect::<Vec<_>>() }),
                );
                let outcome = process_batch(
                    service,
                    state,
                    run,
                    cancel,
                    &pairs,
                    &frame,
                    held,
                    watcher_reason,
                    turn,
                )
                .await;
                if let Some(finished) = outcome.finished {
                    return PlannerOutcome::Done(finished);
                }
                if let Some(stopped) = outcome.stopped {
                    return PlannerOutcome::Stopped(stopped);
                }
                if outcome.had_error {
                    let detail = run
                        .feedback
                        .last()
                        .cloned()
                        .unwrap_or_else(|| "Lệnh tức thời thất bại.".to_string());
                    return PlannerOutcome::Error(detail);
                }
                return PlannerOutcome::Done("Đã thực hiện lệnh tức thời.".to_string());
            }
        }

        if cancel.is_cancelled() {
            return PlannerOutcome::Stopped(stop_message(service, watcher_reason));
        }
        service
            .set_planner_status(
                state,
                AssistantPlannerState::Planning,
                Some(format!("Đang lập kế hoạch (lượt {turn}/{MAX_TURNS})…")),
            )
            .await;

        // 4. Context + planner model call.
        let tasks_summary = service.tasks_summary();
        let notes = service.notes_snapshot();
        let context = prompt::build_context(&ContextInput {
            task: task_text,
            user_said: &run.user_said,
            tasks_summary: &tasks_summary,
            notes: &notes,
            frame: Some(&frame),
            snapshot: run.snapshot.as_ref(),
            cursor_frame,
            confirmed: &run.confirmed,
            feedback: &run.feedback,
            mode: run.mode,
            turn,
            max_turns: MAX_TURNS,
        });
        let mut parts = vec![
            Part::Text(context),
            Part::Image {
                media_type: "image/png".to_string(),
                source: ImageSource::Base64(frame_png.clone()),
            },
        ];
        if let Some(extra) = run.extra_image.take() {
            parts.push(Part::Image {
                media_type: "image/png".to_string(),
                source: ImageSource::Base64(extra),
            });
        }
        let model =
            match resolve_planner_model(state, run.planner_model.as_deref(), task_text).await {
                Ok(model) => model,
                Err(error) => return PlannerOutcome::Error(error),
            };
        let reply = match call_model_text(
            state,
            model.clone(),
            prompt::system_prompt(run.mode),
            parts,
            cancel,
        )
        .await
        {
            Ok(reply) => reply,
            Err(error) => {
                if cancel.is_cancelled() {
                    return PlannerOutcome::Stopped(stop_message(service, watcher_reason));
                }
                return PlannerOutcome::Error(format!("Planner model lỗi: {error}"));
            }
        };
        state.log.log(
            "assistant_planner_turn",
            json!({
                "turn": turn,
                "model": format!("{}:{}", model.provider_id.as_str(), model.model_id.as_str()),
                "reply_chars": reply.chars().count(),
            }),
        );

        // 5. Parse reply lines.
        let parsed = crate::desktop::commands::parse_reply(&reply);
        let mut valid: Vec<(String, Command)> = Vec::new();
        for entry in parsed {
            match entry.result {
                Ok(command) => {
                    if valid.len() >= MAX_COMMANDS_PER_TURN {
                        run.feedback.push(format!(
                            "Đã bỏ qua '{line}' vì vượt quá {MAX_COMMANDS_PER_TURN} lệnh mỗi lượt.",
                            line = entry.raw
                        ));
                        continue;
                    }
                    valid.push((entry.raw, command));
                }
                Err(reason) => {
                    run.feedback.push(format!(
                        "Dòng bị bỏ qua: '{raw}' — {reason}",
                        raw = super::truncate_chars(&entry.raw, 120)
                    ));
                }
            }
        }
        if valid.is_empty() {
            run.feedback.push(
                "Không có dòng lệnh hợp lệ. Chỉ trả lời bằng các dòng lệnh, ví dụ `click 100 200` hoặc `done \"...\"`."
                    .to_string(),
            );
            continue;
        }

        // 6. Gate + execute.
        service
            .set_planner_status(
                state,
                AssistantPlannerState::Acting,
                Some(format!("Đang thực thi {} lệnh (lượt {turn}).", valid.len())),
            )
            .await;
        let outcome = process_batch(
            service,
            state,
            run,
            cancel,
            &valid,
            &frame,
            held,
            watcher_reason,
            turn,
        )
        .await;
        if let Some(finished) = outcome.finished {
            return PlannerOutcome::Done(finished);
        }
        if let Some(stopped) = outcome.stopped {
            return PlannerOutcome::Stopped(stopped);
        }
        if cancel.is_cancelled() {
            return PlannerOutcome::Stopped(stop_message(service, watcher_reason));
        }

        // 7. Optional remote decision-model completion check on a fresh frame.
        if outcome.acted && run.engine.is_remote() {
            let fresh_target = capture_target(&capture);
            if let Ok(fresh) = capture_now(fresh_target).await {
                let images = executor::decision_images(&fresh);
                let state_text = format!(
                    "Task: {task_text}\nConfirmed commands:\n{}",
                    run.confirmed.join("\n")
                );
                if let Some(probability) = run
                    .engine
                    .predicate(
                        "The latest screenshot shows the result of the action. Has the user's task been completed?",
                        &state_text,
                        &images,
                    )
                    .await
                    && probability >= 0.85
                {
                    let summary = "Tác vụ đã hoàn tất (xác minh bởi decision model).".to_string();
                    emit_update(
                        state,
                        AssistantUpdate::OutputTranscript {
                            text: summary.clone(),
                            finished: true,
                        },
                    )
                    .await;
                    return PlannerOutcome::Done(summary);
                }
            }
        }
    }
    PlannerOutcome::Stopped(format!(
        "Đã đạt giới hạn {MAX_TURNS} lượt mà chưa hoàn tất."
    ))
}

pub(super) async fn run_planner(
    service: Arc<AssistantService>,
    state: Arc<Orchestrator>,
    task_id: u64,
    task_text: String,
    cancel: CancellationToken,
) {
    let watcher_reason: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let mut monitor = None;
    let mut watcher = None;
    let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel::<InputEvent>();
    match dc::start_input_monitor(event_tx) {
        Ok(handle) => {
            monitor = Some(handle);
            let reason = Arc::clone(&watcher_reason);
            let cancel_clone = cancel.clone();
            watcher = Some(tokio::spawn(async move {
                if let Some(event) = event_rx.recv().await {
                    match event {
                        InputEvent::EmergencyStop => {
                            if let Ok(mut slot) = reason.lock() {
                                *slot = Some("Đã dừng khẩn cấp (Esc 2 lần).".to_string());
                            }
                        }
                        InputEvent::UserActivity { kind } => {
                            let what = match kind {
                                windagent_desktop_control::ActivityKind::Keyboard => "bàn phím",
                                windagent_desktop_control::ActivityKind::Mouse => "chuột",
                            };
                            if let Ok(mut slot) = reason.lock() {
                                *slot = Some(format!("Tạm dừng: người dùng vừa dùng {what}."));
                            }
                        }
                    }
                    cancel_clone.cancel();
                }
            }));
        }
        Err(error) => {
            state
                .log
                .log("assistant_input_monitor_failed", json!({ "error": error }));
        }
    }

    let mut run = PlannerRun::new(&service, &state, &task_text);
    let mut held = HeldState::default();
    state.log.log(
        "assistant_planner_started",
        json!({
            "task_id": task_id,
            "mode": format!("{:?}", run.mode),
            "decision_model": run.engine.label(),
        }),
    );
    let outcome = run_inner(
        &service,
        &state,
        &task_text,
        &cancel,
        &mut run,
        &mut held,
        &watcher_reason,
    )
    .await;
    held.release_all();
    if let Some(handle) = watcher {
        handle.abort();
    }
    drop(monitor);

    let (final_state, task_status, detail) = match outcome {
        PlannerOutcome::Done(summary) => (
            AssistantPlannerState::Done,
            AssistantTaskStatus::Done,
            Some(summary),
        ),
        PlannerOutcome::Stopped(message) => (
            AssistantPlannerState::Stopped,
            AssistantTaskStatus::Stopped,
            Some(message),
        ),
        PlannerOutcome::Error(message) => (
            AssistantPlannerState::Error,
            AssistantTaskStatus::Stopped,
            Some(message),
        ),
    };
    service.task_finish(task_id, task_status, detail.clone());
    let tasks = service.tasks_snapshot();
    emit_update(&state, AssistantUpdate::TaskList { tasks }).await;
    service
        .set_planner_status(&state, final_state, detail.clone())
        .await;
    state.log.log(
        "assistant_planner_finished",
        json!({
            "task_id": task_id,
            "state": format!("{final_state:?}"),
            "detail": detail,
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_detection_matches_process_names() {
        let make = |name: &str| WindowInfo {
            id: "window:1".to_string(),
            hwnd: 1,
            title: "T".to_string(),
            pid: 1,
            process_name: name.to_string(),
            rect: dc::Rect::default(),
            is_foreground: true,
        };
        assert!(is_browser(Some(&make("msedge.exe"))));
        assert!(is_browser(Some(&make("Chrome.exe"))));
        assert!(!is_browser(Some(&make("notepad.exe"))));
        assert!(!is_browser(None));
    }
}
