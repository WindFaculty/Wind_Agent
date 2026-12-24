//! The tools Gemini may call during a voice conversation.

use std::sync::Arc;

use serde_json::{Value, json};
use tokio::sync::mpsc;
use windagent_assistant_api::{AssistantCaptureMode, AssistantToolStatus, AssistantUpdate};
use windagent_text::encode_base64;
use windagent_types::{SessionId, WorkspaceId};

use crate::FileText;
use crate::capture::{capture_raw, encode_gemini_png, encode_preview_frame};
use crate::frames::{IncomingToolCall, LiveCommand};
use crate::state::{CaptureConfig, Shared};

const MAX_ENTRIES: usize = 200;
const MAX_HITS: usize = 40;
const MAX_CHANGES: usize = 15;
const MAX_ITEMS: usize = 10;

/// What to tell the person, and the answer for Gemini.
type Done = (String, Value);

pub(crate) async fn execute(
    shared: Arc<Shared>,
    commands: mpsc::Sender<LiveCommand>,
    call: IncomingToolCall,
) {
    let activity = |status, summary| AssistantUpdate::ToolActivity {
        call_id: call.id.clone(),
        name: call.name.clone(),
        status,
        summary,
    };
    let summary = running_summary(&call.name, &call.args);
    shared
        .emit(activity(AssistantToolStatus::Running, summary))
        .await;
    let (status, summary, response) = match run(&shared, &commands, &call).await {
        Ok((summary, value)) => (AssistantToolStatus::Completed, summary, value),
        Err(error) => {
            let answer = json!({ "ok": false, "error": error });
            (AssistantToolStatus::Failed, error, answer)
        }
    };
    shared.emit(activity(status, summary)).await;
    let _ = commands
        .send(LiveCommand::ToolResponse {
            call_id: call.id,
            name: call.name,
            response,
        })
        .await;
}

fn running_summary(name: &str, args: &Value) -> String {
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

/// The arguments of a call, and what the conversation is about.
struct Asked<'a> {
    args: &'a Value,
    workspace: Option<WorkspaceId>,
    session: Option<SessionId>,
}

impl Asked<'_> {
    fn text(&self, name: &str) -> Option<&str> {
        self.args[name].as_str()
    }

    fn required(&self, name: &str) -> Result<&str, String> {
        self.text(name)
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| format!("Thiếu tham số `{name}`."))
    }

    fn number(&self, name: &str) -> Option<u64> {
        self.args[name].as_u64()
    }

    fn workspace(&self) -> Result<&WorkspaceId, String> {
        self.workspace
            .as_ref()
            .ok_or_else(|| "Hiện chưa có workspace nào được mở.".to_string())
    }

    fn session(&self) -> Result<&SessionId, String> {
        self.session.as_ref().ok_or_else(|| {
            "Chưa có phiên WindAgent nào đang mở. Hãy mở hoặc tạo một phiên trò chuyện trước."
                .to_string()
        })
    }
}

async fn run(
    shared: &Shared,
    commands: &mpsc::Sender<LiveCommand>,
    call: &IncomingToolCall,
) -> Result<Done, String> {
    let (workspace, session) = shared.context();
    let asked = Asked {
        args: &call.args,
        workspace,
        session,
    };
    match call.name.as_str() {
        "workspace_tree" => tree(shared, &asked).await,
        "workspace_read_file" => read_file(shared, &asked).await,
        "workspace_search" => search(shared, &asked).await,
        "workspace_recent_changes" => recent_changes(shared, &asked).await,
        "session_summary" => session_summary(shared, &asked).await,
        "delegate_to_agent" => delegate(shared, &asked).await,
        "capture_screen_now" => capture_now(shared, commands).await,
        unknown => Err(format!("Công cụ không được hỗ trợ: {unknown}")),
    }
}

async fn tree(shared: &Shared, asked: &Asked<'_>) -> Result<Done, String> {
    let path = asked.text("path").unwrap_or("");
    let depth = asked.number("depth").unwrap_or(2).clamp(1, 3) as u32;
    let host = &shared.deps.host;
    let entries = host.list_files(asked.workspace()?, path, depth).await?;
    let shown: Vec<Value> = entries
        .iter()
        .take(MAX_ENTRIES)
        .map(|entry| json!({ "path": entry.path, "kind": entry.kind }))
        .collect();
    Ok((
        format!("Đã liệt kê {} mục trong workspace.", shown.len()),
        json!({ "ok": true, "total": entries.len(), "entries": shown }),
    ))
}

async fn read_file(shared: &Shared, asked: &Asked<'_>) -> Result<Done, String> {
    let path = asked.required("path")?;
    let start = asked.number("start_line").map(|line| line.max(1));
    let lines = asked.number("max_lines").unwrap_or(180).clamp(1, 400);
    let host = &shared.deps.host;
    let read = host
        .read_file(asked.workspace()?, path, start, lines)
        .await?;
    Ok(match read {
        FileText::Text {
            text,
            total_lines,
            truncated,
        } => (
            format!("Đã đọc {path} ({total_lines} dòng)."),
            json!({
                "ok": true,
                "path": path,
                "total_lines": total_lines,
                "truncated": truncated,
                "content": text,
            }),
        ),
        FileText::Binary => (
            format!("{path} là tệp nhị phân."),
            json!({ "ok": true, "path": path, "binary": true }),
        ),
    })
}

async fn search(shared: &Shared, asked: &Asked<'_>) -> Result<Done, String> {
    let query = asked.required("query")?;
    let host = &shared.deps.host;
    let found = host
        .search(asked.workspace()?, query, asked.text("glob"), MAX_HITS)
        .await?;
    let hits: Vec<Value> = found
        .hits
        .iter()
        .map(|hit| json!({ "path": hit.path, "line": hit.line, "preview": hit.preview }))
        .collect();
    Ok((
        format!("Tìm thấy {} kết quả cho \"{query}\".", hits.len()),
        json!({ "ok": true, "matches": hits, "truncated": found.truncated }),
    ))
}

async fn recent_changes(shared: &Shared, asked: &Asked<'_>) -> Result<Done, String> {
    let host = &shared.deps.host;
    let changes: Vec<Value> = host
        .recent_changes(asked.workspace()?, MAX_CHANGES)
        .await?
        .into_iter()
        .map(|change| {
            json!({ "changeset_id": change.id, "source": change.source, "files": change.files })
        })
        .collect();
    Ok((
        format!("Đã lấy {} tập thay đổi gần đây.", changes.len()),
        json!({ "ok": true, "changesets": changes }),
    ))
}

async fn session_summary(shared: &Shared, asked: &Asked<'_>) -> Result<Done, String> {
    let session = asked.session()?;
    let items = shared.deps.host.recent_items(session, MAX_ITEMS).await?;
    Ok((
        format!("Đã đọc {} mục gần nhất của phiên.", items.len()),
        json!({ "ok": true, "session_id": session, "recent_items": items }),
    ))
}

async fn delegate(shared: &Shared, asked: &Asked<'_>) -> Result<Done, String> {
    let prompt = asked.required("prompt")?.trim().to_string();
    let session = asked.session()?;
    let turn_id = shared.deps.host.delegate(session, prompt).await?;
    Ok((
        "Đã gửi nhiệm vụ sang tác tử WindAgent chính.".to_string(),
        json!({
            "ok": true,
            "session_id": session,
            "turn_id": turn_id,
            "message": "Đã gửi yêu cầu sang phiên WindAgent chính để thực thi."
        }),
    ))
}

async fn capture_now(
    shared: &Shared,
    commands: &mpsc::Sender<LiveCommand>,
) -> Result<Done, String> {
    let mut target = shared.capture_config();
    if target.mode == AssistantCaptureMode::Off {
        target = CaptureConfig {
            mode: AssistantCaptureMode::Screen,
            target_id: None,
            target_title: Some("Màn hình chính".to_string()),
        };
    }
    let (title, frame, preview) = tokio::task::spawn_blocking(move || {
        let image = capture_raw(&target)?;
        let frame = encode_base64(&encode_gemini_png(&image));
        let preview = encode_preview_frame(&image);
        Ok::<_, String>((image.source_title, frame, preview))
    })
    .await
    .map_err(|_| "Lỗi khi chụp màn hình.".to_string())??;
    let _ = commands.send(LiveCommand::Video(frame)).await;
    if let Some(preview) = preview {
        shared.emit(preview).await;
    }
    Ok((
        format!("Đã chụp khung hình từ {title}."),
        json!({ "ok": true, "source": title }),
    ))
}
