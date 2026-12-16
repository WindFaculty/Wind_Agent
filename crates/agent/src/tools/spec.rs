//! spec_write: spec mục tiêu của phiên Autonomous (smoke run VM thật
//! 2026-12-16). Mỗi hàng S1.. là một hành vi cần kiểm chứng (`spec_ref`,
//! `expected`, `probe`, `kind`, `status`); lần gọi chỉ gửi các hàng đổi
//! (thêm mới theo id chưa có, vá từng trường theo id đã có) và `remove`.
//! Trường quá trần bị cắt kèm cảnh báo; hàng có lỗi cứng bị từ chối riêng
//! lẻ, các hàng khác vẫn được áp. Spec dựng lại được từ history qua
//! `workflow::spec_rows` nên không cần lưu trữ mới.

use futures_util::future::BoxFuture;
use serde_json::Value;
use windagent_protocol::v3::ToolKind;

use crate::tools::todo::task_text;
use crate::tools::{DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, params_schema};
use crate::verification::{session_edited_paths, session_evidence_entries};
use crate::workflow::{
    ChecklistRow, SpecWriteParams, TodoEntry, apply_spec_patch, spec_rows, validate_rows,
};

pub struct SpecWrite;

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
            description: "Write the target spec: the behaviours this task must deliver, each one verifiable. Send only rows that change: a new `id` adds a row, an existing `id` patches just the fields you send (an empty string clears a field); `remove` deletes rows by id. Each row: `id` (S1, S2, ...), `spec_ref` one task sentence quoted verbatim (max 200 chars), `expected` the exact observable result derived from the spec before you run anything (max 300), `probe` the exact asserting command that exits non-zero when the behaviour is wrong (never masked by `| tail`, never print-only), `kind` spec | falsy | whitespace | namespace | error | api | entry | unsupported | interaction | regression, optional `text` WHEN <trigger> THEN <outcome> (max 200), `status` pending | in_progress | completed | blocked | cancelled (completed needs probe + expected and a green run after the last edit; blocked needs `reason`), `exemption` only when a red run is impossible. Over-long fields are cut and reported; a row with a hard problem is rejected alone while the others apply. Mark progress cheaply: {\"rows\":[{\"id\":\"S1\",\"status\":\"completed\"}]}. Evidence comes from run results, never from you. Short work steps belong in todo_write, not here.".to_string(),
            parameters: params_schema::<SpecWriteParams>(),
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
                        "Invalid parameters: {error}. Send {{\"rows\": [{{\"id\": \"S1\", ...}}], \"remove\": [\"S9\"]}}."
                    ));
                }
            };
            if patch.rows.is_empty() && patch.remove.is_empty() {
                return ToolOutcome::error(
                    "spec_write got no `rows` and no `remove`: send the rows to add or patch.",
                );
            }
            let items = ctx.session.items().unwrap_or_default();
            let mut rows = spec_rows(&items).unwrap_or_default();
            let report = apply_spec_patch(&mut rows, &patch);
            if report.changed_nothing() {
                let mut text = String::from(
                    "spec_write changed nothing. Fix these and send the rows again:\n",
                );
                for problem in &report.rejected {
                    text.push_str(&format!("- {problem}\n"));
                }
                return ToolOutcome::error(text.trim_end());
            }

            let task = task_text(&items);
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
