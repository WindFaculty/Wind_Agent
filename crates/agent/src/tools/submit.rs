//! `submit`: structured completion record for Autonomous sessions (M4
//! P2.5, A2 §3.8 như overlap decision sửa: không có `evidence` do model
//! viết, bằng chứng suy từ verification ledger qua `workflow::row_evidence`).
//!
//! Validation ở đây là hàm riêng của tool (lead amendment L4): stale edit
//! theo lần chạy xanh cuối, hàng `verified` cần lần chạy xanh không masked
//! sau lần sửa cuối, `diff_reviewed` phải đúng và có lần chạy `git diff`
//! sau sửa cuối, mọi lệnh non-green sau sửa cuối phải có trong
//! `known_failures`. P4.3 sẽ nối submit qua `finish_blocks()` chung.
//! Submit hợp lệ gọi `request_hook_stop` để loop kết thúc lượt.

use std::collections::BTreeSet;

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use windagent_protocol::v3::{SessionMode, ToolKind};

use crate::session::Item;
use crate::tools::{DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, params_schema};
use crate::verification::{session_edited_paths, session_verification_entries};
use crate::workflow::{ChecklistRow, command_matches_probe, row_evidence, workflow_state};

/// Độ dài tối đa của `summary` (ký tự).
pub const MAX_SUMMARY_CHARS: usize = 4_000;
/// Env buộc một nudge submit khi model trả lời text trần (M4 CT-10; vòng
/// lặp đọc trường này ở P4.3).
pub const SUBMIT_REQUIRED_ENV: &str = "WINDAGENT_SUBMIT_REQUIRED";

/// Trạng thái một hàng trong bản ghi submit (overlap decision M4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SubmitRowStatus {
    Verified,
    Unverified,
    SpecSilent,
    Blocked,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubmitChecklistEntry {
    /// Id hàng checklist (`R1`, ...) hoặc text hàng nguyên văn.
    pub row: String,
    pub status: SubmitRowStatus,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubmitParams {
    /// Một đoạn văn tóm tắt đã thay đổi gì và vì sao (tối đa 4,000 ký tự).
    pub summary: String,
    /// Đúng một mục cho mỗi hàng checklist của `todo_write` gần nhất.
    pub checklist: Vec<SubmitChecklistEntry>,
    /// Mọi lệnh fail/masked/chưa chạy sau lần sửa cuối; rỗng = khẳng định
    /// không có.
    pub known_failures: Vec<String>,
    /// Đúng chỉ khi đã chạy `git diff` và đọc nó sau lần sửa cuối.
    pub diff_reviewed: bool,
}

pub struct Submit;

/// Số hàng theo trạng thái trong một submit hợp lệ.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SubmitCounts {
    pub verified: usize,
    pub unverified: usize,
    pub spec_silent: usize,
    pub blocked: usize,
}

/// Submit có bị buộc (nudge một lần khi trả lời text trần) không: env tường
/// minh thắng, không đặt thì chỉ Autonomous. P4.3 nối quyết định này vào
/// vòng lặp qua [`submit_nudge_due`].
#[must_use]
pub fn submit_required_for(mode: SessionMode, env: Option<&str>) -> bool {
    let default = mode == SessionMode::Autonomous;
    match env.map(|value| value.trim().to_ascii_lowercase()) {
        Some(value) if matches!(value.as_str(), "1" | "true" | "yes" | "on") => true,
        Some(value) if matches!(value.as_str(), "0" | "false" | "no" | "off") => false,
        _ => default,
    }
}

#[must_use]
pub fn submit_required(mode: SessionMode) -> bool {
    submit_required_for(mode, std::env::var(SUBMIT_REQUIRED_ENV).ok().as_deref())
}

/// Nudge text trần chỉ được gửi đúng một lần mỗi lượt.
#[must_use]
pub fn submit_nudge_due(required: bool, already_nudged: bool) -> bool {
    required && !already_nudged
}

impl Tool for Submit {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "submit".to_string(),
            description: "Finish the task with a structured completion record. Call it only when you believe the work is done, and only in an Autonomous session. `summary`: one paragraph of what changed and why (max 4,000 chars). `checklist`: one entry per row of your latest todo_write checklist - `row` is the row id (e.g. R1) or its exact text, `status` is verified | unverified | spec_silent | blocked, `note` is optional. A `verified` row needs a green, unmasked run of that row's probe after your last edit in the verification ledger; evidence is derived by the harness, never written by you. `known_failures`: the exact command of every failing, masked or unrun check after your last edit; an empty list claims there are none. `diff_reviewed`: true only if you ran `git diff` after your last edit and read it. The harness rejects a submit naming every problem and the exact next action; a rejection does not finish the turn. Fix it and call submit again. A valid submit ends the turn.".to_string(),
            parameters: params_schema::<SubmitParams>(),
            kind: ToolKind::Other,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: SubmitParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => {
                    return ToolOutcome::error(format!("Invalid parameters: {error}"))
                        .without_untrusted();
                }
            };
            // Gate theo mode (L5): hồ sơ Interactive vẫn thấy spec ở vòng
            // catalogue hiện tại, nhưng submit chỉ chạy ở Autonomous.
            match ctx.session.mode() {
                Ok(SessionMode::Autonomous) => {}
                Ok(mode) => {
                    return ToolOutcome::error(format!(
                        "submit is only available in an Autonomous session (this session is {mode:?}); \
                         finish with a normal reply instead."
                    ))
                    .without_untrusted();
                }
                Err(error) => {
                    return ToolOutcome::error(format!(
                        "submit cannot check the session mode: {error}"
                    ))
                    .without_untrusted();
                }
            }
            let items = match ctx.session.items() {
                Ok(items) => items,
                Err(error) => {
                    return ToolOutcome::error(format!(
                        "submit cannot read the session ledger: {error}"
                    ))
                    .without_untrusted();
                }
            };
            match validate_submit(&items, &params) {
                Ok(counts) => {
                    ctx.session
                        .request_hook_stop(&ctx.turn_id, "submitted".to_string());
                    ToolOutcome::ok(accepted_text(&counts, &params.known_failures))
                        .without_untrusted()
                }
                Err(problems) => {
                    let mut text = String::from(
                        "Submit rejected (the turn is not finished). Fix each problem, then call submit again:\n",
                    );
                    for problem in &problems {
                        text.push_str(&format!("- {problem}\n"));
                    }
                    ToolOutcome::error(text.trim_end()).without_untrusted()
                }
            }
        })
    }
}

fn accepted_text(counts: &SubmitCounts, known_failures: &[String]) -> String {
    let failures = if known_failures.is_empty() {
        "none".to_string()
    } else {
        known_failures.join("; ")
    };
    format!(
        "Submission accepted: {} verified, {} unverified, {} spec-silent, {} blocked; known failures: {failures}.",
        counts.verified, counts.unverified, counts.spec_silent, counts.blocked
    )
}

/// Hàng đã có bằng chứng xanh chưa: `row_evidence` khẳng định có lần chạy
/// xanh không masked, và lần chạy quyết định (không masked, có exit code)
/// khớp probe gần nhất phải xanh và nằm sau `last_edit_seq`.
fn verified_evidence(
    row: &ChecklistRow,
    entries: &[crate::verification::VerificationEntry],
    last_edit_seq: Option<u64>,
) -> bool {
    let threshold = last_edit_seq.unwrap_or(0);
    let evidence = row_evidence(row, entries);
    if !evidence.green_seq.is_some_and(|seq| seq > threshold) {
        return false;
    }
    let Some(probe) = row
        .probe
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
    else {
        return false;
    };
    let mut last_decisive_green = false;
    let mut last_decisive_seq = 0;
    for entry in entries {
        if !entry.masked
            && entry.exit_code.is_some()
            && command_matches_probe(&entry.command, probe)
        {
            last_decisive_green = entry.exit_code == Some(0);
            last_decisive_seq = entry.seq;
        }
    }
    last_decisive_green && last_decisive_seq > threshold
}

/// Một lệnh non-green sau sửa cuối đã được kê trong `known_failures` chưa:
/// khớp nguyên văn, mục kê chứa nguyên văn lệnh, hoặc listing ghi `masked`
/// cho lệnh masked (A2 §3.8). Fragment mơ hồ không tính là đã kê.
fn known_failure_covers(command: &str, masked: bool, known_failures: &[String]) -> bool {
    known_failures.iter().any(|failure| {
        let failure = failure.trim();
        !failure.is_empty()
            && (failure == command
                || (!command.is_empty() && failure.contains(command))
                || (masked && failure.eq_ignore_ascii_case("masked")))
    })
}

/// Validate submit thuần trên items đã persist. Trả counts khi hợp lệ, hoặc
/// mọi vấn đề kèm hành động tiếp theo chính xác cho từng vấn đề.
pub fn validate_submit(
    items: &[(u64, Item)],
    params: &SubmitParams,
) -> Result<SubmitCounts, Vec<String>> {
    let mut problems: Vec<String> = Vec::new();

    let summary = params.summary.trim();
    if summary.is_empty() {
        problems.push("summary is empty: write one paragraph of what changed and why.".to_string());
    } else if summary.chars().count() > MAX_SUMMARY_CHARS {
        problems.push(format!(
            "summary is {} chars (max {MAX_SUMMARY_CHARS}): shorten it and submit again.",
            summary.chars().count()
        ));
    }
    if params.checklist.is_empty() {
        problems.push(
            "checklist is empty: add one entry per todo_write row (row, status).".to_string(),
        );
    }
    let mut seen_rows: BTreeSet<String> = BTreeSet::new();
    for entry in &params.checklist {
        let row_ref = entry.row.trim();
        if row_ref.is_empty() {
            problems.push(
                "a checklist entry has an empty `row`: use the exact checklist row id (e.g. R1) or its exact text."
                    .to_string(),
            );
        } else if !seen_rows.insert(row_ref.to_string()) {
            problems.push(format!(
                "checklist row `{row_ref}` appears twice: submit one entry per row."
            ));
        }
    }

    let state = workflow_state(items, None);
    let entries = session_verification_entries(items);
    let edits = session_edited_paths(items);
    let last_edit_seq = edits.last().map(|(_, seq)| *seq);
    let threshold = last_edit_seq.unwrap_or(0);

    // Stale: sửa sau lần chạy xanh cuối cùng của cả phiên.
    let last_green = entries
        .iter()
        .filter(|entry| entry.is_green())
        .map(|entry| entry.seq)
        .max();
    let mut stale: Vec<String> = edits
        .iter()
        .filter(|(_, seq)| last_green.is_none_or(|green| *seq > green))
        .map(|(path, _)| path.clone())
        .collect();
    stale.sort();
    stale.dedup();
    if !stale.is_empty() {
        problems.push(format!(
            "stale edits have no passing check after them: {}. Re-run your probes and the touched-area tests unmasked after the last edit (read each exit code), then submit again.",
            stale.join(", ")
        ));
    }

    // Hàng verified cần bằng chứng ledger; hàng lạ không thuộc checklist.
    for entry in &params.checklist {
        let row_ref = entry.row.trim();
        if row_ref.is_empty() {
            continue;
        }
        let Some(row) = state
            .rows
            .iter()
            .find(|row| row.id == row_ref || row.text == row_ref)
        else {
            if state.rows.is_empty() {
                problems.push(format!(
                    "checklist row `{row_ref}` cannot be credited: this session has no todo_write checklist yet. Call todo_write with rows carrying id/text/probe first, then submit again."
                ));
            } else {
                problems.push(format!(
                    "checklist row `{row_ref}` is not in the latest todo_write checklist ({}): use an exact row id or the exact row text.",
                    state
                        .rows
                        .iter()
                        .map(|row| row.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            continue;
        };
        if entry.status == SubmitRowStatus::Verified
            && !verified_evidence(row, &entries, last_edit_seq)
        {
            let probe = row
                .probe
                .as_deref()
                .unwrap_or("<no probe on the checklist row>");
            problems.push(format!(
                "row {} is marked verified but has no green unmasked run of its probe `{probe}` after the last edit. Run the probe unmasked after your last edit and read its exit code, or change the row status to unverified.",
                row.id
            ));
        }
    }

    if !params.diff_reviewed {
        problems.push(
            "diff_reviewed is false: run `git diff` after your last edit, read it, then submit with diff_reviewed: true."
                .to_string(),
        );
    } else if !entries
        .iter()
        .any(|entry| entry.seq > threshold && entry.command.contains("git diff"))
    {
        problems.push(
            "diff_reviewed is true but no `git diff` run after the last edit is in the verification ledger: run `git diff` now, read it, then submit again."
                .to_string(),
        );
    }

    for entry in entries
        .iter()
        .filter(|entry| entry.seq > threshold && !entry.is_green())
    {
        if known_failure_covers(&entry.command, entry.masked, &params.known_failures) {
            continue;
        }
        let exit = entry
            .exit_code
            .map_or_else(|| "unknown".to_string(), |code| code.to_string());
        problems.push(format!(
            "non-green check after your last edit is not listed in known_failures: `{}` (exit {exit}, masked={}). Fix it, or add its exact command to known_failures if it is a known failure.",
            entry.command, entry.masked
        ));
    }

    if !problems.is_empty() {
        return Err(problems);
    }
    let mut counts = SubmitCounts::default();
    for entry in &params.checklist {
        match entry.status {
            SubmitRowStatus::Verified => counts.verified += 1,
            SubmitRowStatus::Unverified => counts.unverified += 1,
            SubmitRowStatus::SpecSilent => counts.spec_silent += 1,
            SubmitRowStatus::Blocked => counts.blocked += 1,
        }
    }
    Ok(counts)
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use windagent_protocol::v3::{ItemId, ToolCallId, TurnId};

    use super::*;
    use crate::session::PersistedToolCall;
    use crate::tools::ToolRegistry;

    fn turn() -> TurnId {
        TurnId::new("turn-1".to_string())
    }

    fn call(id: &str, tool: &str, args: Value) -> Item {
        Item::AssistantMessage {
            item_id: ItemId::new(format!("item-{id}")),
            turn_id: turn(),
            text: String::new(),
            reasoning: None,
            tool_calls: vec![PersistedToolCall {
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

    fn todo_items() -> Vec<(u64, Item)> {
        vec![
            (
                1,
                call(
                    "todo",
                    "todo_write",
                    json!({"items": [{
                        "id": "R1",
                        "text": "WHEN x THEN y",
                        "status": "in_progress",
                        "spec_ref": "x",
                        "expected": "y",
                        "probe": "echo probe-ok",
                        "kind": "spec"
                    }]}),
                ),
            ),
            (2, result("todo", "todo_write", "ok", false)),
        ]
    }

    fn edit_items() -> Vec<(u64, Item)> {
        vec![
            (
                3,
                call(
                    "edit1",
                    "write_file",
                    json!({"path": "src/a.rs", "content": "x"}),
                ),
            ),
            (4, result("edit1", "write_file", "ok", false)),
        ]
    }

    fn params(status: SubmitRowStatus, known_failures: Vec<String>) -> SubmitParams {
        SubmitParams {
            summary: "Changed src/a.rs so x yields y.".to_string(),
            checklist: vec![SubmitChecklistEntry {
                row: "R1".to_string(),
                status,
                note: None,
            }],
            known_failures,
            diff_reviewed: true,
        }
    }

    fn todo_and_edit_items() -> Vec<(u64, Item)> {
        let mut items = todo_items();
        items.extend(edit_items());
        items
    }

    // Helper dựng items với id duy nhất theo từng lần chạy (ledger join theo
    // tool_call_id nên id trùng sẽ ghi đè outcome).
    fn run_block(start: u64, tag: &str, command: &str, exit_code: i64) -> Vec<(u64, Item)> {
        let call_id = format!("run-{tag}");
        vec![
            (
                start,
                call(&call_id, "run_command", json!({"command": command})),
            ),
            (
                start + 1,
                result(
                    &call_id,
                    "run_command",
                    &format!("exit code: {exit_code}; 0.1s; 1 byte\nout"),
                    false,
                ),
            ),
        ]
    }

    #[test]
    fn validate_accepts_green_verified_row_after_edit() {
        let mut items = todo_and_edit_items();
        items.extend(run_block(5, "probe", "echo probe-ok", 0));
        items.extend(run_block(7, "diff", "git diff", 0));
        let counts = validate_submit(&items, &params(SubmitRowStatus::Verified, vec![]))
            .expect("green probe + git diff after edit must validate");
        assert_eq!(counts.verified, 1);
    }

    #[test]
    fn validate_rejects_stale_edit_and_unproven_verified_row() {
        let mut items = todo_items();
        items.extend(edit_items());
        let problems = validate_submit(&items, &params(SubmitRowStatus::Verified, vec![]))
            .expect_err("edit without any green run after it must reject");
        let joined = problems.join("\n");
        assert!(joined.contains("src/a.rs"), "{joined}");
        assert!(
            joined.contains("no green unmasked run of its probe"),
            "{joined}"
        );
        assert!(joined.contains("git diff"), "{joined}");
    }

    #[test]
    fn masked_run_is_not_green_evidence() {
        let mut items = todo_items();
        items.extend(edit_items());
        items.extend(run_block(5, "masked", "echo probe-ok | tail -5", 0));
        items.extend(run_block(7, "diff", "git diff", 0));
        // Probe của hàng là `echo probe-ok` (không masked) nhưng lệnh đã
        // chạy bị pipe qua tail, segment không khớp probe và masked không
        // bao giờ xanh.
        let problems = validate_submit(&items, &params(SubmitRowStatus::Verified, vec![]))
            .expect_err("masked run must not verify the row");
        let joined = problems.join("\n");
        assert!(joined.contains("R1"), "{joined}");
        assert!(joined.contains("not listed in known_failures"), "{joined}");
    }

    #[test]
    fn non_green_after_edit_must_be_listed() {
        let mut items = todo_items();
        items.extend(edit_items());
        items.extend(run_block(5, "probe", "echo probe-ok", 0));
        items.extend(run_block(7, "diff", "git diff", 0));
        items.extend(run_block(9, "fail", "cargo test", 1));

        let problems = validate_submit(&items, &params(SubmitRowStatus::Verified, vec![]))
            .expect_err("unlisted failing check after the edit must reject");
        assert!(
            problems
                .iter()
                .any(|p| p.contains("cargo test") && p.contains("known_failures")),
            "{problems:?}"
        );

        let counts = validate_submit(
            &items,
            &params(SubmitRowStatus::Verified, vec!["cargo test".to_string()]),
        )
        .expect("listing the exact failing command must validate");
        assert_eq!(counts.verified, 1);

        // Fragment mơ hồ không tính là đã kê lệnh fail.
        let vague = validate_submit(
            &items,
            &params(SubmitRowStatus::Verified, vec!["cargo".to_string()]),
        )
        .expect_err("vague fragment must not cover the failing command");
        assert!(vague.iter().any(|p| p.contains("cargo test")), "{vague:?}");
    }

    #[test]
    fn unknown_rows_and_authored_evidence_are_rejected() {
        let items = todo_items();
        let mut unknown = params(SubmitRowStatus::Verified, vec![]);
        unknown.checklist[0].row = "R9".to_string();
        let problems = validate_submit(&items, &unknown).expect_err("unknown row");
        assert!(
            problems
                .iter()
                .any(|p| p.contains("R9") && p.contains("todo_write")),
            "{problems:?}"
        );

        // Evidence do model viết bị deny_unknown_fields từ chối ở parse.
        let authored = serde_json::from_value::<SubmitParams>(json!({
            "summary": "s", "known_failures": [], "diff_reviewed": true,
            "checklist": [{"row": "R1", "status": "verified", "evidence": "trust me"}]
        }));
        assert!(authored.is_err(), "model-authored evidence must not parse");
    }

    #[test]
    fn submit_is_registered_for_autonomous_profile_only() {
        use crate::tools::ToolProfile;

        let registry = ToolRegistry::m1();
        assert!(
            registry
                .filtered(ToolProfile::Autonomous)
                .get("submit")
                .is_some()
        );
        assert!(
            registry
                .filtered(ToolProfile::Review)
                .get("submit")
                .is_none()
        );
    }
}
