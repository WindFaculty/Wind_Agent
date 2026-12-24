//! spec_write: spec mục tiêu của phiên Autonomous (smoke run VM thật
//! 2026-12-16). Mỗi hàng S1.. là một hành vi cần kiểm chứng (`spec_ref`,
//! `expected`, `probe`, `kind`, `status`); lần gọi chỉ gửi các hàng đổi
//! (thêm mới theo id chưa có, vá từng trường theo id đã có) và `remove`.
//! Trường quá trần bị cắt kèm cảnh báo; hàng có lỗi cứng bị từ chối riêng
//! lẻ, các hàng khác vẫn được áp. Spec dựng lại được từ history qua
//! `workflow::spec_rows` nên không cần lưu trữ mới.

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use windagent_session_api::ToolKind;

use windagent_agent_api::tool::{
    DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, inline_schema_refs, params_schema,
};
use windagent_agent_context::verification::{session_edited_paths, session_evidence_entries};
use windagent_agent_context::window::pinned_task_item;
use windagent_agent_context::workflow::{
    ChecklistRow, RowKind, SpecWriteParams, TodoEntry, TodoStatus, apply_spec_patch, spec_rows,
    validate_rows,
};

pub struct SpecWrite;

// Một hàng spec mới như schema quảng bá: mọi trường kiểm chứng đều bắt buộc
// ngay khi thêm. Phân tích smoke run 2026-12-16: schema xếp trường theo bảng
// chữ cái và để `expected` tuỳ chọn, model mở đầu bằng `id` rồi không bao
// giờ viết `expected`, dồn kết quả và cả suy nghĩ nháp vào `text`. (Comment
// thường, không phải doc: doc của struct sẽ lọt vào schema gửi model.)
#[allow(dead_code)]
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SpecNewRow {
    /// Stable spec row id (S1, S2, ...).
    #[schemars(length(max = 16))]
    id: String,
    /// The task sentence this row checks, quoted verbatim.
    #[schemars(length(max = 200))]
    #[serde(default)]
    spec_ref: Option<String>,
    /// The exact observable result, derived from the spec before running anything.
    #[schemars(length(max = 300))]
    expected: String,
    /// The exact asserting command; it exits non-zero when the behaviour is wrong.
    #[schemars(length(max = 1000))]
    probe: String,
    /// What the row checks: spec, falsy, whitespace, namespace, error, api, entry, unsupported, interaction or regression.
    kind: RowKind,
}

// Bản vá một hàng đã có, theo id: chỉ các trường đổi.
#[allow(dead_code)]
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SpecRowUpdate {
    /// Id of an existing spec row.
    id: String,
    /// pending, in_progress, completed (needs a green probe run after the last edit), blocked (needs reason) or cancelled.
    #[serde(default)]
    status: Option<TodoStatus>,
    /// Corrected exact result (empty string clears it).
    #[schemars(length(max = 300))]
    #[serde(default)]
    expected: Option<String>,
    /// Corrected asserting command.
    #[schemars(length(max = 1000))]
    #[serde(default)]
    probe: Option<String>,
    #[schemars(length(max = 200))]
    #[serde(default)]
    spec_ref: Option<String>,
    /// Corrected row kind.
    #[serde(default)]
    kind: Option<RowKind>,
    /// Required when the status is blocked.
    #[schemars(length(max = 200))]
    #[serde(default)]
    reason: Option<String>,
    /// Only when a failing probe is impossible: why, in one line.
    #[schemars(length(max = 200))]
    #[serde(default)]
    exemption: Option<String>,
}

// Schema quảng bá của `spec_write` (parse vẫn dùng `SpecWriteParams`
// khoan dung hơn, nhận cả `text` của lời gọi cũ).
#[allow(dead_code)]
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SpecWriteSchema {
    /// New rows, each complete.
    #[serde(default)]
    rows: Vec<SpecNewRow>,
    /// Patches of existing rows by id, only the fields that change.
    #[serde(default)]
    update: Vec<SpecRowUpdate>,
    /// Ids of rows to delete.
    #[serde(default)]
    remove: Vec<String>,
}

fn row_entry(row: &ChecklistRow) -> TodoEntry {
    TodoEntry {
        text: row.text.clone(),
        status: row.status,
        id: Some(row.id.clone()),
        spec_ref: row.spec_ref.clone(),
        expected: row.expected.clone(),
        probe: row.probe.clone(),
        kind: row.kind,
        exemption: row.exemption.clone(),
        reason: row.reason.clone(),
    }
}

impl Tool for SpecWrite {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "spec_write".to_string(),
            description: "Write the target spec: the behaviours this task must deliver, each one verifiable. `rows` adds new rows; each new row needs, in this order, `id` (S1, S2, ...), `spec_ref` (one task sentence quoted verbatim, max 200 chars; omit only for regression rows), `expected` (the exact observable result derived from the spec before you run anything, max 300), `probe` (the exact asserting command that exits non-zero when the behaviour is wrong; never masked by `| tail`, never print-only) and `kind` (spec | falsy | whitespace | namespace | error | api | entry | unsupported | interaction | regression). A new row without `expected` or `probe` is rejected. `update` patches existing rows by id with only the fields that change, e.g. {\"update\":[{\"id\":\"S1\",\"status\":\"completed\"}]} (status pending | in_progress | completed | blocked | cancelled; completed needs a green run of the probe after the last edit; blocked needs `reason`; an empty string clears a field). `remove` deletes rows by id. Rows hold no free text: keep notes and reasoning out of them. Resending rows that did not change is refused. Evidence comes from run results, never from you. Short work steps belong in todo_write.".to_string(),
            parameters: inline_schema_refs(params_schema::<SpecWriteSchema>()),
            kind: ToolKind::Other,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let patch: SpecWriteParams = match serde_json::from_value(args) {
                Ok(patch) => patch,
                Err(error) => {
                    return ToolOutcome::error(format!(
                        "Invalid parameters: {error}. Send {{\"rows\": [{{\"id\": \"S1\", \"spec_ref\": ..., \"expected\": ..., \"probe\": ..., \"kind\": ...}}], \"update\": [{{\"id\": \"S2\", \"status\": \"completed\"}}], \"remove\": [\"S9\"]}}."
                    ));
                }
            };
            if patch.rows.is_empty() && patch.update.is_empty() && patch.remove.is_empty() {
                return ToolOutcome::error(
                    "spec_write got no `rows`, `update` or `remove`: send the rows to add or the fields to change.",
                );
            }
            let items = ctx.session.items().unwrap_or_default();
            let mut rows = spec_rows(&items).unwrap_or_default();
            let before = rows.clone();
            let report = apply_spec_patch(&mut rows, &patch);
            if !report.changed_nothing() && report.removed.is_empty() && rows == before {
                return ToolOutcome::error(format!(
                    "spec_write changed nothing: rows {} already hold exactly these values (over-long fields are cut to the same text). Do not resend the spec; use `update` with only the fields that change.",
                    report.applied.join(", ")
                ));
            }
            if report.changed_nothing() {
                let mut text = String::from(
                    "spec_write changed nothing. Fix these and send the rows again:\n",
                );
                for problem in &report.rejected {
                    text.push_str(&format!("- {problem}\n"));
                }
                return ToolOutcome::error(text.trim_end());
            }

            let task = pinned_task_item(&items).map(|(_, text)| text);
            let ledger = session_evidence_entries(&items);
            let last_edit_seq = session_edited_paths(&items).last().map(|(_, seq)| *seq);
            let entries: Vec<TodoEntry> = rows.iter().map(row_entry).collect();
            let validation = validate_rows(&entries, task.as_deref(), &ledger, last_edit_seq);

            let mut text = format!("Spec updated: {} rows.", rows.len());
            if !report.applied.is_empty() {
                text.push_str(&format!(" Applied {}.", report.applied.join(", ")));
            }
            if !report.removed.is_empty() {
                text.push_str(&format!(" Removed {}.", report.removed.join(", ")));
            }
            let open: Vec<&str> = validation.open_rows.iter().map(String::as_str).collect();
            text.push_str(&format!(
                "\nWorkflow: {}/{} covered; open {}",
                validation.covered,
                rows.len(),
                if open.is_empty() {
                    "none".to_string()
                } else {
                    open.join(", ")
                }
            ));
            for problem in &report.rejected {
                text.push_str(&format!("\n- rejected (not applied): {problem}"));
            }
            if !report.truncated.is_empty() {
                text.push_str(&format!(
                    "\n- shortened: {}. Keep one behaviour per row; the result goes in `expected`, the command in `probe`.",
                    report.truncated.join("; ")
                ));
            }
            for finding in &validation.soft {
                text.push_str("\n- ");
                text.push_str(finding);
            }
            ToolOutcome::ok(text)
        })
    }
}
