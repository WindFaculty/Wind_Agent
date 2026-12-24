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
use windagent_session_api::{SessionMode, SessionUpdate, TodoItem, ToolKind};

use windagent_agent_api::item::Item;
use windagent_agent_api::tool::{
    DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, ToolProfile, params_schema,
};
use windagent_agent_context::verification::{session_edited_paths, session_evidence_entries};
use windagent_agent_context::workflow::{
    ChecklistRow, MAX_CHECKLIST_TEXT_CHARS, MAX_INTERACTIVE_ROWS, RowKind, TodoEntry, TodoStatus,
    TodoUpdate, WorkflowCalls, apply_todo_updates, cap_todo_text, covered_after, normalize_covers,
    normalize_rows,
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
    /// One short imperative step (aim for 80 characters, warning above 120, cut at 200).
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

const AUTONOMOUS_DESCRIPTION: &str = "Track 3-8 short work steps. Send `items` to replace the checklist with unique IDs (T1, T2, ...), or `update` for changes, e.g. [{\"id\":\"T2\",\"status\":\"completed\"}]. Keep one step in_progress. Give a reason when blocked. Link steps to spec IDs via `covers`. Keep expected results, probes and quotes in spec_write. Completing a step does not verify the spec.";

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

fn lenient_entry(item: LenientItem) -> (TodoEntry, Vec<String>) {
    let covers = normalize_covers(item.covers.iter().map(String::as_str));
    (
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
        },
        covers,
    )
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
fn spec_line(items: &[(u64, Item)], spec: Option<&[ChecklistRow]>) -> String {
    let Some(rows) = spec else {
        return "Spec: none yet - write the verifiable target rows with spec_write before the first production edit.".to_string();
    };
    // A status update only needs coverage and open IDs. Skip the finish
    // pipeline, and skip the ledger entirely until a row claims completion.
    let mut completed = rows
        .iter()
        .filter(|row| row.status == TodoStatus::Completed)
        .peekable();
    let covered = if completed.peek().is_some() {
        let ledger = session_evidence_entries(items);
        let last_edit = session_edited_paths(items).last().map(|(_, seq)| *seq);
        completed
            .filter(|row| covered_after(row, &ledger, last_edit))
            .count()
    } else {
        0
    };
    let open: Vec<_> = rows
        .iter()
        .filter(|row| matches!(row.status, TodoStatus::Pending | TodoStatus::InProgress))
        .map(|row| row.id.as_str())
        .collect();
    format!(
        "Spec: {}/{} rows covered; open {}",
        covered,
        rows.len(),
        if open.is_empty() {
            "none".to_string()
        } else {
            open.join(", ")
        }
    )
}

impl Tool for TodoWrite {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "todo_write".to_string(),
            description: "Replace the visible task list with the full list of up to 100 items. Give each item a short action in `text` and its current `status`. Keep one step in_progress, give a reason when blocked and mark a step completed only after doing it. Use stable IDs when supplied.".to_string(),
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
    let calls = WorkflowCalls::from_items(&history);
    let mut legacy_fields = false;
    let mut raw_lengths: Vec<(String, usize)> = Vec::new();
    let mut rows: Vec<ChecklistRow> = match params.items {
        Some(list) => {
            if list.len() > MAX_INTERACTIVE_ROWS {
                return ToolOutcome::error(
                    "todo_write takes at most 100 items: keep 3-8 short steps.",
                );
            }
            let (entries, links): (Vec<_>, Vec<_>) = list.into_iter().map(lenient_entry).unzip();
            legacy_fields = entries.iter().any(|entry| {
                entry.spec_ref.is_some()
                    || entry.expected.is_some()
                    || entry.probe.is_some()
                    || entry.kind.is_some()
            });
            let mut rows = normalize_rows(&entries);
            let mut ids = std::collections::HashSet::new();
            for (row, covers) in rows.iter_mut().zip(links) {
                if row.text.is_empty() {
                    return ToolOutcome::error(format!("item {} needs non-empty `text`.", row.id));
                }
                if !ids.insert(row.id.clone()) {
                    return ToolOutcome::error(format!(
                        "duplicate item id `{}`: use a unique id for each step.",
                        row.id
                    ));
                }
                row.covers = covers;
                raw_lengths.push((row.id.clone(), row.text.chars().count()));
                cap_todo_text(row);
            }
            rows
        }
        None => match calls.todo_rows() {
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
    let spec = calls.spec_rows();
    if legacy_fields && spec.is_none() {
        warnings.push(
            "spec_ref/expected/probe/kind belong in spec_write: call spec_write with those rows and keep todo_write for short steps."
                .to_string(),
        );
    }
    if let Some(targets) = &spec {
        for row in &rows {
            let unknown: Vec<_> = row
                .covers
                .iter()
                .filter(|id| !targets.iter().any(|target| &target.id == *id))
                .map(String::as_str)
                .collect();
            if !unknown.is_empty() {
                warnings.push(format!(
                    "item {} references unknown spec ids: {}.",
                    row.id,
                    unknown.join(", ")
                ));
            }
        }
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
    let mut text = format!(
        "Checklist updated: {} items, {done} done, in progress {current}.\n{}",
        rows.len(),
        spec_line(&history, spec.as_deref())
    );
    for warning in warnings {
        text.push_str("\n- ");
        text.push_str(&warning);
    }
    ToolOutcome::ok(text)
}
