//! Workflow core thuần cho phiên autonomous (M4 CT-3/CT-9, P4.1): suy pha,
//! hàng checklist và bằng chứng từ ledger kiểm chứng, không thêm lưu trữ.
//! Validate cứng ở `todo_write` thuộc P4.2, các gate (pre-edit/finish)
//! thuộc P4.3; module này chỉ suy trạng thái và render khối `<workflow>`.
//!
//! `TodoEntry`/`TodoStatus` ở đây là schema chuẩn duy nhất của `todo_write`
//! (M4 P4.2): `tools::todo` tiêu thụ trực tiếp các type này, interactive chỉ
//! nới lỏng validation chứ không có schema riêng.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::session::Item;
use crate::verification::{
    VerificationEntry, VerificationSource, is_masked_command, session_edited_paths,
    session_evidence_entries,
};

/// Trạng thái một hàng checklist (M4 CT-3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    #[default]
    Pending,
    InProgress,
    Completed,
    Blocked,
    Cancelled,
}

/// Loại yêu cầu của một hàng (M4 CT-3), cho required-kind checks ở P4.2.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum RowKind {
    Spec,
    Falsy,
    Whitespace,
    Namespace,
    Error,
    Api,
    Entry,
    Unsupported,
    Interaction,
    Regression,
}

/// Một hàng `todo_write` như model gửi (M4 CT-3). `evidence` không bao giờ
/// do model viết (field lạ bị từ chối): bằng chứng được suy từ ledger kiểm
/// chứng (xem [`RowEvidence`]). `verify` là alias cũ của `probe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TodoEntry {
    pub text: String,
    pub status: TodoStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
    #[serde(default, alias = "verify", skip_serializing_if = "Option::is_none")]
    pub probe: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<RowKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exemption: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Hàng checklist sau chuẩn hoá (M4 CT-3): cùng trường với [`TodoEntry`]
/// nhưng `id` luôn có giá trị.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ChecklistRow {
    pub id: String,
    pub text: String,
    pub status: TodoStatus,
    /// Links to spec targets for navigation only. Never verification evidence.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub covers: Vec<String>,
    pub spec_ref: Option<String>,
    pub expected: Option<String>,
    pub probe: Option<String>,
    pub kind: Option<RowKind>,
    pub exemption: Option<String>,
    pub reason: Option<String>,
}

/// Bằng chứng một hàng đã được kiểm chứng, suy từ ledger (M4 CT-3/CT-4).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct RowEvidence {
    /// Seq của lần chạy đỏ đầu tiên khớp probe của hàng.
    pub red_seq: Option<u64>,
    /// Seq của lần chạy xanh (và không masked) khớp probe gần nhất.
    pub green_seq: Option<u64>,
    /// Seq của lần chạy khớp probe gần nhất.
    pub last_seq: Option<u64>,
    pub last_exit: Option<i64>,
    pub last_masked: bool,
    pub runs: u32,
    pub failed_tests: Vec<String>,
    pub sources: Vec<VerificationSource>,
}

/// Khóa của một lần bounce finish gate (M4 CT-9): tập stale đã sắp, seq của
/// review gần nhất, các hàng còn mở và mã blocker đã sắp.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct FinishKey {
    pub stale: Vec<String>,
    pub review_seq: Option<u64>,
    pub open: Vec<String>,
    pub blockers: Vec<String>,
}

/// Số lần đã bounce theo khóa và tổng số review bounce (M4 CT-9).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct FinishGateState {
    pub bounces: BTreeMap<String, u8>,
    pub review_bounces: u8,
}

/// Số hàng tối đa của matrix autonomous (M4 CT-3; P4.2 chặn cứng ở đây).
pub const MAX_ROWS: usize = 60;
/// Số hàng tối đa ở interactive (giới hạn cũ của `todo_write`, giữ nguyên).
pub const MAX_INTERACTIVE_ROWS: usize = 100;
/// Trần ký tự từng trường của một hàng autonomous (M4 CT-3).
pub const MAX_ID_CHARS: usize = 16;
pub const MAX_TEXT_CHARS: usize = 200;
pub const MAX_SPEC_REF_CHARS: usize = 200;
pub const MAX_EXPECTED_CHARS: usize = 300;
pub const MAX_PROBE_CHARS: usize = 1_000;
pub const MAX_EXEMPTION_CHARS: usize = 200;
pub const MAX_REASON_CHARS: usize = 200;
/// Số lần bounce tối đa cho một khóa hard blocker (M4 CT-9, dùng ở P4.3).
pub const MAX_HARD_BOUNCES: u8 = 2;
/// Số lần bounce tối đa cho một khóa soft blocker (M4 CT-9, dùng ở P4.3).
pub const MAX_SOFT_BOUNCES: u8 = 1;
/// Khối `<workflow>` không bao giờ dài quá số ký tự này (M4 CT-7).
pub const WORKFLOW_BLOCK_MAX_CHARS: usize = 1_200;

const ALL_KINDS: [RowKind; 10] = [
    RowKind::Spec,
    RowKind::Falsy,
    RowKind::Whitespace,
    RowKind::Namespace,
    RowKind::Error,
    RowKind::Api,
    RowKind::Entry,
    RowKind::Unsupported,
    RowKind::Interaction,
    RowKind::Regression,
];

impl RowKind {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Spec => "spec",
            Self::Falsy => "falsy",
            Self::Whitespace => "whitespace",
            Self::Namespace => "namespace",
            Self::Error => "error",
            Self::Api => "api",
            Self::Entry => "entry",
            Self::Unsupported => "unsupported",
            Self::Interaction => "interaction",
            Self::Regression => "regression",
        }
    }
}

impl TodoStatus {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
            Self::Blocked => "blocked",
            Self::Cancelled => "cancelled",
        }
    }
}

/// Trạng thái review đã join (P4.3/P5.3 điền từ marker `request_review`;
/// P4.1 giữ `None` trong [`workflow_state`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ReviewState {
    #[default]
    None,
    MissingVerdict {
        seq: u64,
    },
    FixFirst {
        seq: u64,
    },
    Ready {
        seq: u64,
    },
    Stale {
        seq: u64,
    },
}

impl ReviewState {
    /// Review `ready` sau lần sửa cuối (`last_edit_seq`) mới là đã review.
    #[must_use]
    pub fn is_ready_after(self, last_edit_seq: Option<u64>) -> bool {
        match self {
            Self::Ready { seq } => last_edit_seq.is_none_or(|edit| seq > edit),
            _ => false,
        }
    }
}

/// Một blocker của finish gate autonomous (M4 P4.3): `key` ổn định theo tập
/// blocker (CT-9) để đếm bounce theo khóa; `hard` quyết trần bounce
/// ([`MAX_HARD_BOUNCES`] hay [`MAX_SOFT_BOUNCES`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinishBlock {
    pub key: String,
    pub text: String,
    pub hard: bool,
}

/// Arguments của lần gọi `todo_write` THÀNH CÔNG gần nhất (M4 P4.3): lần gọi
/// mà tool result của nó là lỗi đã bị P4.2 chặn cứng, không được tính là
/// matrix hiện tại. Result chưa có (đang chạy dở) coi như không phải lỗi.
#[must_use]
pub fn latest_successful_todo_arguments(items: &[(u64, Item)]) -> Option<String> {
    let mut error_by_call: BTreeMap<String, bool> = BTreeMap::new();
    for (_, item) in items {
        if let Item::ToolResult {
            tool_call_id,
            is_error,
            ..
        } = item
        {
            error_by_call.insert(tool_call_id.to_string(), *is_error);
        }
    }
    for (_, item) in items.iter().rev() {
        let Item::AssistantMessage { tool_calls, .. } = item else {
            continue;
        };
        for call in tool_calls.iter().rev() {
            if call.tool != "todo_write" {
                continue;
            }
            if error_by_call
                .get(&call.tool_call_id.to_string())
                .copied()
                .unwrap_or(false)
            {
                continue;
            }
            return Some(call.arguments.clone());
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Spec + checklist split (smoke run VM thật 2026-12-16): spec mục tiêu
// (`spec_write`, hàng S1.. mang spec_ref/expected/probe/kind, vá theo id) là
// nguồn duy nhất của các hàng cần kiểm chứng; `todo_write` ở Autonomous chỉ
// còn checklist việc ngắn. Trường quá dài bị cắt kèm cảnh báo, không bao giờ
// từ chối cả danh sách vì độ dài.
// ---------------------------------------------------------------------------

/// Trần ký tự khuyến nghị cho một việc của checklist Autonomous (cảnh báo
/// mềm khi vượt; trần cứng khi dựng lại là [`MAX_TEXT_CHARS`]).
pub const MAX_CHECKLIST_TEXT_CHARS: usize = 120;

/// Một hàng spec trong lần gọi `spec_write`: thêm mới khi `id` chưa có, vá
/// từng trường khi đã có (trường vắng giữ nguyên, chuỗi rỗng xoá trường).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SpecRowPatch {
    /// Stable spec row id (S1, S2, ...); reuse it to update the row.
    pub id: String,
    /// One behaviour as WHEN <trigger> THEN <observable outcome> (max 200 chars).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// The spec sentence this row comes from, quoted verbatim (max 200 chars).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec_ref: Option<String>,
    /// The exact observable result, derived from the spec before running (max 300 chars).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
    /// The exact asserting command that proves the row and can fail.
    #[serde(default, alias = "verify", skip_serializing_if = "Option::is_none")]
    pub probe: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<RowKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<TodoStatus>,
    /// Only when a failing probe is impossible: say why in one line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exemption: Option<String>,
    /// Required when the status is blocked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Tham số `spec_write`: các hàng cần thêm/vá và các id cần xoá.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SpecWriteParams {
    /// Rows to add (new id) or patch (existing id). Send only what changes.
    #[serde(default)]
    pub rows: Vec<SpecRowPatch>,
    /// Patches of existing rows by id (status changes, field fixes).
    #[serde(default)]
    pub update: Vec<SpecRowPatch>,
    /// Ids of rows to delete.
    #[serde(default)]
    pub remove: Vec<String>,
}

/// Kết quả áp một bản vá spec: hàng đã áp, đã xoá, bị từ chối (giữ bản cũ)
/// và các trường đã bị cắt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpecApply {
    pub applied: Vec<String>,
    pub removed: Vec<String>,
    pub rejected: Vec<String>,
    pub truncated: Vec<String>,
}

impl SpecApply {
    /// Lần gọi không đổi được gì (mọi hàng bị từ chối, không xoá được id
    /// nào): tool trả lỗi và phần dựng lại bỏ qua lần gọi đó.
    #[must_use]
    pub fn changed_nothing(&self) -> bool {
        self.applied.is_empty() && self.removed.is_empty()
    }
}

/// Cắt `value` về `max` ký tự (kèm `…`); trả cờ đã cắt.
fn cut_field(value: &str, max: usize) -> (String, bool) {
    if value.chars().count() <= max {
        (value.to_string(), false)
    } else {
        (truncate_chars(value, max), true)
    }
}

fn patch_field(
    slot: &mut Option<String>,
    value: Option<&String>,
    row_id: &str,
    field: &str,
    max: usize,
    truncated: &mut Vec<String>,
) {
    let Some(value) = value else {
        return;
    };
    let value = value.trim();
    if value.is_empty() {
        *slot = None;
        return;
    }
    let (value, cut) = cut_field(value, max);
    if cut {
        truncated.push(format!("row {row_id} `{field}` cut to {max} chars"));
    }
    *slot = Some(value);
}

/// Lỗi cứng của một hàng spec sau khi vá (hàng bị từ chối, bản cũ giữ nguyên).
fn spec_row_problems(row: &ChecklistRow) -> Vec<String> {
    let label = row.id.as_str();
    let mut problems = Vec::new();
    if let Some(probe) = &row.probe {
        let count = probe.chars().count();
        if count > MAX_PROBE_CHARS {
            problems.push(format!(
                "row {label}: `probe` is {count} chars (max {MAX_PROBE_CHARS}): put the command in a script under /tmp and probe that script."
            ));
        } else if is_masked_command(probe) {
            problems.push(format!(
                "row {label}: `probe` `{}` is masked (its exit code is hidden by a pipe such as `| tail`): run it unmasked, or add `set -o pipefail;` before it.",
                truncate_chars(probe, 160)
            ));
        } else if is_print_only_probe(probe) {
            problems.push(format!(
                "row {label}: `probe` `{}` only prints and proves nothing: use an asserting command that exits non-zero when the behaviour is wrong.",
                truncate_chars(probe, 160)
            ));
        }
    }
    match row.status {
        TodoStatus::Completed if row.probe.is_none() || row.expected.is_none() => {
            problems.push(format!(
                "row {label} is `completed` but lacks `probe` or `expected`: add both, run the probe green after the last edit, then mark it completed."
            ));
        }
        TodoStatus::Blocked if row.reason.is_none() => {
            problems.push(format!(
                "row {label} is `blocked` but has no `reason`: add one line saying what blocks it."
            ));
        }
        _ => {}
    }
    problems
}

fn spec_title(row: &ChecklistRow) -> String {
    let source = row
        .spec_ref
        .as_deref()
        .or(row.expected.as_deref())
        .unwrap_or(&row.id);
    cut_field(source, MAX_TEXT_CHARS).0
}

/// Áp một bản vá `spec_write` lên `rows` (thuần, xác định: tool và phần
/// dựng lại dùng chung để luôn ra cùng một spec). Trường quá trần bị cắt
/// (probe thì không: cắt lệnh đổi nghĩa của nó); hàng có lỗi cứng bị từ
/// chối và giữ bản cũ; hàng không có `text` nhận text suy từ `spec_ref`,
/// `expected` hoặc chính id. Hàng MỚI (id chưa có) phải mang `expected` và
/// `probe` ngay khi thêm; `update` chỉ vá hàng đã có (phân tích smoke run
/// 2026-12-16: model bỏ sót trường tuỳ chọn và dồn kết quả vào `text`).
pub fn apply_spec_patch(rows: &mut Vec<ChecklistRow>, patch: &SpecWriteParams) -> SpecApply {
    let mut report = SpecApply::default();
    let entries = patch
        .rows
        .iter()
        .map(|entry| (entry, false))
        .chain(patch.update.iter().map(|entry| (entry, true)));
    for (index, (entry, is_update)) in entries.enumerate() {
        let id = entry.id.trim();
        if id.is_empty() {
            report.rejected.push(format!(
                "row at position {} has an empty `id`: use a stable id such as S{}.",
                index + 1,
                index + 1
            ));
            continue;
        }
        if id.chars().count() > MAX_ID_CHARS {
            report.rejected.push(format!(
                "row `{}`: `id` is longer than {MAX_ID_CHARS} chars: use a short id such as S{}.",
                truncate_chars(id, 24),
                index + 1
            ));
            continue;
        }
        let existing = rows.iter().position(|row| row.id == id);
        if existing.is_none() && is_update {
            report.rejected.push(format!(
                "update: no spec row `{id}`: add it under `rows` with `id`, `expected`, `probe` and `kind` first."
            ));
            continue;
        }
        if existing.is_none() {
            let filled =
                |value: &Option<String>| value.as_deref().is_some_and(|v| !v.trim().is_empty());
            let mut missing = Vec::new();
            if !filled(&entry.expected) {
                missing.push("`expected`");
            }
            if !filled(&entry.probe) {
                missing.push("`probe`");
            }
            if !missing.is_empty() {
                report.rejected.push(format!(
                    "row {id} is new but lacks {}: a new row needs `id`, `expected` (the exact result, not in `text`), `probe` and `kind` in the same object.",
                    missing.join(" and ")
                ));
                continue;
            }
        }
        if existing.is_none() && rows.len() >= MAX_ROWS {
            report.rejected.push(format!(
                "row {id}: the spec already has {MAX_ROWS} rows: merge or remove rows before adding more."
            ));
            continue;
        }
        let mut row = existing.map_or_else(
            || ChecklistRow {
                id: id.to_string(),
                text: String::new(),
                status: TodoStatus::Pending,
                covers: Vec::new(),
                spec_ref: None,
                expected: None,
                probe: None,
                kind: None,
                exemption: None,
                reason: None,
            },
            |position| rows[position].clone(),
        );
        let mut truncated = Vec::new();
        // Recompute the generated label when its source changes. Preserve
        // distinct free-text labels from older sessions.
        let refresh =
            (entry.spec_ref.is_some() || entry.expected.is_some()) && row.text == spec_title(&row);
        let mut text = (!refresh && !row.text.is_empty()).then(|| std::mem::take(&mut row.text));
        patch_field(
            &mut text,
            entry.text.as_ref(),
            id,
            "text",
            MAX_TEXT_CHARS,
            &mut truncated,
        );
        patch_field(
            &mut row.spec_ref,
            entry.spec_ref.as_ref(),
            id,
            "spec_ref",
            MAX_SPEC_REF_CHARS,
            &mut truncated,
        );
        patch_field(
            &mut row.expected,
            entry.expected.as_ref(),
            id,
            "expected",
            MAX_EXPECTED_CHARS,
            &mut truncated,
        );
        patch_field(
            &mut row.exemption,
            entry.exemption.as_ref(),
            id,
            "exemption",
            MAX_EXEMPTION_CHARS,
            &mut truncated,
        );
        patch_field(
            &mut row.reason,
            entry.reason.as_ref(),
            id,
            "reason",
            MAX_REASON_CHARS,
            &mut truncated,
        );
        if let Some(probe) = &entry.probe {
            let probe = probe.trim();
            row.probe = (!probe.is_empty()).then(|| probe.to_string());
        }
        if let Some(kind) = entry.kind {
            row.kind = Some(kind);
        }
        if let Some(status) = entry.status {
            if row.status == TodoStatus::Blocked
                && status != TodoStatus::Blocked
                && entry.reason.is_none()
            {
                row.reason = None;
            }
            row.status = status;
        }
        row.text = text.unwrap_or_else(|| spec_title(&row));
        let problems = spec_row_problems(&row);
        if !problems.is_empty() {
            report.rejected.extend(problems);
            continue;
        }
        report.truncated.extend(truncated);
        match existing {
            Some(position) => rows[position] = row,
            None => rows.push(row),
        }
        report.applied.push(id.to_string());
    }
    for raw in &patch.remove {
        let id = raw.trim();
        if let Some(position) = rows.iter().position(|row| row.id == id) {
            rows.remove(position);
            report.removed.push(id.to_string());
        } else if !id.is_empty() {
            report
                .rejected
                .push(format!("remove: no spec row `{id}` (nothing removed)."));
        }
    }
    report
}

/// Borrow successful writes newest first. A result can only acknowledge
/// a preceding call of the same tool in the same turn.
#[derive(Default)]
pub(crate) struct WorkflowCalls<'a> {
    specs: Vec<&'a str>,
    todos: Vec<&'a str>,
}

impl<'a> WorkflowCalls<'a> {
    pub(crate) fn from_items(items: &'a [(u64, Item)]) -> Self {
        let mut writes = Self::default();
        let mut successful = HashSet::new();
        for (_, item) in items.iter().rev() {
            match item {
                Item::ToolResult {
                    turn_id,
                    tool_call_id,
                    tool,
                    is_error: false,
                    ..
                } if matches!(tool.as_str(), "spec_write" | "todo_write") => {
                    successful.insert((turn_id, tool_call_id, tool.as_str()));
                }
                Item::AssistantMessage {
                    turn_id,
                    tool_calls,
                    ..
                } => {
                    for call in tool_calls.iter().rev() {
                        let target = match call.tool.as_str() {
                            "spec_write" => &mut writes.specs,
                            "todo_write" => &mut writes.todos,
                            _ => continue,
                        };
                        if successful.remove(&(turn_id, &call.tool_call_id, call.tool.as_str())) {
                            target.push(&call.arguments);
                        }
                    }
                }
                _ => {}
            }
        }
        writes
    }

    pub(crate) fn spec_rows(&self) -> Option<Vec<ChecklistRow>> {
        if self.specs.is_empty() {
            return None;
        }
        let mut rows = Vec::new();
        for arguments in self.specs.iter().rev() {
            if let Ok(patch) = serde_json::from_str::<SpecWriteParams>(arguments) {
                apply_spec_patch(&mut rows, &patch);
            }
        }
        Some(rows)
    }

    pub(crate) fn todo_rows(&self) -> Option<Vec<ChecklistRow>> {
        // Older full replacements are irrelevant. Decode each needed payload
        // once, then apply its updates in chronological order.
        let mut patches = Vec::new();
        for arguments in &self.todos {
            let mut value = serde_json::from_str::<Value>(arguments).ok()?;
            if let Some(update) = value.get_mut("update")
                && let Ok(updates) = serde_json::from_value::<Vec<TodoUpdate>>(update.take())
            {
                patches.push(updates);
            }
            if let Some(list) = value.get("items").filter(|v| !v.is_null()) {
                let mut rows = parse_checklist_items(list.as_array()?)?;
                for patch in patches.iter().rev() {
                    apply_todo_updates(&mut rows, patch);
                }
                for row in &mut rows {
                    cap_todo_text(row);
                }
                return Some(rows);
            }
        }
        None
    }
}

/// Spec hiện tại dựng lại từ mọi lần `spec_write` thành công (vá theo thứ
/// tự). `None` khi phiên chưa có lần `spec_write` thành công nào.
#[must_use]
pub fn spec_rows(items: &[(u64, Item)]) -> Option<Vec<ChecklistRow>> {
    WorkflowCalls::from_items(items).spec_rows()
}

/// Một lần cập nhật ngắn của checklist (`todo_write` dạng `update`): đổi
/// trạng thái (và tuỳ chọn text/reason) của việc có `id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TodoUpdate {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<TodoStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Áp các `update` lên checklist; trả id không tồn tại (bị bỏ qua).
pub fn apply_todo_updates(rows: &mut [ChecklistRow], updates: &[TodoUpdate]) -> Vec<String> {
    let mut unknown = Vec::new();
    for update in updates {
        let id = update.id.trim();
        let Some(row) = rows.iter_mut().find(|row| row.id == id) else {
            unknown.push(id.to_string());
            continue;
        };
        if let Some(status) = update.status {
            if row.status == TodoStatus::Blocked && status != TodoStatus::Blocked {
                row.reason = None;
            }
            row.status = status;
        }
        if let Some(text) = update.text.as_deref().map(str::trim)
            && !text.is_empty()
        {
            row.text = cut_field(text, MAX_TEXT_CHARS).0;
        }
        if let Some(reason) = update.reason.as_deref().map(str::trim) {
            row.reason = (!reason.is_empty()).then(|| cut_field(reason, MAX_REASON_CHARS).0);
        }
    }
    unknown
}

/// Checklist hiện tại: danh sách `items` đầy đủ gần nhất rồi các `update`
/// sau nó, từ các lần `todo_write` thành công. Text quá
/// [`MAX_TEXT_CHARS`] bị cắt khi dựng lại. `None` khi chưa có danh sách.
#[must_use]
pub fn current_todo_rows(items: &[(u64, Item)]) -> Option<Vec<ChecklistRow>> {
    WorkflowCalls::from_items(items).todo_rows()
}

pub(crate) fn cap_todo_text(row: &mut ChecklistRow) {
    if row.text.chars().count() > MAX_TEXT_CHARS {
        row.text = truncate_chars(&row.text, MAX_TEXT_CHARS);
    }
}

/// Hàng checklist kiểu cũ có mang trường kiểm chứng (spec_ref/expected/
/// probe/kind) hay không.
fn carries_verification(row: &ChecklistRow) -> bool {
    row.spec_ref.is_some() || row.expected.is_some() || row.probe.is_some() || row.kind.is_some()
}

/// Các hàng cần kiểm chứng của phiên: spec (`spec_write`) khi đã có; nếu
/// chưa, checklist `todo_write` kiểu cũ khi nó mang trường kiểm chứng
/// (tương thích ngược); checklist việc ngắn thuần thì không phải spec.
#[must_use]
pub fn verified_rows(items: &[(u64, Item)]) -> Vec<ChecklistRow> {
    let calls = WorkflowCalls::from_items(items);
    if let Some(rows) = calls.spec_rows() {
        return rows;
    }
    calls
        .todo_rows()
        .filter(|rows| rows.iter().any(carries_verification))
        .unwrap_or_default()
}

/// Các tên test hỏng đọc từ output của một lần chạy (M4 P4.3): dòng
/// `FAILED`/`ERROR` của pytest, `--- FAIL:` của go test, dòng
/// `<name> ... FAILED` của cargo test, và `FAIL <file>`/`✕` của jest/vitest.
/// Thứ tự xuất hiện được giữ, khử trùng, tối đa 50 tên.
#[must_use]
pub fn parse_failed_tests(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let push = |name: &str, out: &mut Vec<String>| {
        let name = name
            .trim()
            .trim_matches(|c| matches!(c, '-' | '*' | '`' | '"' | '\''));
        if !name.is_empty()
            && name.len() <= 300
            && !out.contains(&name.to_string())
            && out.len() < 50
        {
            out.push(name.to_string());
        }
    };
    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        // go test: `--- FAIL: Name` (kiểm tra trước khi lột bullet `-`).
        if let Some(rest) = trimmed
            .strip_prefix("--- FAIL:")
            .or_else(|| trimmed.strip_prefix("--- FAIL "))
        {
            push(rest.split_whitespace().next().unwrap_or(""), &mut out);
            continue;
        }
        let line = trimmed.trim_start_matches(['-', '*', ' ']);
        for prefix in ["FAILED ", "ERROR "] {
            if let Some(rest) = line.strip_prefix(prefix) {
                push(rest.split_whitespace().next().unwrap_or(""), &mut out);
                continue;
            }
        }
        if let Some(rest) = line.strip_prefix("FAIL:") {
            push(rest.split_whitespace().next().unwrap_or(""), &mut out);
            continue;
        }
        if line.starts_with("test ")
            && line.ends_with("FAILED")
            && !line.starts_with("test result")
            && let Some(name) = line[5..].split(" ...").next()
        {
            push(name, &mut out);
            continue;
        }
        if let Some(rest) = line.strip_prefix("FAIL ") {
            let token = rest.split_whitespace().next().unwrap_or("");
            if token.contains('/') || token.contains('.') {
                push(token, &mut out);
                continue;
            }
        }
        for mark in ['✕', '×', '✗'] {
            if let Some(rest) = line.strip_prefix(mark) {
                push(rest.split(" (").next().unwrap_or(""), &mut out);
            }
        }
    }
    out
}

/// Test hỏng mới so với baseline: tên hỏng ở lần chạy quyết định sau lần sửa
/// cuối mà không từng hỏng ở lần chạy quyết định trước lần sửa đầu. Một lệnh
/// chạy lại xanh sau đó xóa tên khỏi danh sách (theo lệnh quyết định gần nhất).
fn new_failing_tests(
    items: &[(u64, Item)],
    entries: &[VerificationEntry],
    first_edit_seq: Option<u64>,
    last_edit_seq: Option<u64>,
) -> Vec<String> {
    let mut text_by_seq: BTreeMap<u64, &str> = BTreeMap::new();
    for (seq, item) in items {
        if let Item::ToolResult { text, .. } = item {
            text_by_seq.insert(*seq, text.as_str());
        }
    }
    let baseline_before = first_edit_seq.unwrap_or(u64::MAX);
    let current_after = last_edit_seq.unwrap_or(0);
    let mut baseline: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut current: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for entry in entries {
        if entry.masked {
            continue;
        }
        let Some(exit) = entry.exit_code else {
            continue;
        };
        let failed = if exit == 0 {
            Vec::new()
        } else {
            text_by_seq
                .get(&entry.seq)
                .map_or_else(Vec::new, |text| parse_failed_tests(text))
        };
        if entry.seq < baseline_before {
            baseline.insert(&entry.command, failed.clone());
        }
        if entry.seq > current_after {
            current.insert(&entry.command, failed);
        }
    }
    let baseline_names: BTreeSet<&str> = baseline
        .values()
        .flat_map(|names| names.iter().map(String::as_str))
        .collect();
    let mut out: Vec<String> = Vec::new();
    for names in current.values() {
        for name in names {
            if !baseline_names.contains(name.as_str()) && !out.contains(name) {
                out.push(name.clone());
            }
        }
    }
    out
}

/// Join marker review mới nhất của cả phiên vào [`ReviewState`] (M4 P4.3):
/// `ready` trước lần sửa cuối là `Stale`, verdict hỏng/timeout là
/// `MissingVerdict`. Gate theo lượt (kèm rulings trong final text) dùng
/// `verification::analyze_review_with_text`; đây là trạng thái cho pha.
fn review_state_from_items(items: &[(u64, Item)], last_edit_seq: Option<u64>) -> ReviewState {
    let Some((seq, text)) = items.iter().rev().find_map(|(seq, item)| {
        let Item::ToolResult { tool, text, .. } = item else {
            return None;
        };
        (tool == "request_review").then(|| (*seq, text.clone()))
    }) else {
        return ReviewState::None;
    };
    let Some(marker) = crate::context::parse_review_marker(&text) else {
        return ReviewState::MissingVerdict { seq };
    };
    if marker.timeout {
        return ReviewState::MissingVerdict { seq };
    }
    match marker.verdict {
        crate::review::ReviewVerdict::Ready => {
            if last_edit_seq.is_none_or(|edit| seq > edit) {
                ReviewState::Ready { seq }
            } else {
                ReviewState::Stale { seq }
            }
        }
        crate::review::ReviewVerdict::FixFirst => ReviewState::FixFirst { seq },
        crate::review::ReviewVerdict::Invalid | crate::review::ReviewVerdict::None => {
            ReviewState::MissingVerdict { seq }
        }
    }
}

/// Đường dẫn mà một lời gọi edit nhắm tới (rỗng với tool không phải edit).
#[must_use]
pub fn production_edit_paths(tool: &str, args: &Value) -> Vec<String> {
    match tool {
        "edit" | "write_file" | "lsp_rename" => args
            .get("path")
            .and_then(Value::as_str)
            .map(|path| vec![path.to_string()])
            .unwrap_or_default(),
        "apply_patch" => args
            .get("patch")
            .and_then(Value::as_str)
            .map(|patch| {
                crate::tools::patch_targets(patch)
                    .into_iter()
                    .map(|(path, _)| path)
                    .collect()
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn edit_target_exempt(path: &str) -> bool {
    let normalized = path.trim().replace('\\', "/");
    let normalized = normalized.strip_prefix("./").unwrap_or(&normalized);
    if normalized == ".windagent" || normalized.starts_with(".windagent/") {
        return true;
    }
    if crate::tools::vm_scratch_path(path).is_some() {
        return true;
    }
    // Scratch host theo đúng nghĩa đen của brief: /tmp, /var/tmp (ngoài
    // /tmp/work là cây làm việc của VM, vẫn là production).
    (normalized.starts_with("/tmp/") && !normalized.starts_with("/tmp/work/"))
        || normalized.starts_with("/var/tmp/")
}

/// Lời gọi này có phải production edit bị pre-edit gate quản không: tool
/// edit (`edit|write_file|apply_patch|lsp_rename`) nhắm tới ít nhất một
/// đường dẫn ngoài scratch (`/tmp`, `/var/tmp`, `.windagent/`). `write_plan`
/// và mọi tool khác không bao giờ bị chặn ở đây.
#[must_use]
pub fn is_production_edit(tool: &str, args: &Value) -> bool {
    production_edit_paths(tool, args)
        .iter()
        .any(|path| !edit_target_exempt(path))
}

/// Pha của task autonomous (A4 §3.4), suy từ [`WorkflowState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskPhase {
    Orient,
    Matrix,
    Reproduce,
    Implement,
    Verify,
    Review,
    Done,
}

impl TaskPhase {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Orient => "orient",
            Self::Matrix => "matrix",
            Self::Reproduce => "reproduce",
            Self::Implement => "implement",
            Self::Verify => "verify",
            Self::Review => "review",
            Self::Done => "done",
        }
    }
}

/// Workflow state suy thuần từ items (A4 §3.4): hàng của lần `todo_write`
/// gần nhất join với ledger kiểm chứng của cả phiên, không có lưu trữ mới.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkflowState {
    pub rows: Vec<ChecklistRow>,
    /// Bằng chứng song song với `rows` (cùng thứ tự).
    pub evidence: Vec<RowEvidence>,
    pub missing_kinds: Vec<RowKind>,
    pub invalid_rows: Vec<String>,
    pub open_rows: Vec<String>,
    pub uncovered_rows: Vec<String>,
    pub never_red_rows: Vec<String>,
    pub duplicate_probes: Vec<String>,
    /// Test hỏng mới so với baseline pristine; P4.3 điền (cần output text).
    pub new_failing_tests: Vec<String>,
    /// Join marker review thuộc P4.3/P5.3; ở P4.1 luôn `None`.
    pub review: ReviewState,
    pub first_edit_seq: Option<u64>,
    pub last_edit_seq: Option<u64>,
}

fn opt_field(entry: &Value, key: &str) -> Option<String> {
    entry
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// Parse arguments của lần gọi `todo_write` thành hàng chuẩn hoá.
///
/// `None` khi JSON hỏng, thiếu `items`, một hàng thiếu `text` rỗng hoặc có
/// `status`/`kind` không nhận diện được: degrade, không đoán. Hàng thiếu
/// `id` được cấp `R<n>` theo vị trí; thiếu `status` thì suy từ cờ legacy
/// `done` (như pinned state ở `context`).
#[must_use]
pub fn parse_checklist(arguments: &str) -> Option<Vec<ChecklistRow>> {
    let args: Value = serde_json::from_str(arguments).ok()?;
    parse_checklist_items(args.get("items")?.as_array()?)
}

pub(crate) fn normalize_covers<'a>(ids: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut seen = HashSet::new();
    ids.map(str::trim)
        .filter(|id| {
            !id.is_empty() && id.chars().count() <= MAX_ID_CHARS && !id.contains(char::is_control)
        })
        .filter(|id| seen.insert(*id))
        .take(MAX_ROWS)
        .map(str::to_owned)
        .collect()
}

fn parse_checklist_items(raw: &[Value]) -> Option<Vec<ChecklistRow>> {
    let mut rows = Vec::with_capacity(raw.len());
    for (index, entry) in raw.iter().enumerate() {
        let text = entry.get("text")?.as_str()?.trim().to_string();
        if text.is_empty() {
            return None;
        }
        let status = match entry.get("status").and_then(Value::as_str) {
            Some(raw_status) => match raw_status.trim().to_ascii_lowercase().as_str() {
                "pending" => TodoStatus::Pending,
                "in_progress" => TodoStatus::InProgress,
                "completed" => TodoStatus::Completed,
                "blocked" => TodoStatus::Blocked,
                "cancelled" => TodoStatus::Cancelled,
                _ => return None,
            },
            None if entry.get("done").and_then(Value::as_bool) == Some(true) => {
                TodoStatus::Completed
            }
            None => TodoStatus::Pending,
        };
        let kind = match entry.get("kind").and_then(Value::as_str) {
            None => None,
            Some(raw_kind) => Some(match raw_kind.trim().to_ascii_lowercase().as_str() {
                "spec" => RowKind::Spec,
                "falsy" => RowKind::Falsy,
                "whitespace" => RowKind::Whitespace,
                "namespace" => RowKind::Namespace,
                "error" => RowKind::Error,
                "api" => RowKind::Api,
                "entry" => RowKind::Entry,
                "unsupported" => RowKind::Unsupported,
                "interaction" => RowKind::Interaction,
                "regression" => RowKind::Regression,
                _ => return None,
            }),
        };
        rows.push(ChecklistRow {
            id: opt_field(entry, "id").unwrap_or_else(|| format!("R{}", index + 1)),
            text,
            status,
            covers: normalize_covers(
                entry
                    .get("covers")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str),
            ),
            spec_ref: opt_field(entry, "spec_ref"),
            expected: opt_field(entry, "expected"),
            probe: opt_field(entry, "probe").or_else(|| opt_field(entry, "verify")),
            kind,
            exemption: opt_field(entry, "exemption"),
            reason: opt_field(entry, "reason"),
        });
    }
    Some(rows)
}

fn trimmed_opt(value: &Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// Chuẩn hoá các hàng như model gửi thành [`ChecklistRow`] (cùng quy tắc với
/// [`parse_checklist`]): trim mọi trường, trường tuỳ chọn rỗng thành `None`,
/// hàng thiếu `id` nhận `R<n>` theo vị trí.
#[must_use]
pub fn normalize_rows(entries: &[TodoEntry]) -> Vec<ChecklistRow> {
    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| ChecklistRow {
            id: trimmed_opt(&entry.id).unwrap_or_else(|| format!("R{}", index + 1)),
            text: entry.text.trim().to_string(),
            status: entry.status,
            covers: Vec::new(),
            spec_ref: trimmed_opt(&entry.spec_ref),
            expected: trimmed_opt(&entry.expected),
            probe: trimmed_opt(&entry.probe),
            kind: entry.kind,
            exemption: trimmed_opt(&entry.exemption),
            reason: trimmed_opt(&entry.reason),
        })
        .collect()
}

/// Kết quả validate một bản `todo_write` autonomous (M4 P4.2): `hard` là lỗi
/// chặn cứng (không persist, liệt kê kèm cách sửa), `soft` là finding vẫn
/// persist và được append vào tool result. Các trường còn lại phục vụ dòng
/// tổng kết `Workflow: X/Y covered; open …; never-red …; missing kinds …`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RowValidation {
    pub hard: Vec<String>,
    pub soft: Vec<String>,
    pub covered: usize,
    pub open_rows: Vec<String>,
    pub never_red_rows: Vec<String>,
    pub missing_kinds: Vec<RowKind>,
    pub duplicate_probes: Vec<String>,
}

/// Probe chỉ in mà không assert gì: token đầu của segment cuối nằm trong
/// danh sách print-only của A4 §3.3.
fn is_print_only_probe(probe: &str) -> bool {
    const PRINT_ONLY: [&str; 8] = ["echo", "printf", "true", ":", "cat", "ls", "pwd", "sleep"];
    let segments = split_command_segments(probe);
    let Some(last) = segments.last() else {
        return false;
    };
    let Some(first) = last.split_whitespace().next() else {
        return false;
    };
    let base = first
        .rsplit('/')
        .next()
        .unwrap_or(first)
        .trim_matches(['"', '\'']);
    PRINT_ONLY
        .iter()
        .any(|token| base.eq_ignore_ascii_case(token))
}

fn check_cap(hard: &mut Vec<String>, row_label: &str, field: &str, value: &str, max: usize) {
    let count = value.chars().count();
    if count > max {
        hard.push(format!(
            "row {row_label}: `{field}` is {count} chars (max {max}): shorten it to at most {max} chars and send the full list again."
        ));
    }
}

fn kind_fix(row_id: &str, kind: RowKind) -> String {
    let label = kind.label();
    let fix = match kind {
        RowKind::Spec => {
            "set `spec_ref` to a sentence from the task quoted verbatim (it must appear in the task text)"
        }
        RowKind::Api | RowKind::Entry => {
            "set `probe` to a command containing a spec-named identifier from the task"
        }
        RowKind::Unsupported => {
            "set `expected` to say the path stays unsupported (raise / error / panic / unchanged / must not)"
        }
        RowKind::Error => {
            "set `expected` to name an error form (e.g. an `Error`/`Exception` type or raise/error)"
        }
        RowKind::Falsy => {
            "mention a falsy token (0 / false / empty / null / none / absent / zero / default) in `text`, `expected` or `spec_ref`"
        }
        RowKind::Whitespace => {
            "mention a whitespace token (space / tab / whitespace / header / continuation / trim) in `text`, `expected` or `spec_ref`"
        }
        RowKind::Namespace => "mention eval / repr / namespace in `text`, `expected` or `spec_ref`",
        RowKind::Interaction => {
            "name at least two spec identifiers from the task in `spec_ref` or `expected`"
        }
        RowKind::Regression => "set `probe` to a test command (it must contain `test`)",
    };
    format!("row {row_id} kind `{label}` is invalid: {fix}.")
}

/// Validate các hàng `todo_write` cho phiên autonomous (M4 CT-3/P4.2, đúng
/// bảng hard/soft của A4 §3.3): hàng thừa trường/không đúng chuẩn bị chặn
/// cứng và không persist; vi phạm kind, thiếu kind, trùng probe và hàng
/// covered/never-red theo ledger là soft report (vẫn persist).
#[must_use]
pub fn validate_rows(
    entries: &[TodoEntry],
    task: Option<&str>,
    ledger: &[VerificationEntry],
    last_edit_seq: Option<u64>,
) -> RowValidation {
    let rows = normalize_rows(entries);
    let mut hard: Vec<String> = Vec::new();
    let mut soft: Vec<String> = Vec::new();

    if entries.len() > MAX_ROWS {
        hard.push(format!(
            "too many rows: {} rows (max {MAX_ROWS} in Autonomous): merge or remove rows so the full list has at most {MAX_ROWS} rows.",
            entries.len()
        ));
    }
    let open_rows: Vec<String> = rows
        .iter()
        .filter(|row| matches!(row.status, TodoStatus::Pending | TodoStatus::InProgress))
        .map(|row| row.id.clone())
        .collect();
    let in_progress: Vec<&str> = rows
        .iter()
        .filter(|row| row.status == TodoStatus::InProgress)
        .map(|row| row.id.as_str())
        .collect();
    if in_progress.len() > 1 {
        hard.push(format!(
            "more than one row is `in_progress` ({}): keep exactly one `in_progress` row and set the others to `pending`.",
            in_progress.join(", ")
        ));
    }

    for (index, (entry, row)) in entries.iter().zip(&rows).enumerate() {
        let label = row.id.as_str();
        if entry.id.as_deref().is_some_and(|id| id.trim().is_empty()) {
            hard.push(format!(
                "row at position {} has an empty `id`: set `id` to a stable value such as `R{}` (max {MAX_ID_CHARS} chars) and reuse it on every update.",
                index + 1,
                index + 1
            ));
        }
        if let Some(id) = entry
            .id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            check_cap(&mut hard, label, "id", id, MAX_ID_CHARS);
        }
        if row.text.is_empty() {
            hard.push(format!(
                "row {label}: `text` is empty: write one WHEN <trigger> THEN <observable outcome> behaviour per row."
            ));
        } else {
            check_cap(&mut hard, label, "text", &row.text, MAX_TEXT_CHARS);
        }
        if let Some(spec_ref) = &row.spec_ref {
            check_cap(&mut hard, label, "spec_ref", spec_ref, MAX_SPEC_REF_CHARS);
        }
        if let Some(expected) = &row.expected {
            check_cap(&mut hard, label, "expected", expected, MAX_EXPECTED_CHARS);
        }
        if let Some(exemption) = &row.exemption {
            check_cap(
                &mut hard,
                label,
                "exemption",
                exemption,
                MAX_EXEMPTION_CHARS,
            );
        }
        if let Some(reason) = &row.reason {
            check_cap(&mut hard, label, "reason", reason, MAX_REASON_CHARS);
        }
        if entry
            .probe
            .as_deref()
            .is_some_and(|probe| probe.trim().is_empty())
        {
            hard.push(format!(
                "row {label}: `probe` is empty: remove `probe` or set it to the exact command that proves the row."
            ));
        }
        if let Some(probe) = &row.probe {
            check_cap(&mut hard, label, "probe", probe, MAX_PROBE_CHARS);
            if is_masked_command(probe) {
                hard.push(format!(
                    "row {label}: `probe` `{}` is masked (its exit code is hidden by a pipe such as `| tail`): run it unmasked so a failure exits non-zero, or add `set -o pipefail;` before it.",
                    truncate_chars(probe, 160)
                ));
            } else if is_print_only_probe(probe) {
                hard.push(format!(
                    "row {label}: `probe` `{}` only prints and proves nothing: replace it with an asserting command that exits non-zero when the behaviour is wrong (e.g. the test runner for this row).",
                    truncate_chars(probe, 160)
                ));
            }
        }
        match row.status {
            TodoStatus::Completed => {
                let mut missing: Vec<&str> = Vec::new();
                if row.probe.is_none() {
                    missing.push("`probe`");
                }
                if row.expected.is_none() {
                    missing.push("`expected`");
                }
                if !missing.is_empty() {
                    hard.push(format!(
                        "row {label} is `completed` but has no {}: set `probe` to the exact command that proves the row and `expected` to the exact observable result derived from the spec, run the probe green and unmasked, then mark it completed (or set the status back to `in_progress`).",
                        missing.join(" and ")
                    ));
                }
            }
            TodoStatus::Blocked if row.reason.is_none() => {
                hard.push(format!(
                    "row {label} is `blocked` but has no `reason`: set `reason` to one line saying what blocks it (max {MAX_REASON_CHARS} chars), or set the status to `pending` if it is not blocked."
                ));
            }
            _ => {}
        }
    }

    // Id trùng sau chuẩn hoá (gồm id được cấp tự động) chặn cứng một lần mỗi id.
    let mut seen_ids: Vec<&str> = Vec::new();
    let mut reported_ids: Vec<&str> = Vec::new();
    for row in &rows {
        if seen_ids.contains(&row.id.as_str()) && !reported_ids.contains(&row.id.as_str()) {
            reported_ids.push(row.id.as_str());
            hard.push(format!(
                "duplicate `id` `{}`: give every row a unique stable id (e.g. R1, R2, ...) and reuse the same id when you update that row.",
                row.id
            ));
        }
        seen_ids.push(row.id.as_str());
    }

    // Soft: vi phạm theo kind (kind_is_invalid đã có từ P4.1).
    let anchors = task.map_or_else(Vec::new, spec_anchors);
    for row in &rows {
        if kind_is_invalid(row, task, &anchors)
            && let Some(kind) = row.kind
        {
            soft.push(kind_fix(&row.id, kind));
        }
    }

    // Soft: kind mà đề bài ngụ ý nhưng chưa có hàng (cancelled không tính).
    let present_kinds: BTreeSet<RowKind> = rows
        .iter()
        .filter(|row| row.status != TodoStatus::Cancelled)
        .filter_map(|row| row.kind)
        .collect();
    let missing_kinds: Vec<RowKind> = required_kinds(task.unwrap_or(""))
        .into_iter()
        .filter(|kind| !present_kinds.contains(kind))
        .collect();
    for kind in &missing_kinds {
        soft.push(format!(
            "missing kind `{}` implied by the task: add a row with `kind: \"{}\"` carrying its own `probe` and `expected`.",
            kind.label(),
            kind.label()
        ));
    }

    // Soft: probe trùng giữa các hàng.
    let mut probe_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for row in &rows {
        if let Some(probe) = row.probe.as_deref() {
            *probe_counts.entry(probe).or_default() += 1;
        }
    }
    let mut duplicate_probes: Vec<String> = Vec::new();
    for row in &rows {
        if let Some(probe) = row.probe.as_deref()
            && probe_counts[probe] > 1
            && !duplicate_probes.iter().any(|seen| seen == probe)
        {
            duplicate_probes.push(probe.to_string());
            let rows_with_probe: Vec<&str> = rows
                .iter()
                .filter(|candidate| candidate.probe.as_deref() == Some(probe))
                .map(|candidate| candidate.id.as_str())
                .collect();
            soft.push(format!(
                "duplicate `probe` `{}` on rows {}: give each row its own asserting probe, or merge the rows.",
                truncate_chars(probe, 160),
                rows_with_probe.join(", ")
            ));
        }
    }

    // Soft + tổng kết từ ledger: hàng completed chưa covered / chưa từng đỏ.
    let mut covered = 0usize;
    let mut never_red_rows: Vec<String> = Vec::new();
    for row in &rows {
        if row.status != TodoStatus::Completed {
            continue;
        }
        let probe_display = row
            .probe
            .as_deref()
            .map(|probe| truncate_chars(probe, 160))
            .unwrap_or_else(|| "<no probe>".to_string());
        if covered_after(row, ledger, last_edit_seq) {
            covered += 1;
        } else {
            soft.push(format!(
                "row {} is `completed` but uncovered: no green unmasked run of `{probe_display}` after the last edit. Run `{probe_display}` now and read its exit code, or set the status back to `in_progress`.",
                row.id
            ));
        }
        let evidence = row_evidence(row, ledger);
        if evidence.red_seq.is_none() && row.exemption.is_none() {
            never_red_rows.push(row.id.clone());
            soft.push(format!(
                "row {} has never been seen to fail (never-red): run `{probe_display}` against the original behaviour first, split or strengthen the probe, or add an `exemption` explaining why a red run is impossible.",
                row.id
            ));
        }
    }

    RowValidation {
        hard,
        soft,
        covered,
        open_rows,
        never_red_rows,
        missing_kinds,
        duplicate_probes,
    }
}

/// Các segment lệnh tách tại `&&`, `;` và xuống dòng không nằm trong nháy;
/// mỗi segment được gộp khoảng trắng ngoài nháy về một dấu cách.
fn split_command_segments(command: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let (mut single, mut double, mut escaped) = (false, false, false);
    let chars: Vec<char> = command.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if escaped {
            current.push(c);
            escaped = false;
        } else if c == '\\' && !single {
            current.push(c);
            escaped = true;
        } else if c == '\'' && !double {
            single = !single;
            current.push(c);
        } else if c == '"' && !single {
            double = !double;
            current.push(c);
        } else if !single && !double && c == '&' && chars.get(i + 1) == Some(&'&') {
            segments.push(std::mem::take(&mut current));
            i += 1;
        } else if !single && !double && (c == ';' || c == '\n') {
            segments.push(std::mem::take(&mut current));
        } else {
            current.push(c);
        }
        i += 1;
    }
    segments.push(current);
    segments
        .into_iter()
        .map(|segment| normalize_segment(&segment))
        .filter(|segment| !segment.is_empty())
        .collect()
}

fn normalize_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    let (mut single, mut double, mut escaped, mut pending_space) = (false, false, false, false);
    for c in segment.chars() {
        if escaped {
            out.push(c);
            escaped = false;
        } else if c == '\\' && !single {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(c);
            escaped = true;
        } else if c == '\'' && !double {
            single = !single;
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(c);
        } else if c == '"' && !single {
            double = !double;
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(c);
        } else if !single && !double && c.is_whitespace() {
            pending_space = true;
        } else {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(c);
        }
    }
    out
}

/// Lệnh đã chạy có khớp probe của hàng không: mọi segment của probe phải
/// xuất hiện (theo thứ tự) nguyên vẹn thành một segment của lệnh đã chạy.
/// Khớp cả segment chứ không phải substring, nên `pytest x.py.bak` không
/// khớp probe `pytest x.py`, và `&&`/`;` trong nháy không tách segment.
#[must_use]
pub fn command_matches_probe(executed: &str, probe: &str) -> bool {
    let probe_segments = split_command_segments(probe);
    if probe_segments.is_empty() {
        return false;
    }
    let mut matched = 0;
    for segment in split_command_segments(executed) {
        if matched < probe_segments.len() && segment == probe_segments[matched] {
            matched += 1;
        }
    }
    matched == probe_segments.len()
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| haystack.contains(needle))
}

/// Kind mà đề bài ngụ ý (A4 §3.4): cue không phân biệt hoa thường theo
/// substring; luôn có `Spec` và `Regression`. Thứ tự trả về là thứ tự enum.
#[must_use]
pub fn required_kinds(task: &str) -> Vec<RowKind> {
    let text = task.to_ascii_lowercase();
    let required = |cues: &[&str]| contains_any(&text, cues);
    let wanted: [(RowKind, bool); 10] = [
        (RowKind::Spec, true),
        (
            RowKind::Falsy,
            required(&[
                "default",
                "option",
                "config",
                "precedence",
                "override",
                "falsy",
                "zero",
                "false",
                "empty",
                "null",
                "optional",
            ]),
        ),
        (
            RowKind::Whitespace,
            required(&[
                "space",
                "tab",
                "whitespace",
                "header",
                "continuation",
                "trim",
            ]),
        ),
        (
            RowKind::Namespace,
            required(&["repr", "eval", "namespace", "serializ", "json", "format"]),
        ),
        (
            RowKind::Error,
            required(&[
                "error",
                "exception",
                "raise",
                "panic",
                "throw",
                "invalid",
                "reject",
            ]),
        ),
        (
            RowKind::Api,
            required(&[
                "constructor",
                "export",
                "api",
                "method",
                "function",
                "endpoint",
                "signature",
                "interface",
                "provides",
            ]),
        ),
        (
            RowKind::Entry,
            required(&[
                "entry point",
                "transport",
                "caller",
                "loader",
                "import",
                "hook",
                "plugin",
            ]),
        ),
        (
            RowKind::Unsupported,
            required(&[
                "unsupported",
                "not supported",
                "only",
                "must not",
                "must keep",
                "remain",
                "unchanged",
                "no-op",
            ]),
        ),
        (
            RowKind::Interaction,
            required(&[
                "nested",
                "precedence",
                "inherit",
                "recursive",
                "union",
                "anyof",
                "multiple",
                "interaction",
            ]),
        ),
        (RowKind::Regression, true),
    ];
    ALL_KINDS
        .into_iter()
        .filter(|kind| {
            wanted
                .iter()
                .any(|(wanted_kind, on)| wanted_kind == kind && *on)
        })
        .collect()
}

const COMMON_ANCHOR_WORDS: &[&str] = &[
    "the", "and", "for", "with", "when", "then", "must", "should", "will", "from", "this", "that",
    "each", "other", "before", "after", "during", "without", "through", "against", "between",
    "into", "over", "under", "while", "which", "whose", "have", "has", "had", "are", "was", "were",
    "been", "being", "does", "did", "done", "can", "could", "may", "might", "shall", "would",
    "also", "only", "more", "most", "same", "such", "than", "then", "there", "these", "those",
    "them", "they", "your", "what", "any", "all", "not", "but", "per", "via", "use", "used",
    "using", "make", "makes", "made", "keep", "keeps", "give", "given", "take", "takes",
];

fn anchor_qualifies(token: &str) -> bool {
    if !token.chars().any(|c| c.is_alphabetic()) {
        return false;
    }
    if COMMON_ANCHOR_WORDS.contains(&token.to_ascii_lowercase().as_str()) {
        return false;
    }
    let interior_upper = token
        .chars()
        .enumerate()
        .any(|(index, c)| index > 0 && c.is_uppercase());
    token.contains('_')
        || token.contains('.')
        || token.contains("::")
        || interior_upper
        || token.chars().count() >= 6
}

/// Neo định danh trong đề bài (A4 §3.4): span trong backtick luôn tính là
/// neo; token trần tính khi chứa `_`, `.`, `::`, chữ hoa nội bộ hoặc dài
/// ≥ 6 ký tự. Khử trùng, giữ thứ tự xuất hiện, tối đa 32 neo.
#[must_use]
pub fn spec_anchors(task: &str) -> Vec<String> {
    const MAX_ANCHORS: usize = 32;
    let chars: Vec<char> = task.chars().collect();
    let mut anchors: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut push = |token: String, out: &mut Vec<String>| {
        if out.len() < MAX_ANCHORS && seen.insert(token.clone()) {
            out.push(token);
        }
    };
    let mut i = 0;
    while i < chars.len() && anchors.len() < MAX_ANCHORS {
        if chars[i] == '`' {
            match (i + 1..chars.len()).find(|&j| chars[j] == '`') {
                Some(end) => {
                    let span: String = chars[i + 1..end]
                        .iter()
                        .collect::<String>()
                        .trim()
                        .to_string();
                    if !span.is_empty() && span.chars().count() <= 120 {
                        push(span, &mut anchors);
                    }
                    i = end + 1;
                }
                None => i += 1,
            }
        } else if chars[i].is_alphanumeric() || matches!(chars[i], '_' | '.' | '$' | ':') {
            let start = i;
            while i < chars.len()
                && (chars[i].is_alphanumeric() || matches!(chars[i], '_' | '.' | '$' | ':'))
            {
                i += 1;
            }
            let token: String = chars[start..i]
                .iter()
                .collect::<String>()
                .trim_matches(|c| matches!(c, '.' | ':' | '$' | '_'))
                .to_string();
            if anchor_qualifies(&token) {
                push(token, &mut anchors);
            }
        } else {
            i += 1;
        }
    }
    anchors
}

/// Mục ledger là lần chạy `run_probe` trên cây gốc (pristine).
fn is_pristine(entry: &VerificationEntry) -> bool {
    matches!(
        entry.source,
        VerificationSource::RunProbe {
            phase: crate::verification::ProbePhase::Pristine
        }
    )
}

/// Bằng chứng của một hàng suy từ ledger: lần chạy khớp probe được đếm vào
/// `runs`/`last_*` kể cả khi masked, nhưng masked không bao giờ là đỏ hay
/// xanh. `red_seq` là lần đỏ đầu tiên; `green_seq` là lần xanh gần nhất.
#[must_use]
pub fn row_evidence(row: &ChecklistRow, entries: &[VerificationEntry]) -> RowEvidence {
    let mut evidence = RowEvidence::default();
    let Some(probe) = row
        .probe
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
    else {
        return evidence;
    };
    for entry in entries {
        if !command_matches_probe(&entry.command, probe) {
            continue;
        }
        if !evidence.sources.contains(&entry.source) {
            evidence.sources.push(entry.source);
        }
        if is_pristine(entry) {
            // Cây gốc chỉ chứng minh probe bắt được lỗi (đỏ trước khi sửa);
            // nó không bao giờ là lần chạy xanh/mới nhất của cây hiện tại.
            if !entry.masked && entry.exit_code.is_some_and(|code| code != 0) {
                evidence.red_seq =
                    Some(evidence.red_seq.map_or(entry.seq, |seq| seq.min(entry.seq)));
            }
            continue;
        }
        evidence.runs += 1;
        evidence.last_seq = Some(entry.seq);
        evidence.last_exit = entry.exit_code;
        evidence.last_masked = entry.masked;
        if !entry.masked {
            match entry.exit_code {
                Some(0) => evidence.green_seq = Some(entry.seq),
                Some(_) if evidence.red_seq.is_none() => {
                    evidence.red_seq = Some(entry.seq);
                }
                Some(_) => {}
                None => {}
            }
        }
    }
    evidence
}

/// Lần chạy quyết định (không masked) khớp probe gần nhất có xanh và nằm
/// sau `after_seq` không: định nghĩa "covered" của hàng (M4 CT-4).
pub(crate) fn covered_after(
    row: &ChecklistRow,
    entries: &[VerificationEntry],
    after_seq: Option<u64>,
) -> bool {
    let Some(probe) = row
        .probe
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
    else {
        return false;
    };
    let threshold = after_seq.unwrap_or(0);
    let mut last_decisive_green: Option<bool> = None;
    let mut last_decisive_seq = 0;
    for entry in entries {
        if entry.masked || is_pristine(entry) || !command_matches_probe(&entry.command, probe) {
            continue;
        }
        match entry.exit_code {
            Some(0) => {
                last_decisive_green = Some(true);
                last_decisive_seq = entry.seq;
            }
            Some(_) => {
                last_decisive_green = Some(false);
                last_decisive_seq = entry.seq;
            }
            None => {}
        }
    }
    last_decisive_green == Some(true) && last_decisive_seq > threshold
}

fn row_text_lower(row: &ChecklistRow) -> String {
    format!(
        "{} {} {}",
        row.text,
        row.expected.as_deref().unwrap_or(""),
        row.spec_ref.as_deref().unwrap_or("")
    )
    .to_ascii_lowercase()
}

/// Vi phạm theo kind (soft report): hàng có `kind` mà nội dung không đáp
/// ứng rule của kind đó thì là invalid. Cancelled được miễn; các rule cần
/// đề bài bị bỏ qua khi không có task text.
fn kind_is_invalid(row: &ChecklistRow, task: Option<&str>, anchors: &[String]) -> bool {
    if row.status == TodoStatus::Cancelled {
        return false;
    }
    let Some(kind) = row.kind else {
        return false;
    };
    let combined = row_text_lower(row);
    let probe = row
        .probe
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty());
    match kind {
        RowKind::Spec => match (row.spec_ref.as_deref(), task) {
            (None, _) => true,
            (Some(spec_ref), Some(task_text)) => !task_text.contains(spec_ref),
            (Some(_), None) => false,
        },
        RowKind::Api | RowKind::Entry => match probe {
            None => true,
            Some(probe_text) => {
                task.is_some()
                    && !anchors.is_empty()
                    && !anchors.iter().any(|anchor| probe_text.contains(anchor))
            }
        },
        RowKind::Unsupported => {
            let expected = row.expected.as_deref().unwrap_or("").to_ascii_lowercase();
            !contains_any(
                &expected,
                &[
                    "raise",
                    "error",
                    "panic",
                    "unchanged",
                    "must not",
                    "must-not",
                    "must keep",
                    "no-op",
                ],
            )
        }
        RowKind::Error => {
            let expected = row.expected.as_deref().unwrap_or("");
            let lower = expected.to_ascii_lowercase();
            let names_error_type = expected
                .split(|c: char| !c.is_alphanumeric())
                .any(|token| token.ends_with("Error") || token.ends_with("Exception"));
            !names_error_type
                && !contains_any(
                    &lower,
                    &[
                        "error",
                        "exception",
                        "raise",
                        "panic",
                        "throw",
                        "invalid",
                        "reject",
                    ],
                )
        }
        RowKind::Falsy => {
            !contains_any(
                &combined,
                &[
                    "0", "false", "empty", "null", "none", "absent", "zero", "default",
                ],
            ) && !combined.contains("\"\"")
        }
        RowKind::Whitespace => {
            !contains_any(
                &combined,
                &[
                    "space",
                    "tab",
                    "whitespace",
                    "header",
                    "continuation",
                    "trim",
                    "crlf",
                    "obs-fold",
                    "\\t",
                ],
            ) && !combined.contains('\t')
        }
        RowKind::Namespace => !contains_any(&combined, &["eval", "repr", "namespace"]),
        RowKind::Interaction => {
            let haystack = format!(
                "{} {} {}",
                row.text,
                row.spec_ref.as_deref().unwrap_or_default(),
                row.expected.as_deref().unwrap_or_default()
            );
            task.is_some()
                && anchors
                    .iter()
                    .filter(|anchor| haystack.contains(anchor.as_str()))
                    .count()
                    < 2
        }
        RowKind::Regression => match probe {
            None => true,
            Some(probe_text) => !probe_text.to_ascii_lowercase().contains("test"),
        },
    }
}

impl WorkflowState {
    /// Matrix đã có chưa: ít nhất một hàng mang đủ `expected` và `probe`
    /// (định nghĩa pha `Matrix` ở A4 §3.4).
    #[must_use]
    pub fn matrix_ready(&self) -> bool {
        self.rows.iter().any(|row| {
            row.expected
                .as_deref()
                .is_some_and(|v| !v.trim().is_empty())
                && row.probe.as_deref().is_some_and(|v| !v.trim().is_empty())
        })
    }

    /// Pre-edit gate text (M4 P4.3): `Some` khi chưa có matrix hợp lệ.
    #[must_use]
    pub fn edit_gate(&self) -> Option<String> {
        if self.matrix_ready() {
            return None;
        }
        Some(
            "Workflow gate: no spec yet. Before the first production edit, call \
             `spec_write` with at least one row carrying `id` (S1, S2, ...), `spec_ref` \
             (one spec sentence quoted verbatim), `expected` (the exact observable result \
             derived from the spec), `probe` (the exact asserting command) and `kind`. \
             Keep each field short; send later changes as a patch of only the changed \
             rows. Short work steps go in `todo_write`, never expected/probe detail. \
             Scratch files under `/tmp`, `/var/tmp` or `.windagent/` are still writable."
                .to_string(),
        )
    }

    fn sorted_key(prefix: &str, ids: &[String]) -> String {
        let mut sorted: Vec<&str> = ids.iter().map(String::as_str).collect();
        sorted.sort_unstable();
        sorted.dedup();
        format!("{prefix}:{}", sorted.join(","))
    }

    fn row_probe_text(&self, id: &str) -> String {
        self.rows
            .iter()
            .find(|row| row.id == id)
            .and_then(|row| row.probe.as_deref())
            .map(|probe| truncate_chars(probe, 160))
            .unwrap_or_else(|| "<no probe>".to_string())
    }

    /// Các blocker finish gate của workflow (M4 P4.3, thứ tự MASTER: hard
    /// rồi soft; review gate tách riêng ở loop qua `verification`).
    /// `budget_final` hạ cấp xuống chỉ hàng mở (gồm chưa có matrix) và test
    /// hỏng mới (bảng quyết định overlap).
    #[must_use]
    pub fn finish_blocks(&self, budget_final: bool) -> Vec<FinishBlock> {
        let mut blocks: Vec<FinishBlock> = Vec::new();
        if self.rows.is_empty() && self.first_edit_seq.is_some() {
            blocks.push(FinishBlock {
                key: "no-matrix".to_string(),
                text: "No spec: edits exist but no successful `spec_write` rows. Call \
                       `spec_write` covering every spec sentence (each row: id, spec_ref, \
                       expected, probe, kind), run every probe, then finish again."
                    .to_string(),
                hard: true,
            });
        }
        if !self.open_rows.is_empty() {
            let entries: Vec<String> = self
                .open_rows
                .iter()
                .map(|id| {
                    let status = self
                        .rows
                        .iter()
                        .find(|row| &row.id == id)
                        .map_or("pending", |row| row.status.label());
                    format!("{id} ({status})")
                })
                .collect();
            blocks.push(FinishBlock {
                key: Self::sorted_key("open", &self.open_rows),
                text: format!(
                    "Open spec rows: {}. Run each probe green and unmasked, then mark \
                     the row `completed` with `spec_write` (e.g. {{\"update\":[{{\"id\":\"S1\",\"status\":\"completed\"}}]}}), \
                     or `blocked` with a `reason`, or `cancelled`.",
                    entries.join(", ")
                ),
                hard: true,
            });
        }
        if !budget_final {
            if !self.uncovered_rows.is_empty() {
                let entries: Vec<String> = self
                    .uncovered_rows
                    .iter()
                    .map(|id| format!("{} (probe `{}`)", id, self.row_probe_text(id)))
                    .collect();
                blocks.push(FinishBlock {
                    key: Self::sorted_key("uncovered", &self.uncovered_rows),
                    text: format!(
                        "Completed rows with no green probe after the last edit: {}. \
                         Run each probe unmasked after your last edit and read its \
                         exit code, or set the row back to `in_progress`.",
                        entries.join(", ")
                    ),
                    hard: true,
                });
            }
            if !self.duplicate_probes.is_empty() {
                let probes: Vec<String> = self
                    .duplicate_probes
                    .iter()
                    .map(|probe| truncate_chars(probe, 160))
                    .collect();
                blocks.push(FinishBlock {
                    key: Self::sorted_key("duplicate-probes", &self.duplicate_probes),
                    text: format!(
                        "Duplicate probes: {}. Give each row its own asserting probe \
                         (each row must be able to fail on its own), or merge the rows \
                         in `spec_write`.",
                        probes.join(", ")
                    ),
                    hard: true,
                });
            }
        }
        if !self.new_failing_tests.is_empty() {
            blocks.push(FinishBlock {
                key: Self::sorted_key("new-failing", &self.new_failing_tests),
                text: format!(
                    "New failing tests vs the pristine baseline: {}. Fix them, or \
                     list the exact failing command in `known_failures` on submit \
                     with the reason it is pre-existing/out of scope.",
                    self.new_failing_tests.join(", ")
                ),
                hard: true,
            });
        }
        if budget_final {
            return blocks;
        }
        if !self.missing_kinds.is_empty() {
            let labels: Vec<&str> = self.missing_kinds.iter().map(|kind| kind.label()).collect();
            blocks.push(FinishBlock {
                key: format!("missing-kinds:{}", labels.join(",")),
                text: format!(
                    "Missing row kinds implied by the spec: {}. Add a row with that \
                     `kind`, its own `probe` and `expected`, for each missing kind.",
                    labels.join(", ")
                ),
                hard: false,
            });
        }
        if !self.never_red_rows.is_empty() {
            let entries: Vec<String> = self
                .never_red_rows
                .iter()
                .map(|id| format!("{} (probe `{}`)", id, self.row_probe_text(id)))
                .collect();
            blocks.push(FinishBlock {
                key: Self::sorted_key("never-red", &self.never_red_rows),
                text: format!(
                    "Rows never seen to fail: {}. Run the probe against the original \
                     behaviour first (it must go red for the expected reason), split \
                     or strengthen the probe, or add an `exemption` explaining why a \
                     red run is impossible.",
                    entries.join(", ")
                ),
                hard: false,
            });
        }
        if !self.invalid_rows.is_empty() {
            blocks.push(FinishBlock {
                key: Self::sorted_key("invalid", &self.invalid_rows),
                text: format!(
                    "Rows whose kind-specific content is invalid: {}. Fix each row \
                     per its kind rule with `spec_write` (spec_ref quoted verbatim, \
                     probe containing a spec identifier for api/entry, error form in \
                     `expected` for error, falsy/whitespace/eval tokens where the \
                     kind requires them, a test command for regression).",
                    self.invalid_rows.join(", ")
                ),
                hard: false,
            });
        }
        blocks
    }

    /// Note của finish gate từ các blocker (mỗi hàng chưa phủ bị nêu đúng
    /// một lần): header nêu pha, từng blocker một dòng, hành động kế tiếp rõ.
    #[must_use]
    pub fn finish_note(&self, blocks: &[FinishBlock]) -> String {
        let mut note = format!(
            "Workflow gate (autonomous): phase {}. Still blocking:\n",
            self.phase().label()
        );
        for block in blocks {
            note.push_str(&format!("- {}\n", block.text));
        }
        note.push_str(
            "Fix every blocker above, re-run the affected probes unmasked, then \
             finish again. Do not describe a check as passing before it ran.",
        );
        note
    }

    /// Pha hiện tại theo đúng bảng A4 §3.4. Hàng `blocked`/`cancelled` là
    /// hàng đóng cho pha (blocked cần `reason` — chặn cứng thuộc P4.2).
    #[must_use]
    pub fn phase(&self) -> TaskPhase {
        if self.rows.is_empty() {
            return TaskPhase::Orient;
        }
        let matrix_ready = self.rows.iter().any(|row| {
            row.expected
                .as_deref()
                .is_some_and(|v| !v.trim().is_empty())
                && row.probe.as_deref().is_some_and(|v| !v.trim().is_empty())
        });
        if !matrix_ready {
            return TaskPhase::Matrix;
        }
        let has_red = self.evidence.iter().any(|ev| ev.red_seq.is_some());
        let closed_and_covered = self.open_rows.is_empty() && self.uncovered_rows.is_empty();
        if !has_red && !closed_and_covered {
            return TaskPhase::Reproduce;
        }
        if !self.open_rows.is_empty() || !self.uncovered_rows.is_empty() {
            return TaskPhase::Implement;
        }
        if !self.missing_kinds.is_empty()
            || !self.never_red_rows.is_empty()
            || !self.duplicate_probes.is_empty()
            || !self.invalid_rows.is_empty()
        {
            return TaskPhase::Verify;
        }
        if self.review.is_ready_after(self.last_edit_seq) {
            return TaskPhase::Done;
        }
        TaskPhase::Review
    }

    /// Khối `<workflow>` ephemeral cho request (không bao giờ persist),
    /// không vượt [`WORKFLOW_BLOCK_MAX_CHARS`] ký tự.
    #[must_use]
    pub fn render_block(&self) -> String {
        let phase = self.phase();
        let covered = self
            .rows
            .iter()
            .filter(|row| {
                row.status == TodoStatus::Completed && !self.uncovered_rows.contains(&row.id)
            })
            .count();
        let missing = if self.missing_kinds.is_empty() {
            "none".to_string()
        } else {
            self.missing_kinds
                .iter()
                .map(|kind| kind.label())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let mut block = format!(
            "<workflow phase=\"{}\">\nRows: {} total | {} covered | {} open | {} never-red | {} invalid | missing kinds: {}\n",
            phase.label(),
            self.rows.len(),
            covered,
            self.open_rows.len(),
            self.never_red_rows.len(),
            self.invalid_rows.len(),
            missing,
        );
        if !self.open_rows.is_empty() {
            let entries: Vec<String> = self
                .open_rows
                .iter()
                .map(|id| {
                    let status = self
                        .rows
                        .iter()
                        .find(|row| &row.id == id)
                        .map_or("pending", |row| row.status.label());
                    if self.uncovered_rows.contains(id) {
                        format!("{id} ({status}, no green after last edit)")
                    } else {
                        format!("{id} ({status})")
                    }
                })
                .collect();
            block.push_str(&format!("Open: {}\n", entries.join(", ")));
        } else if !self.uncovered_rows.is_empty() {
            block.push_str(&format!("Uncovered: {}\n", self.uncovered_rows.join(", ")));
        }
        block.push_str(&format!("Next: {}\n", self.next_action(phase)));
        block.push_str("Do not mention this block.\n</workflow>");
        cap_block(block)
    }

    fn next_action(&self, phase: TaskPhase) -> String {
        let idle_row = self
            .open_rows
            .iter()
            .chain(self.uncovered_rows.iter())
            .find_map(|id| self.rows.iter().find(|row| &row.id == id));
        let probe_hint = |row: Option<&ChecklistRow>| match row {
            Some(row) => match row
                .probe
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty())
            {
                Some(probe) => format!("run `{}` ({})", truncate_chars(probe, 160), row.id),
                None => format!("add a probe to {} and run it", row.id),
            },
            None => "run the row probes".to_string(),
        };
        match phase {
            TaskPhase::Orient => {
                "call spec_write with rows carrying id, spec_ref, expected, probe and kind (keep todo_write for short work steps)"
                    .to_string()
            }
            TaskPhase::Matrix => {
                "patch expected and probe into every spec row with spec_write, then run each probe red before editing production code"
                    .to_string()
            }
            TaskPhase::Reproduce => format!(
                "{} and confirm it fails for the expected reason before any production edit",
                probe_hint(idle_row),
            ),
            TaskPhase::Implement => format!(
                "{} green and unmasked after the last edit, then re-run the touched-area tests",
                probe_hint(idle_row),
            ),
            TaskPhase::Verify => {
                let mut findings: Vec<String> = Vec::new();
                if !self.missing_kinds.is_empty() {
                    findings.push(format!(
                        "missing kinds: {}",
                        self.missing_kinds
                            .iter()
                            .map(|kind| kind.label())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
                if !self.never_red_rows.is_empty() {
                    findings.push(format!(
                        "never-red rows: {} (split the probe or record an exemption)",
                        self.never_red_rows.join(", ")
                    ));
                }
                if !self.duplicate_probes.is_empty() {
                    findings.push(format!(
                        "duplicate probes: {}",
                        truncate_chars(&self.duplicate_probes.join(", "), 160)
                    ));
                }
                if !self.invalid_rows.is_empty() {
                    findings.push(format!(
                        "invalid rows: {}",
                        self.invalid_rows.join(", ")
                    ));
                }
                format!("fix soft findings: {}", findings.join("; "))
            }
            TaskPhase::Review => {
                "run the read-only review (request_review) now, fix Critical/Important findings, then re-run every probe"
                    .to_string()
            }
            TaskPhase::Done => {
                "finish: submit or reply listing fulfilled rows with their green commands and any not-fulfilled rows"
                    .to_string()
            }
        }
    }
}

fn cap_block(block: String) -> String {
    if block.chars().count() <= WORKFLOW_BLOCK_MAX_CHARS {
        return block;
    }
    let closing = "</workflow>";
    let budget = WORKFLOW_BLOCK_MAX_CHARS - closing.len() - 1;
    let mut out: String = block.chars().take(budget).collect();
    out.push('…');
    out.push_str(closing);
    out
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// Suy [`WorkflowState`] từ items: các hàng cần kiểm chứng ([`verified_rows`]:
/// spec của `spec_write`, hoặc checklist `todo_write` kiểu cũ), join với
/// ledger `run_command` của cả phiên, các lần sửa, test hỏng mới so với
/// baseline trước lần sửa đầu và marker review mới nhất (M4 P4.3).
#[must_use]
pub fn workflow_state(items: &[(u64, Item)], task: Option<&str>) -> WorkflowState {
    let rows = verified_rows(items);
    let entries = session_evidence_entries(items);
    let edits = session_edited_paths(items);
    let first_edit_seq = edits.first().map(|(_, seq)| *seq);
    let last_edit_seq = edits.last().map(|(_, seq)| *seq);

    let evidence: Vec<RowEvidence> = rows.iter().map(|row| row_evidence(row, &entries)).collect();
    let anchors: Vec<String> = task.map_or_else(Vec::new, spec_anchors);

    let mut open_rows = Vec::new();
    let mut uncovered_rows = Vec::new();
    let mut never_red_rows = Vec::new();
    let mut invalid_rows = Vec::new();
    for (row, row_evidence_entry) in rows.iter().zip(&evidence) {
        if matches!(row.status, TodoStatus::Pending | TodoStatus::InProgress) {
            open_rows.push(row.id.clone());
        }
        if row.status == TodoStatus::Completed {
            if !covered_after(row, &entries, last_edit_seq) {
                uncovered_rows.push(row.id.clone());
            }
            if row_evidence_entry.red_seq.is_none()
                && row
                    .exemption
                    .as_deref()
                    .is_none_or(|value| value.trim().is_empty())
            {
                never_red_rows.push(row.id.clone());
            }
        }
        if kind_is_invalid(row, task, &anchors) {
            invalid_rows.push(row.id.clone());
        }
    }

    let mut probe_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for row in &rows {
        if let Some(probe) = row
            .probe
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            *probe_counts.entry(probe).or_default() += 1;
        }
    }
    let mut duplicate_probes: Vec<String> = Vec::new();
    for row in &rows {
        if let Some(probe) = row
            .probe
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            && probe_counts[probe] > 1
            && !duplicate_probes.iter().any(|seen| seen == probe)
        {
            duplicate_probes.push(probe.to_string());
        }
    }

    let present_kinds: BTreeSet<RowKind> = rows
        .iter()
        .filter(|row| row.status != TodoStatus::Cancelled)
        .filter_map(|row| row.kind)
        .collect();
    let missing_kinds: Vec<RowKind> = required_kinds(task.unwrap_or(""))
        .into_iter()
        .filter(|kind| !present_kinds.contains(kind))
        .collect();

    WorkflowState {
        new_failing_tests: {
            // Lần chạy trên cây gốc không phải lỗi mới của cây hiện tại.
            let current: Vec<VerificationEntry> = entries
                .iter()
                .filter(|entry| !is_pristine(entry))
                .cloned()
                .collect();
            new_failing_tests(items, &current, first_edit_seq, last_edit_seq)
        },
        review: review_state_from_items(items, last_edit_seq),
        rows,
        evidence,
        missing_kinds,
        invalid_rows,
        open_rows,
        uncovered_rows,
        never_red_rows,
        duplicate_probes,
        first_edit_seq,
        last_edit_seq,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use windagent_protocol::v3::{ItemId, ToolCallId, TurnId};

    fn turn() -> TurnId {
        TurnId::new("turn-1".to_string())
    }

    fn call(id: &str, tool: &str, args: Value) -> Item {
        Item::AssistantMessage {
            item_id: ItemId::new(format!("item-{id}")),
            turn_id: turn(),
            text: String::new(),
            reasoning: None,
            tool_calls: vec![crate::session::PersistedToolCall {
                tool_call_id: ToolCallId::from(id),
                tool: tool.to_string(),
                arguments: args.to_string(),
            }],
        }
    }

    fn result(id: &str, tool: &str, text: &str, is_error: bool) -> Item {
        Item::ToolResult {
            item_id: ItemId::new(format!("result-{id}")),
            turn_id: turn(),
            tool_call_id: ToolCallId::from(id),
            tool: tool.to_string(),
            text: text.to_string(),
            is_error,
            content_ref: None,
            citations: None,
        }
    }

    fn entry(seq: u64, command: &str, exit_code: i64, masked: bool) -> VerificationEntry {
        VerificationEntry {
            seq,
            command: command.to_string(),
            exit_code: Some(exit_code),
            masked,
            source: VerificationSource::RunCommand,
            artifact: None,
        }
    }

    fn row(id: &str, status: TodoStatus) -> ChecklistRow {
        ChecklistRow {
            id: id.to_string(),
            text: format!("WHEN x THEN y ({id})"),
            status,
            covers: Vec::new(),
            spec_ref: Some("WHEN x THEN y".to_string()),
            expected: Some("y".to_string()),
            probe: Some("cargo test -q probe_case".to_string()),
            kind: Some(RowKind::Regression),
            exemption: None,
            reason: None,
        }
    }

    #[test]
    fn pristine_probe_run_is_red_evidence_only() {
        let probe = "cargo test -q probe_case";
        let row = row("R1", TodoStatus::Completed);
        let pristine = |seq: u64, exit: i64| VerificationEntry {
            source: VerificationSource::RunProbe {
                phase: crate::verification::ProbePhase::Pristine,
            },
            ..entry(seq, probe, exit, false)
        };
        let current = |seq: u64, exit: i64| VerificationEntry {
            source: VerificationSource::RunProbe {
                phase: crate::verification::ProbePhase::Current,
            },
            ..entry(seq, probe, exit, false)
        };
        // RED_THEN_GREEN sau lần sửa cuối (seq 5): hết never-red, covered.
        let entries = vec![pristine(9, 1), current(9, 0)];
        let evidence = row_evidence(&row, &entries);
        assert_eq!(evidence.red_seq, Some(9));
        assert_eq!(evidence.green_seq, Some(9));
        assert_eq!(evidence.runs, 1);
        assert!(covered_after(&row, &entries, Some(5)));
        // Cây gốc xanh không bao giờ làm hàng covered thay cho cây hiện tại.
        let entries = vec![current(9, 1), pristine(10, 0)];
        let evidence = row_evidence(&row, &entries);
        assert_eq!(evidence.green_seq, None);
        assert_eq!(evidence.red_seq, Some(9));
        assert!(!covered_after(&row, &entries, Some(5)));
    }

    #[test]
    fn parses_rows_from_latest_todo_call() {
        let items = vec![
            (
                1,
                call(
                    "old",
                    "todo_write",
                    json!({"items": [{"text": "old row", "status": "pending"}]}),
                ),
            ),
            (
                2,
                call(
                    "new",
                    "todo_write",
                    json!({"items": [
                        {
                            "id": "R7",
                            "text": "WHEN empty config THEN default applies",
                            "status": "in_progress",
                            "spec_ref": "empty config uses the default",
                            "expected": "0",
                            "verify": "pytest -q test_default.py",
                            "kind": "falsy"
                        },
                        {"text": "legacy row", "status": "completed"},
                        {"text": "parked", "status": "blocked", "reason": "waiting on upstream"}
                    ]}),
                ),
            ),
            (3, result("old", "todo_write", "ok", false)),
            (4, result("new", "todo_write", "ok", false)),
        ];
        let state = workflow_state(&items, Some("empty config uses the default"));
        assert_eq!(
            state.rows.len(),
            3,
            "latest todo_write call wins: {state:?}"
        );
        assert_eq!(state.rows[0].id, "R7");
        assert_eq!(state.rows[0].status, TodoStatus::InProgress);
        assert_eq!(
            state.rows[0].probe.as_deref(),
            Some("pytest -q test_default.py"),
            "verify is the legacy alias of probe"
        );
        assert_eq!(state.rows[0].kind, Some(RowKind::Falsy));
        assert_eq!(
            state.rows[1].id, "R2",
            "missing id is synthesised by position"
        );
        assert_eq!(state.rows[2].status, TodoStatus::Blocked);
        assert_eq!(state.rows[2].reason.as_deref(), Some("waiting on upstream"));
        // Malformed newest arguments degrade to no matrix, never panic.
        assert_eq!(parse_checklist("not json"), None);
        assert_eq!(parse_checklist(r#"{"items":[{"status":"pending"}]}"#), None);
        assert_eq!(
            parse_checklist(r#"{"items":[{"text":"x","status":"doing"}]}"#),
            None
        );
    }

    #[test]
    fn command_matching_respects_quotes_and_segments() {
        // Probe is one segment of a longer executed command.
        assert!(command_matches_probe(
            "cd crates/foo && cargo test -q probe_case",
            "cargo test -q probe_case"
        ));
        assert!(command_matches_probe(
            "cargo test -q probe_case; echo done",
            "cargo test -q probe_case"
        ));
        // Segment equality, not substring: a longer target must not match.
        assert!(!command_matches_probe(
            "cargo test -q probe_case_extra",
            "cargo test -q probe_case"
        ));
        // && inside quotes is data, not a separator.
        assert!(command_matches_probe(
            "python3 -c 'raise SystemExit(0 if a && b else 1)' && cargo test -q probe_case",
            "python3 -c 'raise SystemExit(0 if a && b else 1)'"
        ));
        assert!(!command_matches_probe(
            "python3 -c 'x && y'",
            "python3 -c 'x"
        ));
        // Multi-segment probe must appear in order.
        assert!(command_matches_probe(
            "cd foo && cargo test -q probe_case && echo ok",
            "cd foo && cargo test -q probe_case"
        ));
        assert!(!command_matches_probe(
            "cargo test -q probe_case && cd foo",
            "cd foo && cargo test -q probe_case"
        ));
        // Pipe stages stay inside the segment.
        assert!(command_matches_probe(
            "cargo test -q probe_case | tail -5",
            "cargo test -q probe_case | tail -5"
        ));
        assert!(!command_matches_probe(
            "cargo test -q probe_case | tail -5",
            "cargo test -q probe_case"
        ));
        assert!(!command_matches_probe("cargo test", ""));
    }

    #[test]
    fn masked_run_is_never_green_nor_red() {
        let probe_row = row("R1", TodoStatus::Completed);
        let masked_only = vec![
            entry(1, "cargo test -q probe_case | tail -5", 0, true),
            entry(2, "cargo test -q probe_case | tail -5", 1, true),
        ];
        // Register the masked pipeline itself as the probe, as a model would.
        let mut masked_row = probe_row.clone();
        masked_row.probe = Some("cargo test -q probe_case | tail -5".to_string());
        let evidence = row_evidence(&masked_row, &masked_only);
        assert_eq!(evidence.runs, 2);
        assert_eq!(evidence.red_seq, None, "masked failure is not red");
        assert_eq!(evidence.green_seq, None, "masked exit 0 is not green");
        assert!(evidence.last_masked);
        assert!(!covered_after(&masked_row, &masked_only, None));

        let mut entries = masked_only.clone();
        entries.push(entry(3, "cargo test -q probe_case | tail -5", 1, false));
        entries.push(entry(4, "cargo test -q probe_case | tail -5", 0, false));
        let evidence = row_evidence(&masked_row, &entries);
        assert_eq!(evidence.red_seq, Some(3));
        assert_eq!(evidence.green_seq, Some(4));
        assert!(!evidence.last_masked);
    }

    #[test]
    fn phase_walk_orient_to_done() {
        let mut state = WorkflowState::default();
        assert_eq!(state.phase(), TaskPhase::Orient);

        let mut probe_row = row("R1", TodoStatus::Pending);
        probe_row.expected = None;
        state.rows = vec![probe_row];
        state.evidence = vec![RowEvidence::default()];
        state.open_rows = vec!["R1".to_string()];
        assert_eq!(state.phase(), TaskPhase::Matrix);

        state.rows[0].expected = Some("y".to_string());
        assert_eq!(state.phase(), TaskPhase::Reproduce);

        state.evidence[0].red_seq = Some(5);
        assert_eq!(state.phase(), TaskPhase::Implement);

        state.rows[0].status = TodoStatus::Completed;
        state.open_rows.clear();
        state.evidence[0].green_seq = Some(9);
        state.last_edit_seq = Some(3);
        state.never_red_rows = vec!["R1".to_string()];
        assert_eq!(state.phase(), TaskPhase::Verify);

        state.never_red_rows.clear();
        assert_eq!(state.phase(), TaskPhase::Review);

        state.review = ReviewState::Ready { seq: 10 };
        assert_eq!(state.phase(), TaskPhase::Done);

        // Ready before a later edit is stale and does not finish the walk.
        state.last_edit_seq = Some(11);
        assert_eq!(state.phase(), TaskPhase::Review);
    }

    #[test]
    fn required_kinds_from_task_text() {
        let kinds = required_kinds(
            "An optional config option with a falsy default and a header continuation; \
             invalid values must raise an error from the exported api constructor.",
        );
        for expected in [
            RowKind::Spec,
            RowKind::Falsy,
            RowKind::Whitespace,
            RowKind::Error,
            RowKind::Api,
            RowKind::Regression,
        ] {
            assert!(
                kinds.contains(&expected),
                "missing {expected:?} in {kinds:?}"
            );
        }
        assert_eq!(required_kinds(""), vec![RowKind::Spec, RowKind::Regression]);
        // precedence implies both falsy/default and interaction cells.
        let precedence = required_kinds("option precedence when values inherit");
        assert!(precedence.contains(&RowKind::Falsy), "{precedence:?}");
        assert!(precedence.contains(&RowKind::Interaction), "{precedence:?}");
    }

    #[test]
    fn render_block_is_capped() {
        let mut state = WorkflowState::default();
        state.rows = (1..=MAX_ROWS)
            .map(|n| {
                let mut probe_row = row(&format!("R{n}"), TodoStatus::InProgress);
                probe_row.text = "x".repeat(200);
                probe_row.probe = Some(format!("cargo test -q case_{n}_with_a_long_tail"));
                probe_row
            })
            .collect();
        state.evidence = vec![RowEvidence::default(); MAX_ROWS];
        state.open_rows = state.rows.iter().map(|r| r.id.clone()).collect();
        state.missing_kinds = vec![RowKind::Api, RowKind::Unsupported];
        let block = state.render_block();
        assert!(
            block.chars().count() <= WORKFLOW_BLOCK_MAX_CHARS,
            "block is {} chars",
            block.chars().count()
        );
        assert!(
            block.starts_with("<workflow phase=\"reproduce\">"),
            "{block}"
        );
        assert!(block.ends_with("</workflow>"), "{block}");
        assert!(block.contains("missing kinds: api, unsupported"), "{block}");
    }

    #[test]
    fn spec_anchors_pick_identifiers_and_backticks() {
        let anchors = spec_anchors(
            "When `HttpApiEndpoint.sse` is called with the primary config the handler \
             must keep raising for unsupported transports and must not invent a method.",
        );
        assert!(
            anchors.contains(&"HttpApiEndpoint.sse".to_string()),
            "{anchors:?}"
        );
        assert!(anchors.contains(&"primary".to_string()), "{anchors:?}");
        assert!(!anchors.contains(&"the".to_string()), "{anchors:?}");
        assert!(!anchors.contains(&"must".to_string()), "{anchors:?}");
        assert_eq!(
            anchors[0], "HttpApiEndpoint.sse",
            "order of appearance: {anchors:?}"
        );
    }

    #[test]
    fn workflow_state_joins_rows_to_ledger_and_edits() {
        let task = "cargo test passes after the fix";
        let items = vec![
            (
                1,
                call(
                    "todo",
                    "todo_write",
                    json!({"items": [{
                        "id": "R1",
                        "text": "WHEN the fix lands THEN cargo test passes",
                        "status": "completed",
                        "spec_ref": "cargo test passes",
                        "expected": "exit 0",
                        "probe": "cargo test",
                        "kind": "regression"
                    }]}),
                ),
            ),
            (2, result("todo", "todo_write", "ok", false)),
            (
                3,
                call(
                    "edit1",
                    "edit",
                    json!({"path": "src/a.rs", "old": "a", "new": "b"}),
                ),
            ),
            (4, result("edit1", "edit", "ok", false)),
            (
                5,
                call("run1", "run_command", json!({"command": "cargo test"})),
            ),
            (
                6,
                result("run1", "run_command", "exit code: 1\nfailures", false),
            ),
            (
                7,
                call("run2", "run_command", json!({"command": "cargo test"})),
            ),
            (8, result("run2", "run_command", "exit code: 0\nok", false)),
        ];
        let state = workflow_state(&items, Some(task));
        assert_eq!(state.rows.len(), 1);
        assert_eq!(state.evidence[0].red_seq, Some(6));
        assert_eq!(state.evidence[0].green_seq, Some(8));
        assert_eq!(state.first_edit_seq, Some(4));
        assert!(state.uncovered_rows.is_empty(), "{state:?}");
        assert!(state.never_red_rows.is_empty(), "{state:?}");

        // An edit after the green run uncovers the completed row again.
        let mut items = items;
        items.push((
            9,
            call(
                "edit2",
                "edit",
                json!({"path": "src/a.rs", "old": "b", "new": "c"}),
            ),
        ));
        items.push((10, result("edit2", "edit", "ok", false)));
        let state = workflow_state(&items, Some(task));
        assert_eq!(state.uncovered_rows, vec!["R1".to_string()]);
        assert_eq!(state.phase(), TaskPhase::Implement);
    }

    // --- M4 P4.3: edit gate, finish blocks, failed-test parsing ----------

    #[test]
    fn latest_successful_todo_ignores_error_result() {
        let items = vec![
            (
                1,
                call(
                    "good",
                    "todo_write",
                    json!({"items": [{"id": "R1", "text": "good row", "status": "pending", "kind": "spec"}]}),
                ),
            ),
            (2, result("good", "todo_write", "ok", false)),
            (
                3,
                call(
                    "bad",
                    "todo_write",
                    json!({"items": [{"id": "R9", "text": "rejected row", "status": "pending", "kind": "spec"}]}),
                ),
            ),
            (4, result("bad", "todo_write", "rejected", true)),
        ];
        let state = workflow_state(&items, Some("good row"));
        assert_eq!(state.rows.len(), 1);
        assert_eq!(state.rows[0].id, "R1", "errored todo_write must not count");
    }

    #[test]
    fn edit_gate_blocks_until_matrix_ready() {
        let mut state = WorkflowState::default();
        let gate = state.edit_gate().expect("no rows blocks edits");
        assert!(gate.contains("spec_write"), "{gate}");
        assert!(gate.contains("no spec"), "{gate}");
        state.rows = vec![row("R1", TodoStatus::Pending)];
        state.rows[0].probe = None;
        assert!(
            state.edit_gate().is_some(),
            "row without probe is no matrix"
        );
        state.rows[0].probe = Some("cargo test".to_string());
        assert_eq!(state.edit_gate(), None);
        // Phân loại production edit: scratch/.windagent/write_plan luôn được.
        assert!(is_production_edit(
            "write_file",
            &json!({"path": "src/a.rs"})
        ));
        assert!(!is_production_edit(
            "write_file",
            &json!({"path": ".windagent/probe.py"})
        ));
        assert!(!is_production_edit(
            "write_file",
            &json!({"path": "/tmp/probe.py"})
        ));
        assert!(!is_production_edit(
            "write_file",
            &json!({"path": "/var/tmp/probe.py"})
        ));
        assert!(!is_production_edit("write_plan", &json!({"body": "x"})));
        assert!(is_production_edit(
            "apply_patch",
            &json!({"patch": "*** Update File: src/a.rs\n@@\n-x\n+y\n"})
        ));
    }

    #[test]
    fn gate_note_names_uncovered_rows_once() {
        let state = WorkflowState {
            rows: vec![
                row("R1", TodoStatus::Completed),
                row("R2", TodoStatus::Completed),
                row("R3", TodoStatus::Pending),
            ],
            uncovered_rows: vec!["R1".to_string(), "R2".to_string()],
            open_rows: vec!["R3".to_string()],
            ..WorkflowState::default()
        };
        let blocks = state.finish_blocks(false);
        let note = state.finish_note(&blocks);
        assert_eq!(note.matches("R1 (probe").count(), 1, "{note}");
        assert_eq!(note.matches("R2 (probe").count(), 1, "{note}");
        // Hard trước soft; budget-final chỉ giữ hàng mở + test hỏng mới.
        assert!(blocks[0].hard);
        let downgraded = state.finish_blocks(true);
        assert!(
            downgraded
                .iter()
                .all(|block| block.key.starts_with("open:")),
            "{downgraded:?}"
        );
    }

    #[test]
    fn parse_failed_tests_covers_five_runners() {
        let text = "FAILED tests/test_x.py::test_a - AssertionError\n\
                    ERROR tests/test_x.py::test_b\n\
                    --- FAIL: TestThing (0.00s)\n\
                    test pkg::case ... FAILED\n\
                    FAIL src/widget.spec.ts\n\
                    ✕ renders the default theme (12 ms)\n\
                    3 failed, 1 passed in 0.2s";
        let names = parse_failed_tests(text);
        assert!(
            names.contains(&"tests/test_x.py::test_a".to_string()),
            "{names:?}"
        );
        assert!(
            names.contains(&"tests/test_x.py::test_b".to_string()),
            "{names:?}"
        );
        assert!(names.contains(&"TestThing".to_string()), "{names:?}");
        assert!(names.contains(&"pkg::case".to_string()), "{names:?}");
        assert!(
            names.contains(&"src/widget.spec.ts".to_string()),
            "{names:?}"
        );
        assert!(
            names.contains(&"renders the default theme".to_string()),
            "{names:?}"
        );
        assert_eq!(parse_failed_tests("all green"), Vec::<String>::new());
    }

    #[test]
    fn new_failing_test_is_baseline_subtracted() {
        let task = "cargo test passes after the fix";
        let mut items = vec![
            (
                1,
                call(
                    "base",
                    "run_command",
                    json!({"command": "cargo test --lib"}),
                ),
            ),
            (
                2,
                result(
                    "base",
                    "run_command",
                    "exit code: 1\ntest old::case ... FAILED",
                    false,
                ),
            ),
            (
                3,
                call(
                    "edit1",
                    "edit",
                    json!({"path": "src/a.rs", "old": "a", "new": "b"}),
                ),
            ),
            (4, result("edit1", "edit", "ok", false)),
            (
                5,
                call(
                    "after",
                    "run_command",
                    json!({"command": "cargo test --lib"}),
                ),
            ),
            (
                6,
                result(
                    "after",
                    "run_command",
                    "exit code: 1\ntest old::case ... FAILED\n\
                     test new::case ... FAILED",
                    false,
                ),
            ),
        ];
        let state = workflow_state(&items, Some(task));
        assert_eq!(state.new_failing_tests, vec!["new::case".to_string()]);
        let blocks = state.finish_blocks(false);
        assert!(
            blocks.iter().any(|block| block.hard
                && block.key.starts_with("new-failing:")
                && block.text.contains("new::case")),
            "{blocks:?}"
        );
        // Chạy lại xanh cùng lệnh thì test mới không còn hỏng.
        items.push((
            7,
            call(
                "green",
                "run_command",
                json!({"command": "cargo test --lib"}),
            ),
        ));
        items.push((8, result("green", "run_command", "exit code: 0\nok", false)));
        assert!(
            workflow_state(&items, Some(task))
                .new_failing_tests
                .is_empty()
        );
    }

    #[test]
    fn review_state_join_maps_marker_classes() {
        let marker = |verdict: &str| {
            format!(
                "REVIEW rev=2 verdict={verdict} findings=0 dropped=0 pre_existing=0 timeout=false"
            )
        };
        let review_items = |text: &str| {
            vec![
                (1, call("edit1", "edit", json!({"path": "src/a.rs"}))),
                (2, result("edit1", "edit", "ok", false)),
                (3, call("rev1", "request_review", json!({}))),
                (4, result("rev1", "request_review", text, false)),
            ]
        };
        // Ready sau lần sửa cuối (seq 4 > 2) là Ready thật.
        assert_eq!(
            review_state_from_items(&review_items(&marker("ready")), Some(2)),
            ReviewState::Ready { seq: 4 }
        );
        // Ready trước lần sửa sau đó là Stale.
        assert_eq!(
            review_state_from_items(&review_items(&marker("ready")), Some(9)),
            ReviewState::Stale { seq: 4 }
        );
        assert_eq!(
            review_state_from_items(&review_items(&marker("fix-first")), Some(2)),
            ReviewState::FixFirst { seq: 4 }
        );
        assert_eq!(
            review_state_from_items(&review_items("no marker here"), Some(2)),
            ReviewState::MissingVerdict { seq: 4 }
        );
        assert_eq!(review_state_from_items(&[], Some(2)), ReviewState::None);
    }
}
