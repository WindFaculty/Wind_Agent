//! Packet review do host dựng (M4 P5.1, A5 §3.2.2): spec verbatim của phiên
//! cha, checklist mới nhất, ledger kiểm chứng, trạng thái workspace và diff
//! `BASE..HEAD` đã kẹp đầu+cuối. Module thuần: thu thập suy từ items đã
//! persist cộng `DiffData` do host lấy bằng git; render xác định, không phụ
//! thuộc phiên/object.

use windagent_protocol::v3::ContentBlock;

use crate::session::Item;
use crate::verification::{VerificationEntry, session_edited_paths, session_verification_entries};
use crate::workflow::{ChecklistRow, TodoStatus, workflow_state};

/// Spec trong packet: tối đa chừng này ký tự, cắt đầu+cuối kèm marker.
pub const SPEC_MAX_CHARS: usize = 32_000;
/// Khối checklist trong packet không vượt chừng này ký tự.
pub const CHECKLIST_MAX_CHARS: usize = 6_000;
/// Số lượt chạy ledger gần nhất được đưa vào packet.
pub const LEDGER_KEPT: usize = 8;
/// Trần mặc định của diff trong packet (byte) và trần cứng qua env.
pub const DEFAULT_DIFF_MAX_BYTES: usize = 32 * 1024;
pub const MAX_DIFF_MAX_BYTES: usize = 128 * 1024;
pub const DIFF_MAX_BYTES_ENV: &str = "WINDAGENT_REVIEW_DIFF_MAX_BYTES";

/// Diff của một tệp, tách từ output `git diff` đầy đủ ở host.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileDiff {
    pub path: String,
    pub text: String,
}

/// Phần diff host thu thập được: base đã phân giải, `--stat` nguyên vẹn,
/// diff theo tệp, tệp untracked (chỉ tên) và ghi chú suy giảm khi không lấy
/// được diff.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiffData {
    pub base: String,
    pub stat: String,
    pub files: Vec<FileDiff>,
    pub untracked: Vec<String>,
    pub note: Option<String>,
}

/// Đầu vào đầy đủ của một packet: phần suy từ items của phiên cha (spec,
/// checklist, ledger, changed/stale) cộng `DiffData` và focus/since.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReviewInput {
    pub spec: String,
    pub checklist: Vec<ChecklistRow>,
    /// Tối đa [`LEDGER_KEPT`] lượt chạy gần nhất, cũ nhất trước.
    pub ledger: Vec<VerificationEntry>,
    pub changed_files: Vec<String>,
    pub stale: Vec<String>,
    pub diff_base: String,
    pub diff_stat: String,
    pub diff_files: Vec<FileDiff>,
    pub untracked: Vec<String>,
    pub note: Option<String>,
    pub focus: String,
    pub since: Option<String>,
}

/// Trần byte của diff trong packet từ env [`DIFF_MAX_BYTES_ENV`]: mặc định
/// 32 KiB, giá trị hỏng coi như không đặt, kẹp trần cứng 128 KiB.
#[must_use]
pub fn diff_cap_from_env() -> usize {
    std::env::var(DIFF_MAX_BYTES_ENV)
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(DEFAULT_DIFF_MAX_BYTES)
        .clamp(1, MAX_DIFF_MAX_BYTES)
}

/// Kết quả kẹp diff đầu+cuối (byte): text đã kẹp (không kèm marker truncated
/// của packet), các tệp bị cắt trọn không hiện trong phần giữ lại.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CappedDiff {
    pub text: String,
    pub omitted_files: Vec<String>,
    pub total_bytes: usize,
    pub head_bytes: usize,
    pub tail_bytes: usize,
    pub truncated: bool,
}

/// Kẹp diff gồm nhiều tệp xuống `cap_bytes` bằng cách giữ đầu và cuối của
/// diff nối chung. Tệp nằm trọn trong vùng cắt ở giữa được liệt kê vào
/// `omitted_files` để packet gọi tên; tệp hiện một phần không bị coi là
/// omitted (reviewer đọc tiếp bằng `read_file`).
#[must_use]
pub fn cap_diff(files: &[FileDiff], cap_bytes: usize) -> CappedDiff {
    let mut concat = String::new();
    let mut spans: Vec<(usize, usize)> = Vec::with_capacity(files.len());
    for file in files {
        let start = concat.len();
        concat.push_str(&file.text);
        if !file.text.is_empty() && !concat.ends_with('\n') {
            concat.push('\n');
        }
        spans.push((start, concat.len()));
    }
    let total_bytes = concat.len();
    if total_bytes <= cap_bytes {
        return CappedDiff {
            text: concat,
            omitted_files: Vec::new(),
            total_bytes,
            head_bytes: total_bytes,
            tail_bytes: 0,
            truncated: false,
        };
    }
    // Giữ tối đa cap_bytes: nửa đầu về biên ký tự lùi, đuôi về biên ký tự
    // tiến, chừa một byte cho dấu ngắt dòng chèn giữa hai phần.
    let mut head_end = (cap_bytes / 2).min(total_bytes);
    while head_end > 0 && !concat.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let tail_budget = cap_bytes.saturating_sub(head_end + 1);
    let mut tail_start = total_bytes.saturating_sub(tail_budget);
    while tail_start < total_bytes && !concat.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    let omitted_files: Vec<String> = spans
        .iter()
        .zip(files)
        .filter(|((start, end), _)| !(*start < head_end || *end > tail_start))
        .map(|(_, file)| file.path.clone())
        .collect();
    let tail = &concat[tail_start..];
    let mut text = String::with_capacity(head_end + 1 + tail.len());
    text.push_str(&concat[..head_end]);
    text.push('\n');
    text.push_str(tail);
    CappedDiff {
        text,
        omitted_files,
        total_bytes,
        head_bytes: head_end,
        tail_bytes: tail.len(),
        truncated: true,
    }
}

/// Text của user message đầu tiên không phải system (verbatim), rỗng khi
/// phiên chưa có. Cùng cách trích với pinned state nhưng không kẹp 8k:
/// bản đầy đủ là căn cứ để reviewer trích câu spec (kẹp khi render).
fn first_user_text(items: &[(u64, Item)]) -> String {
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
            return text;
        }
    }
    String::new()
}

/// Thu thập đầu vào packet từ items của phiên cha và diff host đã lấy.
/// Suy giảm từng phần độc lập: không có todo_write thì checklist rỗng,
/// không có lệnh chạy thì ledger rỗng, diff hỏng thì rỗng kèm note — không
/// bao giờ đoán.
#[must_use]
pub fn collect_review_input(
    items: &[(u64, Item)],
    diff: DiffData,
    focus: &str,
    since: Option<&str>,
) -> ReviewInput {
    let spec = first_user_text(items);
    let task = if spec.is_empty() {
        None
    } else {
        Some(spec.as_str())
    };
    let checklist = workflow_state(items, task).rows;

    let mut ledger = session_verification_entries(items);
    if ledger.len() > LEDGER_KEPT {
        ledger.drain(..ledger.len() - LEDGER_KEPT);
    }
    let last_green = ledger
        .iter()
        .filter(|entry| entry.is_green())
        .map(|entry| entry.seq)
        .max();
    // last_green trên cửa sổ 8 lượt có thể sót lượt xanh cũ hơn; tính lại
    // trên toàn phiên cho stale chính xác như pinned state.
    let all_entries = session_verification_entries(items);
    let last_green = all_entries
        .iter()
        .filter(|entry| entry.is_green())
        .map(|entry| entry.seq)
        .max()
        .or(last_green);
    let edits = session_edited_paths(items);
    let mut stale: Vec<String> = edits
        .iter()
        .filter(|(_, seq)| last_green.is_none_or(|green| *seq > green))
        .map(|(path, _)| path.clone())
        .collect();
    stale.sort();
    stale.dedup();

    // Changed files: đường trong diff trước, untracked chỉ tên, cuối cùng
    // mới rơi về đường đã sửa trong phiên khi git không cho diff.
    let mut changed_files: Vec<String> = Vec::new();
    for path in diff
        .files
        .iter()
        .map(|file| file.path.clone())
        .chain(diff.untracked.iter().cloned())
    {
        if !changed_files.contains(&path) {
            changed_files.push(path);
        }
    }
    if changed_files.is_empty() {
        for (path, _) in &edits {
            if let Some(pos) = changed_files.iter().position(|seen| seen == path) {
                changed_files.remove(pos);
            }
            changed_files.push(path.clone());
        }
    }

    ReviewInput {
        spec,
        checklist,
        ledger,
        changed_files,
        stale,
        diff_base: diff.base,
        diff_stat: diff.stat,
        diff_files: diff.files,
        untracked: diff.untracked,
        note: diff.note,
        focus: focus.to_string(),
        since: since.map(str::to_string),
    }
}

fn head_tail_chars(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_string();
    }
    let head = max_chars / 2;
    let tail = max_chars - head;
    let omitted = total - head - tail;
    let head_text: String = text.chars().take(head).collect();
    let tail_text: String = text.chars().skip(total - tail).collect();
    format!("{head_text}\n[... requirements truncated: {omitted} chars omitted ...]\n{tail_text}")
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let head: String = text.chars().take(max_chars).collect();
    format!("{head}\n[... truncated ...]")
}

fn render_checklist(rows: &[ChecklistRow]) -> String {
    if rows.is_empty() {
        return "(no checklist yet: the implementer has not called todo_write)".to_string();
    }
    let mut out = String::new();
    for row in rows {
        let mark = match row.status {
            TodoStatus::Completed => "[x]",
            TodoStatus::InProgress => "[~]",
            TodoStatus::Blocked => "[!]",
            TodoStatus::Pending | TodoStatus::Cancelled => "[ ]",
        };
        out.push_str(&format!("- {mark} {} {}\n", row.id, row.text));
        if let Some(expected) = row.expected.as_deref().filter(|v| !v.trim().is_empty()) {
            out.push_str(&format!("  expected: {expected}\n"));
        }
        if let Some(probe) = row.probe.as_deref().filter(|v| !v.trim().is_empty()) {
            out.push_str(&format!("  probe: `{probe}`\n"));
        }
    }
    truncate_chars(out.trim_end(), CHECKLIST_MAX_CHARS)
}

fn render_ledger(entries: &[VerificationEntry]) -> String {
    if entries.is_empty() {
        return "(no verification commands recorded in this session)".to_string();
    }
    let mut out = String::new();
    for entry in entries {
        let label = if entry.masked {
            "MASKED"
        } else if entry.is_green() {
            "PASS"
        } else {
            "FAIL"
        };
        let exit = entry
            .exit_code
            .map_or_else(|| "unknown".to_string(), |code| code.to_string());
        out.push_str(&format!(
            "- {label} (exit {exit}): {}\n",
            truncate_chars(&entry.command, 200)
        ));
    }
    out.trim_end().to_string()
}

fn join_or_none(values: &[String]) -> String {
    if values.is_empty() {
        "none".to_string()
    } else {
        values.join(", ")
    }
}

/// Render packet theo khuôn A5 §3.2.2. `--stat` luôn nguyên vẹn (không bị
/// kẹp cùng diff); diff bị kẹp đầu+cuối tại `diff_cap_bytes` kèm marker gọi
/// tên mọi tệp bị cắt trọn.
#[must_use]
pub fn render_packet(input: &ReviewInput, diff_cap_bytes: usize) -> String {
    let mut out = String::from(
        "REVIEW PACKET (host-generated; authoritative for the diff and the checklist)\n",
    );
    if let Some(since) = input.since.as_deref().filter(|v| !v.trim().is_empty()) {
        out.push_str(&format!(
            "\nScoped re-review since {since}: judge the fixes made after that review; \
             do not re-litigate settled findings unless a fix touches them.\n"
        ));
    }
    out.push_str("\n## Requirements (verbatim)\n");
    if input.spec.trim().is_empty() {
        out.push_str("(no requirements text captured from the session)");
    } else {
        out.push_str(&head_tail_chars(&input.spec, SPEC_MAX_CHARS));
    }
    out.push_str(
        "\n\n## Checklist (latest todo_write; [x] completed, [~] in progress, [ ] pending)\n",
    );
    out.push_str(&render_checklist(&input.checklist));
    out.push_str("\n\n## Verification ledger (newest last; MASKED = piped exit code)\n");
    out.push_str(&render_ledger(&input.ledger));

    let capped = cap_diff(&input.diff_files, diff_cap_bytes);
    out.push_str("\n\n## Workspace state\n");
    out.push_str(&format!(
        "Changed files: {}\n",
        join_or_none(&input.changed_files)
    ));
    out.push_str(&format!(
        "Stale (edited after the last passing check): {}\n",
        join_or_none(&input.stale)
    ));
    out.push_str(&format!(
        "Diff base: {}   Diff files: {}   Diff bytes: {}\n",
        input.diff_base,
        input.diff_files.len(),
        capped.total_bytes,
    ));
    if !input.untracked.is_empty() {
        out.push_str(&format!(
            "Untracked (names only; read them directly): {}\n",
            input.untracked.join(", ")
        ));
    }
    if let Some(note) = input.note.as_deref().filter(|v| !v.trim().is_empty()) {
        out.push_str(&format!("Note: {note}\n"));
    }

    out.push_str("\n## Diff\n");
    let stat = input.diff_stat.trim();
    if !stat.is_empty() {
        out.push_str(stat);
        out.push_str("\n\n");
    }
    if capped.text.trim().is_empty() {
        out.push_str("(no diff against the base)");
    } else {
        out.push_str(capped.text.trim_end());
    }
    if capped.truncated {
        out.push_str(&format!(
            "\n[DIFF TRUNCATED: showing head {} + tail {} of {} bytes. Omitted files: {}.\n\
             Read any path with read_file if you need it.]",
            capped.head_bytes,
            capped.tail_bytes,
            capped.total_bytes,
            join_or_none(&capped.omitted_files),
        ));
    }
    out.push_str("\n[END REVIEW PACKET]");
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use windagent_protocol::v3::{ItemId, ToolCallId, TurnId};

    use super::*;
    use crate::session::PersistedToolCall;

    fn turn() -> TurnId {
        TurnId::new("turn-1".to_string())
    }

    fn user(seq: u64, text: &str, system: bool) -> (u64, Item) {
        (
            seq,
            Item::UserMessage {
                item_id: ItemId::new(format!("item-{seq}")),
                turn_id: turn(),
                content: vec![ContentBlock::Text {
                    text: text.to_string(),
                }],
                system,
            },
        )
    }

    fn call(id: &str, tool: &str, args: serde_json::Value) -> Item {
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

    fn items() -> Vec<(u64, Item)> {
        let spec = "WHEN the widget is configured THEN it must render with the \
                    default theme and raise WidgetError on an invalid name.";
        vec![
            user(1, "internal system note that must not leak", true),
            user(2, spec, false),
            (
                3,
                call(
                    "todo",
                    "todo_write",
                    json!({"items": [{
                        "id": "R1",
                        "text": "WHEN configured THEN widget renders the default theme",
                        "status": "completed",
                        "spec_ref": "render with the default theme",
                        "expected": "theme=default",
                        "probe": "cargo test widget_default",
                        "kind": "spec"
                    }]}),
                ),
            ),
            (4, result("todo", "todo_write", "ok", false)),
            (
                5,
                call(
                    "edit1",
                    "edit",
                    json!({"path": "src/widget.rs", "old": "a", "new": "b"}),
                ),
            ),
            (6, result("edit1", "edit", "ok", false)),
            (
                7,
                call(
                    "run1",
                    "run_command",
                    json!({"command": "cargo test widget_default"}),
                ),
            ),
            (
                8,
                result(
                    "run1",
                    "run_command",
                    "exit code: 0; 0.1s; 3 byte\nok",
                    false,
                ),
            ),
        ]
    }

    fn diff_data() -> DiffData {
        DiffData {
            base: "HEAD".to_string(),
            stat: " src/widget.rs | 4 +++-\n 1 file changed, 3 insertions(+), 1 deletion(-)"
                .to_string(),
            files: vec![FileDiff {
                path: "src/widget.rs".to_string(),
                text: "diff --git a/src/widget.rs b/src/widget.rs\n--- a/src/widget.rs\n+++ b/src/widget.rs\n@@ -1 +1 @@\n-old\n+new\n".to_string(),
            }],
            untracked: vec![],
            note: None,
        }
    }

    #[test]
    fn packet_contains_spec_checklist_ledger_and_stat() {
        let input = collect_review_input(&items(), diff_data(), "the default theme row", None);
        assert!(
            input.spec.contains("default theme"),
            "spec là user message đầu tiên không phải system: {:?}",
            input.spec
        );
        let packet = render_packet(&input, DEFAULT_DIFF_MAX_BYTES);
        assert!(
            packet.contains("REVIEW PACKET (host-generated; authoritative"),
            "{packet}"
        );
        assert!(
            packet.contains("raise WidgetError on an invalid name"),
            "requirements verbatim phải có mặt:\n{packet}"
        );
        assert!(
            !packet.contains("internal system note that must not leak"),
            "user message hệ thống không được vào packet:\n{packet}"
        );
        assert!(packet.contains("## Checklist"), "{packet}");
        assert!(packet.contains("[x] R1"), "{packet}");
        assert!(
            packet.contains("probe: `cargo test widget_default`"),
            "{packet}"
        );
        assert!(packet.contains("## Verification ledger"), "{packet}");
        assert!(
            packet.contains("PASS (exit 0): cargo test widget_default"),
            "{packet}"
        );
        assert!(
            packet.contains("src/widget.rs | 4 +++-") && packet.contains("1 file changed"),
            "--stat phải nguyên vẹn:\n{packet}"
        );
        assert!(packet.contains("Changed files: src/widget.rs"), "{packet}");
        assert!(packet.contains("Diff base: HEAD"), "{packet}");
        assert!(packet.contains("[END REVIEW PACKET]"), "{packet}");
        // Đã có lượt xanh sau sửa: không stale.
        assert!(
            packet.contains("Stale (edited after the last passing check): none"),
            "{packet}"
        );
    }

    #[test]
    fn diff_is_head_tail_capped_with_omitted_files() {
        let chunk = |fill: &str| format!("{}\n", fill.repeat(70)).repeat(600);
        let files = vec![
            FileDiff {
                path: "src/a.rs".to_string(),
                text: chunk("a"),
            },
            FileDiff {
                path: "src/b.rs".to_string(),
                text: chunk("b"),
            },
            FileDiff {
                path: "src/c.rs".to_string(),
                text: chunk("c"),
            },
        ];
        let total: usize = files.iter().map(|f| f.text.len()).sum();
        assert!(total > 100 * 1024, "diff tổng {total} byte");

        let capped = cap_diff(&files, 32 * 1024);
        assert!(capped.truncated);
        assert!(
            capped.text.len() <= 32 * 1024,
            "diff đã kẹp {} byte vượt trần 32 KiB",
            capped.text.len()
        );
        assert_eq!(capped.omitted_files, vec!["src/b.rs".to_string()]);
        assert!(capped.text.starts_with(&"a".repeat(70)), "thiếu đầu diff");
        assert!(capped.text.contains(&"c".repeat(70)), "thiếu đuôi diff");

        let input = ReviewInput {
            spec: "spec".to_string(),
            diff_base: "HEAD".to_string(),
            diff_stat: " 3 files changed".to_string(),
            diff_files: files,
            ..ReviewInput::default()
        };
        let packet = render_packet(&input, 32 * 1024);
        assert!(
            packet.contains("3 files changed"),
            "--stat intact:\n{packet}"
        );
        assert!(packet.contains("[DIFF TRUNCATED:"), "{packet}");
        assert!(
            packet.contains("Omitted files: src/b.rs"),
            "mọi tệp bị cắt trọn phải được gọi tên:\n{packet}"
        );
    }
}
