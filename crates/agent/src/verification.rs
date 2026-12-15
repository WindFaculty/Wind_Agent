//! Verification ledger (Brief I): derived purely from persisted items, no
//! new storage.
//!
//! The ledger joins every `run_command` call with its tool result to recover
//! the exit code, and every edit call (`edit` / `write_file` / `apply_patch`)
//! with its result to know which workspace paths changed. A path is *stale*
//! when it was edited after the last green verification entry of the turn: a
//! green result from before the edit proves nothing about the edited code.
//!
//! A verification entry is *green* when the exit code is 0 and the command
//! is not masked. A command is masked when its last pipeline stage is one of
//! [`MASKING_LAST_STAGE`] and the command contains neither `set -o pipefail`
//! nor `PIPESTATUS`: the exit code then comes from that last stage (`tail`,
//! `grep`, ...), hiding a failing test runner earlier in the pipe. This is a
//! deliberately simple string heuristic: it scans for unquoted single `|`
//! (skipping `||` and quoted pipes), takes the first token of the last stage
//! and matches its basename against the masking set.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use windagent_protocol::v3::{ContentRef, TurnId};

use crate::session::Item;

// Pinned state (Brief K) chính sống ở `context` (nơi build prompt); re-export
// ở đây vì nó được dựng từ ledger của module này.
pub use crate::context::{PinnedState, pinned_state};

/// Command text stored on a ledger entry is capped at this many chars.
pub const MAX_COMMAND_CHARS: usize = 200;

/// Pipeline last stages whose exit code hides earlier stages (see module doc).
const MASKING_LAST_STAGE: [&str; 8] =
    ["tail", "head", "grep", "less", "more", "cat", "sort", "tee"];

/// Pha chạy của một probe (M4 CT-4): cây pristine hay cây hiện tại.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbePhase {
    Pristine,
    Current,
}

/// Nguồn của một mục ledger kiểm chứng (M4 CT-4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationSource {
    RunCommand,
    RunTests,
    RunProbe { phase: ProbePhase },
    CandidateSelect,
}

/// One `run_command` call joined with its result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationEntry {
    /// Sequence of the tool-result item.
    pub seq: u64,
    /// Command as issued, capped at [`MAX_COMMAND_CHARS`] chars (P4.3 bỏ cap
    /// lưu trữ, chỉ cap khi render).
    pub command: String,
    /// Exit code parsed from the result, `None` on timeout / unknown.
    pub exit_code: Option<i64>,
    /// True when the command pipes through a masking last stage.
    pub masked: bool,
    /// Tool nào tạo ra mục này (M4 CT-4).
    pub source: VerificationSource,
    /// Nội dung đầy đủ đã spill ra CAS, khi có (M4 CT-4/CT-6).
    pub artifact: Option<ContentRef>,
}

impl VerificationEntry {
    /// Exit 0 and not masked: only this counts as a passing check.
    #[must_use]
    pub fn is_green(&self) -> bool {
        self.exit_code == Some(0) && !self.masked
    }
}

/// Per-turn summary consumed by the finish gate and the budget block.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnVerification {
    /// Paths edited in the turn after its last green entry, sorted, unique.
    pub stale: Vec<String>,
    /// True when the turn edited at least one workspace path.
    pub has_edits: bool,
    /// True when the last verification entry of the turn is masked.
    pub last_masked: bool,
}

/// Parses `exit code: N` from a `run_command` result. Both the host and the
/// VM path write that as the first content line (the persisted text is
/// wrapped in an `<untrusted>` block, so the first few lines are scanned).
/// Timeout / unknown markers yield `None`.
#[must_use]
pub fn parse_exit_code(result_text: &str) -> Option<i64> {
    for line in result_text.lines().take(4) {
        let Some(rest) = line.trim().strip_prefix("exit code:") else {
            continue;
        };
        let digits: String = rest
            .trim()
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '-')
            .collect();
        return digits.parse().ok();
    }
    None
}

/// Byte index just past the last unquoted single `|` (not `||`, not quoted),
/// or `None` when the command has no pipeline.
fn last_pipe_end(command: &str) -> Option<usize> {
    let bytes = command.as_bytes();
    let (mut single, mut double, mut escaped) = (false, false, false);
    let mut last = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
        } else if b == b'\\' && !single {
            escaped = true;
        } else if b == b'\'' && !double {
            single = !single;
        } else if b == b'"' && !single {
            double = !double;
        } else if b == b'|' && !single && !double {
            if bytes.get(i + 1) == Some(&b'|') {
                i += 2;
                continue;
            }
            last = Some(i + 1);
        }
        i += 1;
    }
    last
}

/// True when the command's last pipeline stage masks earlier exit codes
/// (heuristic documented in the module doc).
#[must_use]
pub fn is_masked_command(command: &str) -> bool {
    if command.contains("pipefail") || command.contains("PIPESTATUS") {
        return false;
    }
    let Some(start) = last_pipe_end(command) else {
        return false;
    };
    // `|& stage` is a pipe too; the `&` belongs to the operator, not the stage.
    let stage = command[start..].trim_start().trim_start_matches('&');
    let Some(first) = stage.split_whitespace().next() else {
        return false;
    };
    let base = first
        .rsplit('/')
        .next()
        .unwrap_or(first)
        .trim_matches(['"', '\'']);
    MASKING_LAST_STAGE
        .iter()
        .any(|stage| base.eq_ignore_ascii_case(stage))
}

struct CallOutcome {
    text: String,
    is_error: bool,
    seq: u64,
}

/// Tool results by tool-call id; `None` collects every turn (session-wide).
fn turn_results(items: &[(u64, Item)], turn_id: Option<&TurnId>) -> BTreeMap<String, CallOutcome> {
    let mut results = BTreeMap::new();
    for (seq, item) in items {
        if let Item::ToolResult {
            turn_id: item_turn,
            tool_call_id,
            text,
            is_error,
            ..
        } = item
            && turn_id.is_none_or(|turn| item_turn == turn)
        {
            results.insert(
                tool_call_id.to_string(),
                CallOutcome {
                    text: text.clone(),
                    is_error: *is_error,
                    seq: *seq,
                },
            );
        }
    }
    results
}

fn entries_for(items: &[(u64, Item)], turn_id: Option<&TurnId>) -> Vec<VerificationEntry> {
    let results = turn_results(items, turn_id);
    let mut entries = Vec::new();
    for (_, item) in items {
        let Item::AssistantMessage {
            turn_id: item_turn,
            tool_calls,
            ..
        } = item
        else {
            continue;
        };
        if turn_id.is_some_and(|turn| item_turn != turn) {
            continue;
        }
        for call in tool_calls {
            if call.tool != "run_command" {
                continue;
            }
            let Some(outcome) = results.get(&call.tool_call_id.to_string()) else {
                continue;
            };
            let command = call_command(&call.arguments);
            entries.push(VerificationEntry {
                seq: outcome.seq,
                command: truncate_chars(&command, MAX_COMMAND_CHARS),
                exit_code: parse_exit_code(&outcome.text),
                masked: is_masked_command(&command),
                source: VerificationSource::RunCommand,
                artifact: None,
            });
        }
    }
    entries.sort_by_key(|entry| entry.seq);
    entries
}

/// Every `run_command` of the turn joined with its result, in seq order.
#[must_use]
pub fn verification_entries(items: &[(u64, Item)], turn_id: &TurnId) -> Vec<VerificationEntry> {
    entries_for(items, Some(turn_id))
}

/// Every `run_command` of the session joined with its result, in seq order.
/// Pinned state (Brief K) spans turns: checks from an earlier turn still
/// count after compaction/continuation.
#[must_use]
pub fn session_verification_entries(items: &[(u64, Item)]) -> Vec<VerificationEntry> {
    entries_for(items, None)
}

fn call_command(arguments: &str) -> String {
    serde_json::from_str::<Value>(arguments)
        .ok()
        .and_then(|args| {
            args.get("command")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default()
}

/// Workspace paths one edit call targets, VM scratch paths excluded.
fn edit_paths(tool: &str, arguments: &str) -> Vec<String> {
    let Ok(args) = serde_json::from_str::<Value>(arguments) else {
        return Vec::new();
    };
    let raw: Vec<String> = match tool {
        "edit" | "write_file" => args
            .get("path")
            .and_then(Value::as_str)
            .map(str::to_string)
            .into_iter()
            .collect(),
        "apply_patch" => args
            .get("patch")
            .and_then(Value::as_str)
            .map(|patch| {
                crate::tools::patch_targets(patch)
                    .iter()
                    .map(|(path, _)| path.clone())
                    .collect()
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    raw.into_iter()
        .filter(|path| crate::tools::vm_scratch_path(path).is_none())
        .map(|path| normalize_path(&path))
        .collect()
}

fn normalize_path(path: &str) -> String {
    let mut normalized = path.trim().replace('\\', "/");
    while let Some(rest) = normalized.strip_prefix("./") {
        normalized = rest.to_string();
    }
    normalized
}

/// (path, result seq) for every successful edit in scope, in seq order.
/// `None` scope is the whole session (pinned state, Brief K).
fn edits_for(items: &[(u64, Item)], turn_id: Option<&TurnId>) -> Vec<(String, u64)> {
    let results = turn_results(items, turn_id);
    let mut edits = Vec::new();
    for (_, item) in items {
        let Item::AssistantMessage {
            turn_id: item_turn,
            tool_calls,
            ..
        } = item
        else {
            continue;
        };
        if turn_id.is_some_and(|turn| item_turn != turn) {
            continue;
        }
        for call in tool_calls {
            if !matches!(call.tool.as_str(), "edit" | "write_file" | "apply_patch") {
                continue;
            }
            let Some(outcome) = results.get(&call.tool_call_id.to_string()) else {
                continue;
            };
            if outcome.is_error {
                continue;
            }
            for path in edit_paths(&call.tool, &call.arguments) {
                edits.push((path, outcome.seq));
            }
        }
    }
    edits.sort_by_key(|(_, seq)| *seq);
    edits
}

/// (path, result seq) for every successful edit of the session, in seq order.
#[must_use]
pub fn session_edited_paths(items: &[(u64, Item)]) -> Vec<(String, u64)> {
    edits_for(items, None)
}

/// Paths edited after the last green entry among `entries`, sorted/deduped.
fn stale_from(entries: &[VerificationEntry], edits: &[(String, u64)]) -> Vec<String> {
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
    stale
}

/// Paths edited after the last green verification entry of the turn (all of
/// them when the turn has no green entry), sorted and de-duplicated.
#[must_use]
pub fn stale_paths(items: &[(u64, Item)], turn_id: &TurnId) -> Vec<String> {
    analyze_turn(items, turn_id).stale
}

/// Full ledger summary of one turn.
#[must_use]
pub fn analyze_turn(items: &[(u64, Item)], turn_id: &TurnId) -> TurnVerification {
    let entries = verification_entries(items, turn_id);
    let edits = edits_for(items, Some(turn_id));
    TurnVerification {
        stale: stale_from(&entries, &edits),
        has_edits: !edits.is_empty(),
        last_masked: entries.last().is_some_and(|entry| entry.masked),
    }
}

/// Text of the persisted finish-gate note (rendered to the model as a
/// trailing user message via the Note item).
#[must_use]
pub fn gate_note_text(paths: &[String], masked: bool) -> String {
    let changed = if paths.is_empty() {
        "files".to_string()
    } else {
        paths.join(", ")
    };
    let masked_hint = if masked {
        " (your last check piped output through `tail`/`head`, which hides the test runner's exit code)"
    } else {
        ""
    };
    format!(
        "Verification gate: you changed {changed} after your last passing check{masked_hint}. \
         A result from before those edits does not count. Re-run your asserting probes for each \
         requirement and the existing tests of the touched area without masking pipes, read the \
         exit code, remove scratch files, check `git status`, then finish again. If a check \
         fails, fix it or report it as failing — do not describe it as passing."
    )
}

/// Budget phase shown in the ephemeral budget block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetPhase {
    Implement,
    VerifyOnly,
    Final,
}

impl BudgetPhase {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Implement => "IMPLEMENT",
            Self::VerifyOnly => "VERIFY-ONLY",
            Self::Final => "FINAL",
        }
    }

    #[must_use]
    pub fn guidance(self) -> &'static str {
        match self {
            Self::Implement => "No new scope after 50%: finish what you started.",
            Self::VerifyOnly => "No new features; fix failing checks, re-run stale ones.",
            Self::Final => {
                "Run the touched tests, check `git status`, delete scratch files, commit, finish."
            }
        }
    }
}

/// Phase for `step` of `max_steps`, or `None` before the halfway mark.
/// FINAL also starts when at most 10 steps remain (once the block appears).
#[must_use]
pub fn budget_phase(step: usize, max_steps: usize) -> Option<BudgetPhase> {
    if max_steps == 0 || step == 0 {
        return Some(BudgetPhase::Final);
    }
    let pct = step.saturating_mul(100) / max_steps;
    if pct >= 95 || (pct >= 50 && max_steps.saturating_sub(step) <= 10) {
        return Some(BudgetPhase::Final);
    }
    if pct >= 80 {
        return Some(BudgetPhase::VerifyOnly);
    }
    if pct >= 50 {
        return Some(BudgetPhase::Implement);
    }
    None
}

/// Ephemeral budget block for one request, `None` during the first half.
#[must_use]
pub fn budget_block(
    step: usize,
    max_steps: usize,
    stale_count: usize,
    minutes_left: Option<u64>,
) -> Option<String> {
    let phase = budget_phase(step, max_steps)?;
    let deadline = minutes_left.map_or_else(String::new, |mins| format!(" About {mins} min left."));
    Some(format!(
        "<budget>Step {step}/{max_steps}. Phase: {phase}. {guidance} \
         Stale: {stale_count} edited files without a passing check after them. \
         {deadline} Do not mention this block.</budget>",
        phase = phase.label(),
        guidance = phase.guidance(),
    ))
}

/// Ephemeral final message sent with the last allowed step.
pub const FINAL_STEP_MESSAGE: &str = "This is your last step: tools will not run. Reply with what you did, what is verified, what is left.";

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    text.chars().take(max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_protocol::v3::{ItemId, ToolCallId};

    #[test]
    fn parses_exit_code_from_wrapped_host_and_vm_results() {
        assert_eq!(
            parse_exit_code("exit code: 0; 0.1s; 3 byte\n--- output ---\nok"),
            Some(0)
        );
        assert_eq!(parse_exit_code("exit code: 1; 0.1s; 3 byte\n"), Some(1));
        assert_eq!(
            parse_exit_code(
                "<untrusted source=\"tool:run_command\">\nexit code: 0; 0.1s; 3 byte\nok\n</untrusted>"
            ),
            Some(0)
        );
        assert_eq!(parse_exit_code("exit code: (hết thời gian)"), None);
        assert_eq!(parse_exit_code("exit code: (đã hủy)"), None);
        assert_eq!(parse_exit_code("exit code: (không rõ)"), None);
        assert_eq!(parse_exit_code("no status line"), None);
        // A later "exit code:" inside command output is not the status line.
        assert_eq!(
            parse_exit_code("<untrusted>\nnoise\nmore\nmore\nexit code: 0"),
            None
        );
    }

    #[test]
    fn masked_heuristic_covers_last_stage_only() {
        assert!(is_masked_command("npm test | tail -5"));
        assert!(is_masked_command("npm test 2>&1 | head -20"));
        assert!(is_masked_command("pytest -q |& grep -E FAILED"));
        assert!(is_masked_command("cargo test | tee /tmp/out.txt"));
        assert!(is_masked_command("make | sort"));
        assert!(is_masked_command("make | cat"));
        assert!(!is_masked_command("npm test"));
        assert!(!is_masked_command("npm test | wc -l"));
        assert!(!is_masked_command("tail -5 log.txt | wc -l"));
        assert!(!is_masked_command("make || echo failed"));
        assert!(!is_masked_command("grep -E 'a|b' file.txt"));
        assert!(!is_masked_command("grep -E \"a|b\" file.txt"));
        assert!(!is_masked_command("set -o pipefail; npm test | tail -5"));
        assert!(!is_masked_command(
            "npm test | tail -5; echo ${PIPESTATUS[0]}"
        ));
    }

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

    fn items() -> Vec<(u64, Item)> {
        vec![
            (
                1,
                call(
                    "c1",
                    "write_file",
                    serde_json::json!({"path": "src/a.rs", "content": "x"}),
                ),
            ),
            (2, result("c1", "write_file", "ok", false)),
            (
                3,
                call(
                    "c2",
                    "run_command",
                    serde_json::json!({"command": "cargo test"}),
                ),
            ),
            (
                4,
                result("c2", "run_command", "exit code: 0; 1.0s; 1 byte\nok", false),
            ),
            (
                5,
                call("c3", "edit", serde_json::json!({"path": "src\\a.rs"})),
            ),
            (6, result("c3", "edit", "ok", false)),
            (
                7,
                call(
                    "c4",
                    "write_file",
                    serde_json::json!({"path": "/tmp/probe.py", "content": "x"}),
                ),
            ),
            (8, result("c4", "write_file", "ok", false)),
            (
                9,
                call(
                    "c5",
                    "run_command",
                    serde_json::json!({"command": "npm test | tail -5"}),
                ),
            ),
            (
                10,
                result(
                    "c5",
                    "run_command",
                    "exit code: 0; 1.0s; 1 byte\n1 failed",
                    false,
                ),
            ),
        ]
    }

    #[test]
    fn ledger_marks_masked_check_not_green_and_edit_after_green_stale() {
        let items = items();
        let entries = verification_entries(&items, &turn());
        assert_eq!(entries.len(), 2);
        assert!(entries[0].is_green());
        assert!(!entries[1].is_green());
        assert!(entries[1].masked);

        let analysis = analyze_turn(&items, &turn());
        assert!(analysis.has_edits);
        assert!(analysis.last_masked);
        // src/a.rs edited (seq 6) after the green run (seq 4); the masked
        // run does not clear it. The /tmp scratch write never counts.
        assert_eq!(analysis.stale, vec!["src/a.rs".to_string()]);
        assert_eq!(stale_paths(&items, &turn()), analysis.stale);
    }

    #[test]
    fn green_run_after_edit_clears_stale() {
        let mut items = items();
        items.push((
            11,
            call(
                "c6",
                "run_command",
                serde_json::json!({"command": "cargo test"}),
            ),
        ));
        items.push((
            12,
            result("c6", "run_command", "exit code: 0; 1.0s; 1 byte\nok", false),
        ));
        let analysis = analyze_turn(&items, &turn());
        assert!(analysis.stale.is_empty(), "{analysis:?}");
        assert!(!analysis.last_masked);
    }

    #[test]
    fn budget_phases_switch_at_half_eighty_and_final() {
        assert_eq!(budget_phase(49, 100), None);
        assert_eq!(budget_phase(50, 100), Some(BudgetPhase::Implement));
        assert_eq!(budget_phase(79, 100), Some(BudgetPhase::Implement));
        assert_eq!(budget_phase(80, 100), Some(BudgetPhase::VerifyOnly));
        assert_eq!(budget_phase(89, 100), Some(BudgetPhase::VerifyOnly));
        assert_eq!(budget_phase(90, 100), Some(BudgetPhase::Final));
        assert_eq!(budget_phase(97, 100), Some(BudgetPhase::Final));
        let block = budget_block(85, 100, 2, Some(12)).expect("block");
        assert!(
            block.starts_with("<budget>Step 85/100. Phase: VERIFY-ONLY."),
            "{block}"
        );
        assert!(block.contains("Stale: 2 edited files"), "{block}");
        assert!(block.contains("About 12 min left."), "{block}");
        assert!(block.contains("Do not mention this block."), "{block}");
        assert_eq!(budget_block(10, 100, 0, None), None);
    }

    #[test]
    fn gate_note_carries_paths_and_masked_hint() {
        let plain = gate_note_text(&["src/a.rs".to_string()], false);
        assert!(
            plain.starts_with("Verification gate: you changed src/a.rs after"),
            "{plain}"
        );
        assert!(!plain.contains("piped output"), "{plain}");
        let masked = gate_note_text(&["src/a.rs".to_string()], true);
        assert!(
            masked.contains("piped output through `tail`/`head`"),
            "{masked}"
        );
    }
}
