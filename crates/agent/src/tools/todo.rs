//! todo_write: the model's visible task list.
//!
//! Schema chuẩn duy nhất là `workflow::TodoEntry` (M4 P4.2): interactive
//! giữ nguyên payload legacy (chỉ `text`/`status`, trần 100 hàng, kết quả
//! `Đã cập nhật N việc.`, thông báo `TodoUpdated` không đổi); autonomous
//! thêm chặn cứng (`workflow::validate_rows`) và soft report append vào kết
//! quả. Bằng chứng không bao giờ do model viết — không có field `evidence`.

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use windagent_protocol::v3::{ContentBlock, SessionMode, SessionUpdate, TodoItem, ToolKind};

use crate::session::Item;
use crate::tools::{DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, params_schema};
use crate::verification::{session_edited_paths, session_verification_entries};
use crate::workflow::{MAX_INTERACTIVE_ROWS, RowValidation, TodoEntry, TodoStatus, validate_rows};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TodoWriteParams {
    /// The complete task list after this update (full replacement).
    pub items: Vec<TodoEntry>,
}

pub struct TodoWrite;

/// Text của task đầu tiên không phải system (cùng quy tắc với pinned state
/// trong `context`): caller của `validate_rows` cần đề bài để suy required
/// kinds và kind violations.
fn task_text(items: &[(u64, Item)]) -> Option<String> {
    for (_, item) in items {
        let Item::UserMessage {
            content, system, ..
        } = item
        else {
            continue;
        };
        if *system {
            continue;
        }
        let text: String = content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text { text } => Some(text.as_str()),
                ContentBlock::File { .. } => None,
            })
            .collect();
        if !text.trim().is_empty() {
            return Some(text);
        }
    }
    None
}

/// Dòng tổng kết `Workflow: X/Y covered; open …; never-red …; missing kinds …`
/// cho kết quả autonomous (soft findings chi tiết append ngay dưới).
fn workflow_line(validation: &RowValidation, total: usize) -> String {
    let ids = |ids: &[String]| {
        if ids.is_empty() {
            "none".to_string()
        } else {
            ids.join(", ")
        }
    };
    let missing = if validation.missing_kinds.is_empty() {
        "none".to_string()
    } else {
        validation
            .missing_kinds
            .iter()
            .map(|kind| kind.label())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let duplicates = if validation.duplicate_probes.is_empty() {
        "none".to_string()
    } else {
        validation
            .duplicate_probes
            .iter()
            .map(|probe| {
                let mut text: String = probe.chars().take(80).collect();
                if probe.chars().count() > 80 {
                    text.push('…');
                }
                text
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!(
        "Workflow: {}/{} covered; open {}; never-red {}; duplicate probes {}; missing kinds {}",
        validation.covered,
        total,
        ids(&validation.open_rows),
        ids(&validation.never_red_rows),
        duplicates,
        missing
    )
}

impl Tool for TodoWrite {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "todo_write".to_string(),
            description: "Replace the visible task list. Send the full list every time. Each item: `id` stable row id (R1, R2, ...; reuse it when you update the row), `text` one spec sentence or acceptance criterion as WHEN <trigger> THEN <observable outcome>, one behaviour per row, `status` pending | in_progress | completed | blocked | cancelled (at most one in_progress; a blocked row needs `reason`), `spec_ref` the spec sentence or example this row comes from quoted verbatim, `expected` the exact observable result derived from the spec before you run the probe, `probe` (alias `verify`) the exact command that proves the row and can fail: unmasked and never print-only, `kind` spec | falsy | whitespace | namespace | error | api | entry | unsupported | interaction | regression, `exemption` only when a failing probe is impossible (say why in one line), `reason` required when blocked. A completed row needs both `probe` and `expected` and is only credited after that probe ran green and unmasked after the last edit; evidence is derived by the harness from run results, never write an `evidence` field. In an Autonomous session invalid rows are rejected with every problem and its exact fix, and nothing is updated; softer findings are appended to the result.".to_string(),
            parameters: params_schema::<TodoWriteParams>(),
            kind: ToolKind::Other,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: TodoWriteParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => return ToolOutcome::error(format!("Tham số không hợp lệ: {error}")),
            };
            if params.items.len() > MAX_INTERACTIVE_ROWS {
                return ToolOutcome::error("todo_write nhận tối đa 100 việc.");
            }

            // Chỉ Autonomous mới chặn cứng/report (L5): mode khác giữ đúng
            // hành vi hôm nay, kể cả hàng completed không có probe.
            let autonomous = matches!(ctx.session.mode(), Ok(SessionMode::Autonomous));
            let validation = if autonomous {
                let items = ctx.session.items().unwrap_or_default();
                let task = task_text(&items);
                let ledger = session_verification_entries(&items);
                let last_edit_seq = session_edited_paths(&items).last().map(|(_, seq)| *seq);
                let validation =
                    validate_rows(&params.items, task.as_deref(), &ledger, last_edit_seq);
                if !validation.hard.is_empty() {
                    let mut text = String::from(
                        "todo_write rejected (nothing was updated). Fix every problem below, then send the full list again:\n",
                    );
                    for problem in &validation.hard {
                        text.push_str(&format!("- {problem}\n"));
                    }
                    return ToolOutcome::error(text.trim_end());
                }
                Some(validation)
            } else {
                None
            };

            let items: Vec<TodoItem> = params
                .items
                .iter()
                .map(|entry| TodoItem {
                    text: entry.text.clone(),
                    done: matches!(entry.status, TodoStatus::Completed),
                })
                .collect();
            let count = items.len();
            ctx.emit(SessionUpdate::TodoUpdated { items }).await;

            let mut text = format!("Đã cập nhật {count} việc.");
            if let Some(validation) = &validation {
                text.push('\n');
                text.push_str(&workflow_line(validation, count));
                for finding in &validation.soft {
                    text.push_str("\n- ");
                    text.push_str(finding);
                }
            }
            ToolOutcome::ok(text)
        })
    }
}
