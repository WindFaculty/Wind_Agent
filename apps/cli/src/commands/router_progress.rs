//! Friendly, secret-free rendering of router progress on the CLI (Phase 6).
//!
//! The renderer is a pure mapping from [`RouterProgress`] to a human line (and
//! a machine JSON object), plus a [`RouterProgressSink`] that emits it. It is
//! deliberately separate from the event consumer: progress explains *why* the
//! request is waiting, while the consumer renders the model output. Neither
//! ever prints a credential or raw reasoning content.

use crate::runtime_support::print_json;
use serde_json::{json, Value};
use wind_runtime::{RequestState, RouterProgress, RouterProgressSink};

/// Human line for one progress event; `None` when there is nothing to say.
pub fn render_progress_line(progress: &RouterProgress) -> Option<String> {
    let line = match progress {
        RouterProgress::Calling {
            model_id,
            provider_id,
        } => match provider_id {
            Some(provider) => format!("Đang gọi {provider} · {model_id}"),
            None => format!("Đang gọi {model_id}"),
        },
        RouterProgress::SwitchingKey { .. } => {
            "Key bị giới hạn; chuyển sang key dự phòng".to_string()
        }
        RouterProgress::CoolingDown { retry_after_ms, .. } => match retry_after_ms {
            Some(ms) => format!("Các key đang cooldown; thử lại sau {} giây", ms / 1_000),
            None => "Các key đang cooldown; thử lại sau ít giây".to_string(),
        },
        RouterProgress::Receiving { .. } => "Đang nhận phản hồi".to_string(),
        RouterProgress::Completed { state, .. } => match state {
            RequestState::Succeeded => "Hoàn tất".to_string(),
            RequestState::Cancelled => "Đã hủy".to_string(),
            RequestState::Expired => "Hết thời gian".to_string(),
            RequestState::Failed => "Thất bại".to_string(),
            other => format!("Kết thúc: {other:?}"),
        },
    };
    Some(line)
}

/// Machine JSON for one progress event (no secret material).
pub fn render_progress_json(progress: &RouterProgress) -> Value {
    match progress {
        RouterProgress::Calling {
            model_id,
            provider_id,
        } => json!({
            "event": "progress", "kind": "calling",
            "model_id": model_id, "provider_id": provider_id,
        }),
        RouterProgress::SwitchingKey {
            model_id,
            provider_id,
        } => json!({
            "event": "progress", "kind": "switching_key",
            "model_id": model_id, "provider_id": provider_id,
        }),
        RouterProgress::CoolingDown {
            model_id,
            retry_after_ms,
        } => json!({
            "event": "progress", "kind": "cooling_down",
            "model_id": model_id, "retry_after_ms": retry_after_ms,
        }),
        RouterProgress::Receiving { model_id } => json!({
            "event": "progress", "kind": "receiving", "model_id": model_id,
        }),
        RouterProgress::Completed { model_id, state } => json!({
            "event": "progress", "kind": "completed",
            "model_id": model_id, "state": state,
        }),
    }
}

/// CLI progress sink: human lines on stderr, machine JSON on stdout.
pub struct CliProgressSink {
    json: bool,
}

impl CliProgressSink {
    pub fn new(json: bool) -> Self {
        Self { json }
    }
}

impl RouterProgressSink for CliProgressSink {
    fn on_progress(&self, progress: RouterProgress) {
        if self.json {
            print_json(true, &render_progress_json(&progress));
            return;
        }
        if let Some(line) = render_progress_line(&progress) {
            eprintln!("[router] {line}");
        }
    }
}
