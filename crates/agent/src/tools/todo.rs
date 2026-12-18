//! todo_write: the model's visible task list.
//!
//! Interactive giữ nguyên payload legacy (`workflow::TodoEntry`, trần 100
//! hàng, kết quả `Đã cập nhật N việc.`, thông báo `TodoUpdated` không đổi).
//! Autonomous (smoke run VM thật 2026-12-16) chỉ còn checklist việc ngắn:
//! `items` (danh sách đầy đủ) hoặc `update` (đổi trạng thái theo id), không
//! chặn cứng vì độ dài - cảnh báo mềm; các hàng cần kiểm chứng nằm ở
//! `spec_write`. Bằng chứng không bao giờ do model viết.

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use windagent_protocol::v3::{ContentBlock, SessionMode, SessionUpdate, TodoItem, ToolKind};

use crate::session::Item;
use crate::tools::{
    DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, ToolProfile, params_schema,
};
use crate::workflow::{
    ChecklistRow, MAX_CHECKLIST_TEXT_CHARS, MAX_INTERACTIVE_ROWS, RowKind, TodoEntry, TodoStatus,
    TodoUpdate, apply_todo_updates, current_todo_rows, normalize_rows, spec_rows, workflow_state,
};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TodoWriteParams {
    /// The complete task list after this update (full replacement).
    pub items: Vec<TodoEntry>,
}

/// Một việc của checklist Autonomous như schema quảng bá cho model.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
pub struct ChecklistItem {
    /// Stable item id (T1, T2, ...); reuse it in `update`.
    pub id: String,
    /// One short imperative work step (aim for <= 80 chars, max 120).
    pub text: String,
    pub status: TodoStatus,
    /// Spec row ids this step serves (e.g. ["S1", "S3"]).
    #[serde(default)]
    pub covers: Vec<String>,
    /// Required when blocked.
    #[serde(default)]
    pub reason: Option<String>,
}

/// Schema quảng bá của `todo_write` ở Autonomous: danh sách đầy đủ hoặc
/// cập nhật ngắn theo id.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
pub struct AutonomousTodoSchema {
    /// The full checklist (replaces the previous one). 3-8 short steps.
    #[serde(default)]
    pub items: Option<Vec<ChecklistItem>>,
    /// Cheap status changes by id, e.g. [{"id": "T2", "status": "completed"}].
    #[serde(default)]
    pub update: Option<Vec<TodoUpdate>>,
}

/// Một việc như Autonomous chấp nhận khi parse: schema quảng bá cộng các
/// trường legacy (spec_ref/expected/probe/kind/...) để phiên cũ vẫn chạy.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LenientItem {
    #[serde(default)]
    id: Option<String>,
    text: String,
    status: TodoStatus,
    #[serde(default)]
    #[allow(dead_code)]
    covers: Vec<String>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    spec_ref: Option<String>,
    #[serde(default)]
    expected: Option<String>,
    #[serde(default, alias = "verify")]
    probe: Option<String>,
    #[serde(default)]
    kind: Option<RowKind>,
    #[serde(default)]
    exemption: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LenientParams {
    #[serde(default)]
    items: Option<Vec<LenientItem>>,
    #[serde(default)]
    update: Option<Vec<TodoUpdate>>,
}

pub struct TodoWrite;

const AUTONOMOUS_DESCRIPTION: &str = "Your short work checklist: the next concrete steps, not the spec. Send `items` (the full list, replaces the previous one; 3-8 steps) or `update` (cheap status changes by id, e.g. [{\"id\":\"T2\",\"status\":\"completed\"}]). Each item: `id` (T1, T2, ...), `text` one short imperative step (aim for <= 80 chars, max 120; longer text is cut), `status` pending | in_progress | completed | blocked | cancelled (one in_progress at a time; blocked needs `reason`), optional `covers` the spec row ids it serves. Never put expected results, probes or spec quotes here: those belong in spec_write.";

fn autonomous_manifest() -> &'static ToolManifest {
    static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
    MANIFEST.get_or_init(|| ToolManifest {
        name: "todo_write".to_string(),
        description: AUTONOMOUS_DESCRIPTION.to_string(),
        parameters: params_schema::<AutonomousTodoSchema>(),
        kind: ToolKind::Other,
        default_policy: DefaultPolicy::Auto,
    })
}

fn lenient_entry(item: LenientItem) -> TodoEntry {
    TodoEntry {
        text: item.text,
        status: item.status,
        id: item.id,
        spec_ref: item.spec_ref,
        expected: item.expected,
        probe: item.probe,
        kind: item.kind,
        exemption: item.exemption,
        reason: item.reason,
    }
}

/// Cảnh báo mềm của checklist Autonomous (không bao giờ từ chối vì độ dài).
fn checklist_warnings(rows: &[ChecklistRow], raw_lengths: &[(String, usize)]) -> Vec<String> {
    let mut warnings = Vec::new();
    for (id, count) in raw_lengths {
        if *count > MAX_CHECKLIST_TEXT_CHARS {
            warnings.push(format!(
                "item {id} text is {count} chars (aim for <= 80): keep steps short; expected results and probes belong in spec_write."
            ));
        }
    }
    let in_progress: Vec<&str> = rows
        .iter()
        .filter(|row| row.status == TodoStatus::InProgress)
        .map(|row| row.id.as_str())
        .collect();
    if in_progress.len() > 1 {
        warnings.push(format!(
            "{} items are in_progress ({}): keep one in_progress at a time.",
            in_progress.len(),
            in_progress.join(", ")
        ));
    }
    for row in rows {
        if row.status == TodoStatus::Blocked && row.reason.is_none() {
            warnings.push(format!(
                "item {} is blocked without a `reason`: add one line saying what blocks it.",
                row.id
            ));
        }
    }
    warnings
}

/// Dòng tóm tắt spec cho kết quả checklist (hướng model về `spec_write`).
fn spec_line(items: &[(u64, Item)], task: Option<&str>) -> String {
    if spec_rows(items).is_none() {
        return "Spec: none yet - write the verifiable target rows with spec_write before the first production edit.".to_string();
    }
    let state = workflow_state(items, task);
    let covered = state
        .rows
        .iter()
        .filter(|row| {
            row.status == TodoStatus::Completed && !state.uncovered_rows.contains(&row.id)
        })
        .count();
    format!(
        "Spec: {}/{} rows covered; open {}",
        covered,
        state.rows.len(),
        if state.open_rows.is_empty() {
            "none".to_string()
        } else {
            state.open_rows.join(", ")
        }
    )
}

/// Text của task đầu tiên không phải system (cùng quy tắc với pinned state
/// trong `context`): caller của `validate_rows` cần đề bài để suy required
/// kinds và kind violations.
pub(crate) fn task_text(items: &[(u64, Item)]) -> Option<String> {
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

    fn manifest_for(&self, profile: ToolProfile) -> &ToolManifest {
        if profile == ToolProfile::Autonomous {
            autonomous_manifest()
        } else {
            self.manifest()
        }
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            if matches!(ctx.session.mode(), Ok(SessionMode::Autonomous)) {
                return execute_autonomous(ctx, args).await;
            }
            let params: TodoWriteParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => return ToolOutcome::error(format!("Tham số không hợp lệ: {error}")),
            };
            if params.items.len() > MAX_INTERACTIVE_ROWS {
                return ToolOutcome::error("todo_write nhận tối đa 100 việc.");
            }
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
            ToolOutcome::ok(format!("Đã cập nhật {count} việc."))
        })
    }
}

/// Checklist Autonomous: `items` thay toàn bộ, `update` vá theo id. Chỉ lỗi
/// khi tham số hỏng/không có gì để áp; độ dài và trạng thái chỉ cảnh báo.
async fn execute_autonomous(ctx: &ToolContext, args: Value) -> ToolOutcome {
    let params: LenientParams = match serde_json::from_value(args) {
        Ok(params) => params,
        Err(error) => {
            return ToolOutcome::error(format!(
                "Invalid parameters: {error}. Send {{\"items\": [{{\"id\": \"T1\", \"text\": \"...\", \"status\": \"pending\"}}]}} or {{\"update\": [{{\"id\": \"T1\", \"status\": \"completed\"}}]}}."
            ));
        }
    };
    if params.items.is_none() && params.update.is_none() {
        return ToolOutcome::error(
            "todo_write needs `items` (the full checklist) or `update` (status changes by id).",
        );
    }
    let history = ctx.session.items().unwrap_or_default();
    let mut legacy_fields = false;
    let mut raw_lengths: Vec<(String, usize)> = Vec::new();
    let mut rows: Vec<ChecklistRow> = match params.items {
        Some(list) => {
            if list.len() > MAX_INTERACTIVE_ROWS {
                return ToolOutcome::error(
                    "todo_write takes at most 100 items: keep 3-8 short steps.",
                );
            }
            let entries: Vec<TodoEntry> = list.into_iter().map(lenient_entry).collect();
            legacy_fields = entries.iter().any(|entry| {
                entry.spec_ref.is_some()
                    || entry.expected.is_some()
                    || entry.probe.is_some()
                    || entry.kind.is_some()
            });
            let rows = normalize_rows(&entries);
            raw_lengths = rows
                .iter()
                .map(|row| (row.id.clone(), row.text.chars().count()))
                .collect();
            rows
        }
        None => match current_todo_rows(&history) {
            Some(rows) => rows,
            None => {
                return ToolOutcome::error(
                    "no checklist yet: send `items` (the full list) before using `update`.",
                );
            }
        },
    };
    let mut warnings = Vec::new();
    if let Some(updates) = &params.update {
        for update in updates {
            if let Some(text) = &update.text {
                raw_lengths.push((update.id.trim().to_string(), text.trim().chars().count()));
            }
        }
        let unknown = apply_todo_updates(&mut rows, updates);
        if !unknown.is_empty() {
            warnings.push(format!(
                "unknown item ids ignored: {} (known: {}).",
                unknown.join(", "),
                rows.iter()
                    .map(|row| row.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    warnings.extend(checklist_warnings(&rows, &raw_lengths));
    if legacy_fields && spec_rows(&history).is_none() {
        warnings.push(
            "spec_ref/expected/probe/kind belong in spec_write: call spec_write with those rows and keep todo_write for short steps."
                .to_string(),
        );
    }

    let ui_items: Vec<TodoItem> = rows
        .iter()
        .map(|row| TodoItem {
            text: row.text.clone(),
            done: row.status == TodoStatus::Completed,
        })
        .collect();
    ctx.emit(SessionUpdate::TodoUpdated { items: ui_items })
        .await;

    let done = rows
        .iter()
        .filter(|row| row.status == TodoStatus::Completed)
        .count();
    let current = rows
        .iter()
        .find(|row| row.status == TodoStatus::InProgress)
        .map_or_else(|| "none".to_string(), |row| row.id.clone());
    let task = task_text(&history);
    let mut text = format!(
        "Checklist updated: {} items, {done} done, in progress {current}.\n{}",
        rows.len(),
        spec_line(&history, task.as_deref())
    );
    for warning in warnings {
        text.push_str("\n- ");
        text.push_str(&warning);
    }
    ToolOutcome::ok(text)
}
