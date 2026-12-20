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
use windagent_protocol::v3::{ContentBlock, ContentRef, TurnId};

use crate::review::{ReviewMarker, ReviewVerdict};
use crate::session::Item;

// Pinned state (Brief K) chính sống ở `context` (nơi build prompt); re-export
// ở đây vì nó được dựng từ ledger của module này.
pub use crate::context::{PinnedState, pinned_state};

/// Command text is truncated to this many chars **when rendering** (M4
/// P4.3/CT-4): ledger storage keeps the full command so probe matching and
/// `fixed-by` rulings compare character-for-character.
pub const MAX_COMMAND_CHARS: usize = 200;

/// Render form of a stored command: truncated to [`MAX_COMMAND_CHARS`] chars.
#[must_use]
pub fn render_command(command: &str) -> String {
    truncate_chars(command, MAX_COMMAND_CHARS)
}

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
    /// Command as issued, full text (P4.3: cap [`MAX_COMMAND_CHARS`] chỉ áp
    /// khi render qua [`render_command`]).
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
    /// Trạng thái review gate suy từ marker mới nhất (M4 P5.3); rulings
    /// `deferred` chưa áp dụng vì `analyze_turn` không biết budget-low —
    /// P4.3 gọi [`analyze_review`] lúc chốt gate và [`review_gate_block`]
    /// mới quyết định chặn.
    pub review: ReviewGateState,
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

struct CallOutcome<'a> {
    text: &'a str,
    is_error: bool,
    seq: u64,
    content_ref: &'a Option<ContentRef>,
}

type ResultKey<'a> = (&'a TurnId, &'a str, &'a str);

/// Only index the tools consumed by this projection. Call IDs may repeat
/// across turns, and large unrelated results need never be copied.
fn turn_results<'a>(
    items: &'a [(u64, Item)],
    turn_id: Option<&TurnId>,
    tools: &[&str],
) -> BTreeMap<ResultKey<'a>, CallOutcome<'a>> {
    let mut results = BTreeMap::new();
    for (seq, item) in items {
        if let Item::ToolResult {
            turn_id: item_turn,
            tool_call_id,
            tool,
            text,
            is_error,
            content_ref,
            ..
        } = item
            && turn_id.is_none_or(|turn| item_turn == turn)
            && tools.contains(&tool.as_str())
        {
            results.insert(
                (item_turn, tool_call_id.as_str(), tool.as_str()),
                CallOutcome {
                    text,
                    is_error: *is_error,
                    seq: *seq,
                    content_ref,
                },
            );
        }
    }
    results
}

fn entries_for(
    items: &[(u64, Item)],
    turn_id: Option<&TurnId>,
    include_pristine: bool,
) -> Vec<VerificationEntry> {
    let results = turn_results(items, turn_id, &["run_command", "run_tests", "run_probe"]);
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
            let Some(outcome) =
                results.get(&(item_turn, call.tool_call_id.as_str(), call.tool.as_str()))
            else {
                continue;
            };
            match call.tool.as_str() {
                "run_command" => {
                    let command = call_command(&call.arguments);
                    let masked = is_masked_command(&command);
                    entries.push(VerificationEntry {
                        seq: outcome.seq,
                        command,
                        exit_code: parse_exit_code(outcome.text),
                        masked,
                        source: VerificationSource::RunCommand,
                        artifact: outcome.content_ref.clone(),
                    });
                }
                // M4 P4.3 join (lead): run_tests ghi lệnh đã chạy ở dòng
                // `command:` và exit ở dòng `exit code:`; output đã được
                // tool định hình nên không bao giờ masked.
                "run_tests" => {
                    let Some(command) = result_field(outcome.text, "command:") else {
                        continue;
                    };
                    entries.push(VerificationEntry {
                        seq: outcome.seq,
                        command,
                        exit_code: parse_exit_code(outcome.text),
                        masked: false,
                        source: VerificationSource::RunTests,
                        artifact: outcome.content_ref.clone(),
                    });
                }
                // run_probe chạy probe nguyên văn trên hai cây. Mục `Current`
                // là kiểm chứng của cây hiện tại; mục `Pristine` chỉ là bằng
                // chứng đỏ của hàng checklist (never-red) và chỉ có trong
                // [`session_evidence_entries`], để lần đỏ trên cây gốc không
                // bị tính là check hỏng của cây hiện tại (submit/stale).
                "run_probe" => {
                    let probe = serde_json::from_str::<Value>(&call.arguments)
                        .ok()
                        .and_then(|args| {
                            args.get("probe")
                                .and_then(Value::as_str)
                                .map(str::to_string)
                        })
                        .unwrap_or_default();
                    let current = result_field(outcome.text, "current exit:");
                    if probe.trim().is_empty() || current.is_none() {
                        continue;
                    }
                    let masked = is_masked_command(&probe);
                    if include_pristine
                        && let Some(pristine) = result_field(outcome.text, "pristine exit:")
                    {
                        entries.push(VerificationEntry {
                            seq: outcome.seq,
                            command: probe.clone(),
                            exit_code: leading_exit(&pristine),
                            masked,
                            source: VerificationSource::RunProbe {
                                phase: ProbePhase::Pristine,
                            },
                            artifact: outcome.content_ref.clone(),
                        });
                    }
                    entries.push(VerificationEntry {
                        seq: outcome.seq,
                        command: probe,
                        exit_code: current.as_deref().and_then(leading_exit),
                        masked,
                        source: VerificationSource::RunProbe {
                            phase: ProbePhase::Current,
                        },
                        artifact: outcome.content_ref.clone(),
                    });
                }
                _ => {}
            }
        }
    }
    // Sort ổn định: cùng seq thì mục Pristine đứng trước Current.
    entries.sort_by_key(|entry| entry.seq);
    entries
}

/// Giá trị sau `prefix` của dòng đầu tiên bắt đầu bằng nó (trong vài chục
/// dòng đầu của kết quả đã bọc `<untrusted>`).
fn result_field(text: &str, prefix: &str) -> Option<String> {
    text.lines()
        .take(24)
        .find_map(|line| line.trim().strip_prefix(prefix))
        .map(|rest| rest.trim().to_string())
        .filter(|rest| !rest.is_empty())
}

/// Exit số ở đầu chuỗi (`"1 (tree: …)"` → 1); `unknown` → `None`.
fn leading_exit(value: &str) -> Option<i64> {
    let digits: String = value
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '-')
        .collect();
    digits.parse().ok()
}

/// Every verification run of the turn (`run_command`, `run_tests`,
/// `run_probe` on the current tree) joined with its result, in seq order.
#[must_use]
pub fn verification_entries(items: &[(u64, Item)], turn_id: &TurnId) -> Vec<VerificationEntry> {
    entries_for(items, Some(turn_id), false)
}

/// Every verification run of the session joined with its result, in seq
/// order. Pinned state (Brief K) spans turns: checks from an earlier turn
/// still count after compaction/continuation. Pristine probe runs excluded.
#[must_use]
pub fn session_verification_entries(items: &[(u64, Item)]) -> Vec<VerificationEntry> {
    entries_for(items, None, false)
}

/// Như [`session_verification_entries`] nhưng thêm mục `RunProbe{Pristine}`
/// — chỉ dùng cho bằng chứng hàng checklist (red trên cây gốc, M4 CT-4).
#[must_use]
pub fn session_evidence_entries(items: &[(u64, Item)]) -> Vec<VerificationEntry> {
    entries_for(items, None, true)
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
    let results = turn_results(
        items,
        turn_id,
        &["candidate_select", "edit", "write_file", "apply_patch"],
    );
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
            let Some(outcome) =
                results.get(&(item_turn, call.tool_call_id.as_str(), call.tool.as_str()))
            else {
                continue;
            };
            // `candidate_select` với `apply: true` đổi tệp không qua edit
            // (P5.6): dòng `CANDIDATE_SELECT applied=<paths>` là edit, nên
            // mọi lần chạy xanh trước đó thành stale.
            if call.tool == "candidate_select" {
                for path in candidate_applied_paths(outcome.text) {
                    edits.push((path, outcome.seq));
                }
                continue;
            }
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

/// Đường dẫn trong dòng `CANDIDATE_SELECT applied=a,b` của kết quả
/// `candidate_select` (rỗng khi không apply).
fn candidate_applied_paths(text: &str) -> Vec<String> {
    text.lines()
        .find_map(|line| line.trim().strip_prefix("CANDIDATE_SELECT applied="))
        .map(|rest| {
            rest.split(',')
                .map(str::trim)
                .filter(|path| !path.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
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
        review: derive_review(items, turn_id, None),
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

// ---------------------------------------------------------------------------
// Review gate (M4 P5.3, A5 §3.3/CT-5): suy trạng thái review thuần từ items
// đã lưu — marker mới nhất của `request_review` trong turn, join với edit
// thành công, entry xanh không masked và ruling trong text của model sau
// review. Module này chỉ suy trạng thái và quyết định chặn (note + cap +
// once-per-key); P4.3 nối vào finish pipeline trong `loop_.rs`, P1.2 render
// pinned line từ cùng marker qua `context::parse_review_marker`.
// ---------------------------------------------------------------------------

/// Số lần bounce review tối đa trong một turn, kể cả khi khóa thay đổi
/// (M4 CT-9: 2 review bounces total).
pub const MAX_REVIEW_BOUNCES: u8 = 2;

/// Ngưỡng budget-low của review gate (A5 §3.3): còn ≤15 phút là thấp.
pub const BUDGET_LOW_MINUTES: u64 = 15;

/// Độ dài tối thiểu của trích dẫn spec trong ruling `false-positive` (CT-5).
pub const MIN_RULING_QUOTE_CHARS: usize = 20;

/// Phân loại review gate suy từ marker mới nhất và các join sau đó.
/// `Stale` là verdict `ready` nhưng có edit thành công sau review.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ReviewGateClass {
    #[default]
    None,
    Ready,
    FixFirst,
    Invalid,
    Stale,
}

impl ReviewGateClass {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Ready => "ready",
            Self::FixFirst => "fix-first",
            Self::Invalid => "invalid",
            Self::Stale => "stale",
        }
    }
}

/// Một phát hiện Critical/Important chưa được xử lý (M4 A5 §3.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenFinding {
    /// Id chuẩn hoá dạng `F<n>` như trong marker/ruling.
    pub id: String,
    pub severity: String,
    pub path: String,
    pub line: u64,
    pub claim: String,
    pub spec: String,
}

/// Loại ruling trong text cuối của model (M4 CT-5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewRulingKind {
    FalsePositive { quote: String },
    FixedBy { command: String },
    Deferred { reason: String },
}

/// Một dòng `REVIEW RULING <id>: …` đã parse cú pháp (chưa validate ngữ
/// nghĩa: quote phải có trong task text, command phải có entry xanh phủ,
/// deferred chỉ hợp lệ ở budget-low — xem [`derive_review`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewRuling {
    /// Id finding chuẩn hoá dạng `F<n>`.
    pub id: String,
    pub kind: ReviewRulingKind,
}

/// Trạng thái review gate của một turn, suy thuần từ items (M4 P5.3).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReviewGateState {
    /// Seq của tool result `request_review` mới nhất trong turn.
    pub last_review_seq: Option<u64>,
    /// `rev-<n>` của marker mới nhất, khi parse được.
    pub review_id: Option<String>,
    /// Verdict của marker; `None` khi chưa có review hoặc không parse được.
    pub verdict: ReviewVerdict,
    pub class: ReviewGateClass,
    /// Lý do không có verdict dùng được (timeout, marker hỏng), khi `Invalid`.
    pub invalid_reason: Option<String>,
    /// Marker đã parse của review mới nhất (ruling/gate note dùng lại).
    pub marker: Option<ReviewMarker>,
    /// Phát hiện Critical/Important chưa xử lý: chưa sửa file sau review,
    /// chưa có entry xanh nhắc tới file, và chưa có ruling hợp lệ phủ.
    /// Ruling `deferred` vẫn nằm ở đây — nó chỉ có hiệu lực ở budget-low,
    /// quyết định ở [`review_gate_block`].
    pub open: Vec<OpenFinding>,
    /// Mọi ruling parse được trong text sau review (kể cả chưa hợp lệ).
    pub rulings: Vec<ReviewRuling>,
    /// Lý do trong dòng `REVIEW SKIPPED: …`, khi model đã nêu.
    pub skipped_reason: Option<String>,
}

impl ReviewGateState {
    /// Khóa once-per-key của review gate (M4 CT-9/A5 §3.3): review seq,
    /// phân loại và tập finding còn mở hiệu lực ở budget hiện tại. Cùng
    /// khóa chỉ bounce một lần; thêm [`MAX_REVIEW_BOUNCES`] để chặn vòng lặp
    /// khi khóa thay đổi liên tục.
    #[must_use]
    pub fn key(&self, budget_low: bool) -> String {
        format!(
            "review seq={:?} class={} open={}",
            self.last_review_seq,
            self.class.label(),
            open_finding_ids(self, budget_low).join(",")
        )
    }
}

/// Id các finding còn mở hiệu lực: ở budget-low, finding có ruling
/// `deferred` hợp lệ coi như đã xử lý (A5 §3.3).
#[must_use]
pub fn open_finding_ids(state: &ReviewGateState, budget_low: bool) -> Vec<String> {
    state
        .open
        .iter()
        .filter(|finding| {
            !(budget_low
                && state.rulings.iter().any(|ruling| {
                    ruling.id == finding.id
                        && matches!(ruling.kind, ReviewRulingKind::Deferred { .. })
                }))
        })
        .map(|finding| finding.id.clone())
        .collect()
}

/// Budget-low của review gate: còn ≤ [`BUDGET_LOW_MINUTES`] phút hoặc đang
/// ở pha Final (A5 §3.3).
#[must_use]
pub fn is_budget_low(minutes_left: Option<u64>, phase: Option<BudgetPhase>) -> bool {
    minutes_left.is_some_and(|mins| mins <= BUDGET_LOW_MINUTES) || phase == Some(BudgetPhase::Final)
}

/// Chuẩn hoá id finding về dạng `F<n>` (marker render `F1`, struct chứa
/// `1`, ruling viết `F1` hay `f1` đều khớp nhau).
fn normalize_finding_id(id: &str) -> String {
    let id = id.trim();
    let tail = id
        .strip_prefix(['F', 'f'])
        .filter(|tail| !tail.is_empty() && tail.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or(id);
    format!("F{}", tail.to_ascii_uppercase())
}

/// Parse các dòng ruling `REVIEW RULING <id>: …` (M4 CT-5). Ruling hỏng cú
/// pháp (thiếu quote đóng, quote ngắn hơn 20 ký tự, lý do trống…) bị bỏ qua
/// — finding coi như chưa được ruling.
#[must_use]
pub fn parse_rulings(text: &str) -> Vec<ReviewRuling> {
    let mut rulings = Vec::new();
    for line in text.lines() {
        // Ruling có thể đứng sau bullet/khoảng trắng đầu dòng.
        let Some(pos) = line.find("REVIEW RULING") else {
            continue;
        };
        let rest = &line[pos + "REVIEW RULING".len()..];
        let Some((id_part, body)) = rest.trim_start().split_once(':') else {
            continue;
        };
        let id_raw = id_part.trim();
        let tail_ok = id_raw
            .strip_prefix(['F', 'f'])
            .is_some_and(|tail| !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()));
        if !tail_ok {
            continue;
        }
        let id = normalize_finding_id(id_raw);
        let body = body.trim();
        let lower = body.to_ascii_lowercase();
        if lower.starts_with("false-positive because") {
            let quoted = body
                .split_once('"')
                .and_then(|(_, tail)| tail.split_once('"'))
                .map(|(quote, _)| quote.trim().to_string());
            if let Some(quote) = quoted
                && quote.chars().count() >= MIN_RULING_QUOTE_CHARS
            {
                rulings.push(ReviewRuling {
                    id,
                    kind: ReviewRulingKind::FalsePositive { quote },
                });
            }
        } else if lower.starts_with("fixed-by") {
            let command = match body
                .split_once('`')
                .and_then(|(_, tail)| tail.split_once('`'))
            {
                Some((command, _)) => command.trim().to_string(),
                None => body["fixed-by".len()..]
                    .trim()
                    .trim_start_matches(':')
                    .split(" (")
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .to_string(),
            };
            if !command.is_empty() {
                rulings.push(ReviewRuling {
                    id,
                    kind: ReviewRulingKind::FixedBy { command },
                });
            }
        } else if lower.starts_with("deferred") {
            let reason = body["deferred".len()..]
                .trim()
                .trim_start_matches(':')
                .trim()
                .to_string();
            if !reason.is_empty() {
                rulings.push(ReviewRuling {
                    id,
                    kind: ReviewRulingKind::Deferred { reason },
                });
            }
        }
    }
    rulings
}

/// Lý do của dòng `REVIEW SKIPPED: …` đầu tiên có lý do không rỗng.
#[must_use]
pub fn review_skipped_reason(text: &str) -> Option<String> {
    for line in text.lines() {
        let Some((_, reason)) = line.trim().split_once("REVIEW SKIPPED:") else {
            continue;
        };
        let reason = reason.trim();
        if !reason.is_empty() {
            return Some(reason.to_string());
        }
    }
    None
}

/// Lệnh xanh có nhắc tới file của finding không: chứa đường dẫn đã chuẩn
/// hoá hoặc tên file (basename). Chỉ xét entry sau review, xanh, không masked.
fn command_mentions_path(command: &str, path: &str) -> bool {
    let path = normalize_path(path);
    let command = command.replace('\\', "/");
    if command.contains(&path) {
        return true;
    }
    match path.rsplit('/').next() {
        Some(base) if !base.is_empty() => command.contains(base),
        _ => false,
    }
}

/// Suy [`ReviewGateState`] của turn từ items (M4 P5.3): marker mới nhất >
/// join edit/entry xanh sau review > ruling trong text assistant sau review
/// (và `final_text` nếu có). Ruling `deferred` được giữ trong `rulings`
/// nhưng không đóng finding ở đây vì hiệu lực phụ thuộc budget-low.
#[must_use]
pub fn analyze_review(items: &[(u64, Item)], turn_id: &TurnId) -> ReviewGateState {
    derive_review(items, turn_id, None)
}

/// Như [`analyze_review`] nhưng tính thêm text của câu trả lời cuối đang
/// xét (ruling/skipped nằm trong đó) — điểm P4.3 gọi lúc finish.
#[must_use]
pub fn analyze_review_with_text(
    items: &[(u64, Item)],
    turn_id: &TurnId,
    final_text: &str,
) -> ReviewGateState {
    derive_review(items, turn_id, Some(final_text))
}

fn derive_review(
    items: &[(u64, Item)],
    turn_id: &TurnId,
    final_text: Option<&str>,
) -> ReviewGateState {
    let mut state = ReviewGateState::default();

    // Text nguồn của ruling: assistant text của turn sau review (khi đã có
    // marker) cộng text cuối đang xét. Gom ở cuối sau khi biết review seq.
    let latest = items.iter().rev().find_map(|(seq, item)| {
        let Item::ToolResult {
            turn_id: item_turn,
            tool,
            text,
            ..
        } = item
        else {
            return None;
        };
        if item_turn == turn_id && tool == "request_review" {
            Some((*seq, text.clone()))
        } else {
            None
        }
    });

    let (review_seq, result_text) = match latest {
        Some(found) => found,
        None => {
            // Chưa review nào: vẫn đọc skipped trong text cuối để gate
            // budget-low quyết được.
            let text = final_text.unwrap_or_default();
            state.skipped_reason = review_skipped_reason(text);
            return state;
        }
    };
    state.last_review_seq = Some(review_seq);

    let ruling_texts: Vec<String> = items
        .iter()
        .filter(|(seq, _)| *seq > review_seq)
        .filter_map(|(_, item)| match item {
            Item::AssistantMessage {
                turn_id: item_turn,
                text,
                ..
            } if item_turn == turn_id && !text.trim().is_empty() => Some(text.clone()),
            _ => None,
        })
        .chain(
            final_text
                .filter(|text| !text.trim().is_empty())
                .map(str::to_string),
        )
        .collect();
    let ruling_text = ruling_texts.join("\n");
    state.rulings = parse_rulings(&ruling_text);
    state.skipped_reason = review_skipped_reason(&ruling_text);

    let Some(marker) = crate::context::parse_review_marker(&result_text) else {
        state.verdict = ReviewVerdict::Invalid;
        state.class = ReviewGateClass::Invalid;
        state.invalid_reason =
            Some("latest request_review result has no parsable REVIEW marker".to_string());
        return state;
    };
    state.review_id = Some(format!("rev-{}", marker.rev));
    state.verdict = marker.verdict;

    let edits = edits_for(items, Some(turn_id));
    let edited_after: Vec<&str> = edits
        .iter()
        .filter(|(_, seq)| *seq > review_seq)
        .map(|(path, _)| path.as_str())
        .collect();
    let entries = verification_entries(items, turn_id);
    let green_after: Vec<&VerificationEntry> = entries
        .iter()
        .filter(|entry| entry.seq > review_seq && entry.is_green())
        .collect();

    // Task text để validate quote của ruling false-positive: mọi user
    // message không phải system trong items.
    let task_text: Vec<String> = items
        .iter()
        .filter_map(|(_, item)| match item {
            Item::UserMessage {
                content,
                system: false,
                ..
            } => Some(
                content
                    .iter()
                    .filter_map(|block| match block {
                        ContentBlock::Text { text } => Some(text.as_str()),
                        ContentBlock::File { .. } => None,
                    })
                    .collect::<String>(),
            ),
            _ => None,
        })
        .collect();
    let task_text = task_text.join("\n");

    let rulings = state.rulings.clone();
    let ruling_covers = |finding_id: &str| -> bool {
        rulings.iter().any(|ruling| {
            if ruling.id != finding_id {
                return false;
            }
            match &ruling.kind {
                ReviewRulingKind::FalsePositive { quote } => task_text.contains(quote.as_str()),
                ReviewRulingKind::FixedBy { command } => green_after
                    .iter()
                    .any(|entry| crate::workflow::command_matches_probe(&entry.command, command)),
                // Deferred chỉ đóng finding ở budget-low (xem open_finding_ids).
                ReviewRulingKind::Deferred { .. } => false,
            }
        })
    };

    state.open = marker
        .findings
        .iter()
        .filter(|finding| {
            finding.severity.eq_ignore_ascii_case("critical")
                || finding.severity.eq_ignore_ascii_case("important")
        })
        .filter(|finding| {
            let id = normalize_finding_id(&finding.id);
            let path = normalize_path(&finding.path);
            !(edited_after.contains(&path.as_str())
                || green_after
                    .iter()
                    .any(|entry| command_mentions_path(&entry.command, &finding.path))
                || ruling_covers(&id))
        })
        .map(|finding| OpenFinding {
            id: normalize_finding_id(&finding.id),
            severity: finding.severity.clone(),
            path: finding.path.clone(),
            line: finding.line,
            claim: finding.claim.clone(),
            spec: finding.spec.clone(),
        })
        .collect();

    state.class = if marker.timeout {
        state.invalid_reason = Some("reviewer timed out; a timeout is never ready".to_string());
        ReviewGateClass::Invalid
    } else {
        match marker.verdict {
            ReviewVerdict::Ready => {
                if edited_after.is_empty() {
                    ReviewGateClass::Ready
                } else {
                    // shortcut: mọi edit sau review đều làm stale, <re-review
                    // khi P4.3 cần phân biệt edit của finding>.
                    ReviewGateClass::Stale
                }
            }
            ReviewVerdict::FixFirst => ReviewGateClass::FixFirst,
            ReviewVerdict::Invalid | ReviewVerdict::None => {
                state.invalid_reason = Some("reviewer returned no usable verdict".to_string());
                ReviewGateClass::Invalid
            }
        }
    };
    if state.class != ReviewGateClass::Invalid {
        state.invalid_reason = None;
    }
    state.marker = Some(marker);
    state
}

fn open_finding_lines(open: &[OpenFinding]) -> String {
    let mut out = String::new();
    for finding in open {
        out.push_str(&format!(
            "- {} [{}] {}:{} - {}",
            finding.id, finding.severity, finding.path, finding.line, finding.claim
        ));
        if !finding.spec.trim().is_empty() {
            out.push_str(&format!("  (spec: \"{}\")", finding.spec.trim()));
        }
        out.push('\n');
    }
    out
}

const BUDGET_LOW_HINT: &str = "Less than 15 minutes remain: a `REVIEW SKIPPED: <reason>` line in your final answer also satisfies this gate.";

/// Note của review gate, hoặc `None` khi gate cho qua (chưa tính cap và
/// once-per-key — xem [`review_gate_block`]). Mọi note đều nêu việc sai và
/// hành động kế tiếp chính xác (M4 L8).
#[must_use]
pub fn review_gate_note(state: &ReviewGateState, budget_low: bool) -> Option<String> {
    if budget_low && state.skipped_reason.is_some() {
        return None;
    }
    let open: Vec<OpenFinding> = state
        .open
        .iter()
        .filter(|finding| {
            !(budget_low
                && state.rulings.iter().any(|ruling| {
                    ruling.id == finding.id
                        && matches!(ruling.kind, ReviewRulingKind::Deferred { .. })
                }))
        })
        .cloned()
        .collect();
    let rev = state.review_id.as_deref().unwrap_or("the last review");
    let budget_hint = if budget_low {
        format!("\n{BUDGET_LOW_HINT}")
    } else {
        String::new()
    };
    Some(match state.class {
        ReviewGateClass::None => {
            if budget_low {
                "Review gate: less than 15 minutes remain, so no new review is demanded. \
                 State why no review ran in your final answer:\n\
                 REVIEW SKIPPED: <reason>\n\
                 or rule every open finding (none is open without a review)."
                    .to_string()
            } else {
                "Review gate: autonomous mode requires one independent review this turn. Call \
                 `request_review` with focus \"<your least certain checklist row>\". The reviewer \
                 gets the requirements, checklist, ledger and diff from the host; you do not paste \
                 anything."
                    .to_string()
            }
        }
        ReviewGateClass::Invalid => {
            let reason = state
                .invalid_reason
                .as_deref()
                .unwrap_or("output unparsable");
            format!(
                "Review gate: no usable verdict from {rev} ({reason}). Retry once with a \
                 narrower focus, or state why no review is possible:\n\
                 REVIEW SKIPPED: <reason>{budget_hint}"
            )
        }
        ReviewGateClass::Stale => {
            let mut note = format!(
                "Review gate: {rev} is stale — files changed after it ran, so its verdict does \
                 not cover the current tree. Call `request_review` again before finishing."
            );
            if !open.is_empty() {
                note.push_str(&format!(
                    "\n{} says stale with {} open finding(s):\n{}",
                    rev,
                    open.len(),
                    open_finding_lines(&open)
                ));
            }
            note.push_str(&budget_hint);
            note
        }
        ReviewGateClass::Ready if open.is_empty() => return None,
        ReviewGateClass::FixFirst if open.is_empty() => return None,
        ReviewGateClass::Ready | ReviewGateClass::FixFirst => {
            format!(
                "Review gate: {rev} says fix-first with {} open finding(s):\n{}Fix them and \
                 re-run the registry, or rule each one in your final answer:\n\
                 REVIEW RULING F1: false-positive because \"<verbatim spec quote>\" | \
                 fixed-by `<command>` | deferred: <reason>\n\
                 A false-positive ruling needs a spec quote of at least 20 characters from the \
                 task text. Deferred is accepted only for Minor findings or when less than 15 \
                 minutes remain.{budget_hint}",
                open.len(),
                open_finding_lines(&open)
            )
        }
    })
}

/// Quyết định bounce review của finish pipeline (P4.3 gọi): trả note khi
/// gate chặn, tôn trọng cap [`MAX_REVIEW_BOUNCES`] review bounce và
/// once-per-key theo [`ReviewGateState::key`]. `None` nghĩa là cho kết thúc
/// (kể cả khi gate chưa thỏa mãn nhưng đã hết lượt bounce).
#[must_use]
pub fn review_gate_block(
    state: &ReviewGateState,
    budget_low: bool,
    fired_key: Option<&str>,
    review_bounces: u8,
) -> Option<String> {
    if review_bounces >= MAX_REVIEW_BOUNCES {
        return None;
    }
    if fired_key == Some(state.key(budget_low).as_str()) {
        return None;
    }
    review_gate_note(state, budget_low)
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

/// Đầu vào của [`budget_block_full`] (M4 P4.3/bảng quyết định overlap: một
/// renderer duy nhất với context estimate/threshold, masked count và số
/// bounce đã dùng). Trường `None`/mặc định vắng mặt ở đường interactive cũ.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BudgetBlockInput {
    pub step: usize,
    pub max_steps: usize,
    pub stale_count: usize,
    pub minutes_left: Option<u64>,
    /// Ước lượng token của request hiện tại; `None` = không hiện dòng context.
    pub context_tokens: Option<u64>,
    /// Ngưỡng compact để đối chiếu (`Context: ~Xk / compact at Yk`).
    pub compact_tokens: Option<u64>,
    /// Số tool result đang bị chiếu che (projection) của lượt.
    pub masked_count: usize,
    /// Tổng bounce hard/soft mà finish gate đã dùng trong lượt.
    pub hard_bounces: u8,
    pub soft_bounces: u8,
}

/// Ephemeral budget block for one request, `None` during the first half.
/// Autonomous dùng bản đầy đủ (context pressure + bounce counts); khi không
/// có trường phụ, output giữ nguyên từng byte của đường cũ.
#[must_use]
pub fn budget_block_full(input: &BudgetBlockInput) -> Option<String> {
    let phase = budget_phase(input.step, input.max_steps)?;
    let deadline = input
        .minutes_left
        .map_or_else(String::new, |mins| format!(" About {mins} min left."));
    let pressure = match input.context_tokens {
        Some(tokens) => {
            let compact = input.compact_tokens.unwrap_or(0);
            format!(
                " Context: ~{}k est. tokens (compact at {}k), {} masked result(s); \
                 bounces: hard {}, soft {}.",
                (tokens + 500) / 1_000,
                (compact + 500) / 1_000,
                input.masked_count,
                input.hard_bounces,
                input.soft_bounces,
            )
        }
        None => String::new(),
    };
    Some(format!(
        "<budget>Step {step}/{max_steps}. Phase: {phase}. {guidance} \
         Stale: {stale_count} edited files without a passing check after them.{pressure} \
         {deadline} Do not mention this block.</budget>",
        step = input.step,
        max_steps = input.max_steps,
        phase = phase.label(),
        guidance = phase.guidance(),
        stale_count = input.stale_count,
    ))
}

/// Ephemeral budget block for one request, `None` during the first half.
/// Đường cũ (interactive/`finish_gate`): không có trường context pressure.
#[must_use]
pub fn budget_block(
    step: usize,
    max_steps: usize,
    stale_count: usize,
    minutes_left: Option<u64>,
) -> Option<String> {
    budget_block_full(&BudgetBlockInput {
        step,
        max_steps,
        stale_count,
        minutes_left,
        ..BudgetBlockInput::default()
    })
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

    // --- Review gate (M4 P5.3) -------------------------------------------

    use crate::review::{ReviewFinding, ReviewMarker, ReviewVerdict};

    const SPEC_QUOTE: &str = "reject trailing commas in every list literal form";
    const TASK_TEXT: &str =
        "Fix the parser: it must reject trailing commas in every list literal form.";

    fn finding(id: &str, severity: &str, path: &str) -> ReviewFinding {
        ReviewFinding {
            id: id.to_string(),
            severity: severity.to_string(),
            path: path.to_string(),
            line: 42,
            confidence: 8,
            spec: SPEC_QUOTE.to_string(),
            claim: "drops the empty input case silently".to_string(),
        }
    }

    fn marker_text(verdict: ReviewVerdict, findings: Vec<ReviewFinding>, timeout: bool) -> String {
        ReviewMarker {
            rev: 3,
            verdict,
            findings,
            dropped: 0,
            pre_existing: 0,
            timeout,
            raw: Some(".windagent/review/rev-3.md".to_string()),
        }
        .render_line()
    }

    fn user_item(seq: u64, text: &str) -> (u64, Item) {
        (
            seq,
            Item::UserMessage {
                item_id: ItemId::new(format!("item-{seq}")),
                turn_id: turn(),
                content: vec![windagent_protocol::v3::ContentBlock::Text {
                    text: text.to_string(),
                }],
                system: false,
            },
        )
    }

    /// Task + một lần `request_review` với marker đã cho (result ở seq 5).
    fn reviewed_items(marker: &str) -> Vec<(u64, Item)> {
        vec![
            user_item(1, TASK_TEXT),
            (
                4,
                call(
                    "rev1",
                    "request_review",
                    serde_json::json!({"focus": "empty input"}),
                ),
            ),
            (5, result("rev1", "request_review", marker, false)),
        ]
    }

    fn run_at(seq: u64, id: &str, command: &str, exit: i64) -> Vec<(u64, Item)> {
        vec![
            (
                seq,
                call(id, "run_command", serde_json::json!({"command": command})),
            ),
            (
                seq + 1,
                result(
                    id,
                    "run_command",
                    &format!("exit code: {exit}; 1.0s; 1 byte\nout"),
                    exit != 0,
                ),
            ),
        ]
    }

    #[test]
    fn review_missing_blocks_finish_once_per_key() {
        let items = vec![
            user_item(1, TASK_TEXT),
            (
                2,
                call(
                    "c1",
                    "write_file",
                    serde_json::json!({"path": "src/a.rs", "content": "x"}),
                ),
            ),
            (3, result("c1", "write_file", "ok", false)),
        ];
        let state = analyze_review(&items, &turn());
        assert_eq!(state.class, ReviewGateClass::None);
        assert_eq!(state.verdict, ReviewVerdict::None);
        assert_eq!(state.last_review_seq, None);
        assert!(state.open.is_empty());

        let note = review_gate_block(&state, false, None, 0).expect("bounce");
        assert!(note.contains("`request_review`"), "{note}");

        // Cùng một khóa chỉ bounce một lần: câu trả lời cuối giống hệt lần
        // hai luôn được kết thúc.
        let key = state.key(false);
        assert_eq!(review_gate_block(&state, false, Some(&key), 1), None);
        // analyze_turn mang cùng trạng thái review.
        assert_eq!(
            analyze_turn(&items, &turn()).review.class,
            ReviewGateClass::None
        );
    }

    #[test]
    fn open_finding_cleared_by_edit_and_green_run() {
        let marker = marker_text(
            ReviewVerdict::FixFirst,
            vec![finding("1", "Critical", "src/a.rs")],
            false,
        );
        // Chưa xử lý: finding mở, gate chặn và note liệt kê F1.
        let state = analyze_review(&reviewed_items(&marker), &turn());
        assert_eq!(state.class, ReviewGateClass::FixFirst);
        assert_eq!(state.open.len(), 1);
        assert_eq!(state.open[0].id, "F1");
        let note = review_gate_block(&state, false, None, 0).expect("bounce");
        assert!(note.contains("F1 [Critical] src/a.rs:42"), "{note}");
        assert!(note.contains("REVIEW RULING F1:"), "{note}");

        // Edit đúng file sau review đóng finding.
        let mut items = reviewed_items(&marker);
        items.push((
            6,
            call("e1", "edit", serde_json::json!({"path": "src/a.rs"})),
        ));
        items.push((7, result("e1", "edit", "ok", false)));
        let state = analyze_review(&items, &turn());
        assert!(state.open.is_empty(), "{state:?}");
        assert_eq!(review_gate_block(&state, false, None, 0), None);

        // Entry xanh nhắc tới file sau review cũng đóng finding.
        let mut items = reviewed_items(&marker);
        items.extend(run_at(6, "r1", "cargo test src/a.rs", 0));
        let state = analyze_review(&items, &turn());
        assert!(state.open.is_empty(), "{state:?}");

        // Entry xanh không nhắc file, entry masked nhắc file, và entry xanh
        // trước review đều không đóng finding.
        let mut items = reviewed_items(&marker);
        items.extend(run_at(6, "r1", "cargo test --lib other", 0));
        assert_eq!(analyze_review(&items, &turn()).open.len(), 1);

        let mut items = reviewed_items(&marker);
        items.extend(run_at(6, "r1", "cargo test src/a.rs | tail -5", 0));
        assert_eq!(analyze_review(&items, &turn()).open.len(), 1);

        let mut items = run_at(6, "r0", "cargo test src/a.rs", 0);
        items.push(user_item(1, TASK_TEXT));
        items.push((
            8,
            call(
                "rev1",
                "request_review",
                serde_json::json!({"focus": "empty input"}),
            ),
        ));
        items.push((9, result("rev1", "request_review", &marker, false)));
        items.sort_by_key(|(seq, _)| *seq);
        assert_eq!(analyze_review(&items, &turn()).open.len(), 1);
    }

    #[test]
    fn ruling_requires_spec_quote_and_covered_command() {
        let marker = marker_text(
            ReviewVerdict::FixFirst,
            vec![
                finding("1", "Critical", "src/a.rs"),
                finding("2", "Important", "src/b.rs"),
            ],
            false,
        );
        let mut items = reviewed_items(&marker);
        items.extend(run_at(6, "r1", "cargo test --lib b", 0));

        // F1: quote ≥20 ký tự và nguyên văn trong task text → đóng. F2:
        // fixed-by có entry xanh sau review phủ đúng lệnh → đóng.
        let final_text = format!(
            "REVIEW RULING F1: false-positive because \"{SPEC_QUOTE}\"\n\
             REVIEW RULING F2: fixed-by `cargo test --lib b`"
        );
        let state = analyze_review_with_text(&items, &turn(), &final_text);
        assert!(state.open.is_empty(), "{state:?}");
        assert_eq!(review_gate_block(&state, false, None, 0), None);

        // Quote quá ngắn (<20) không đóng F1.
        let state = analyze_review_with_text(
            &items,
            &turn(),
            "REVIEW RULING F1: false-positive because \"reject commas\"",
        );
        assert!(state.open.iter().any(|f| f.id == "F1"), "{state:?}");

        // Quote đủ dài nhưng không có nguyên văn trong task text.
        let state = analyze_review_with_text(
            &items,
            &turn(),
            "REVIEW RULING F1: false-positive because \"the moon is made of green cheese\"",
        );
        assert!(state.open.iter().any(|f| f.id == "F1"), "{state:?}");

        // fixed-by một lệnh chưa từng chạy xanh sau review không đóng F2.
        let state = analyze_review_with_text(
            &items,
            &turn(),
            "REVIEW RULING F2: fixed-by `cargo test --lib never-ran`",
        );
        assert!(state.open.iter().any(|f| f.id == "F2"), "{state:?}");

        // fixed-by phủ bằng lệnh đã chạy đỏ cũng không đóng.
        let mut items = reviewed_items(&marker);
        items.extend(run_at(6, "r1", "cargo test --lib b", 1));
        let state = analyze_review_with_text(
            &items,
            &turn(),
            "REVIEW RULING F2: fixed-by `cargo test --lib b`",
        );
        assert!(state.open.iter().any(|f| f.id == "F2"), "{state:?}");
    }

    #[test]
    fn budget_low_requires_ruling_or_skip_line() {
        assert!(is_budget_low(Some(15), None));
        assert!(!is_budget_low(Some(16), None));
        assert!(is_budget_low(None, Some(BudgetPhase::Final)));
        assert!(!is_budget_low(None, Some(BudgetPhase::Implement)));

        // Chưa có review, còn ít thời gian: không đòi review mới nhưng bắt
        // buộc một dòng REVIEW SKIPPED.
        let items = vec![user_item(1, TASK_TEXT)];
        let state = analyze_review(&items, &turn());
        let note = review_gate_block(&state, true, None, 0).expect("bounce");
        assert!(note.contains("REVIEW SKIPPED:"), "{note}");
        let state = analyze_review_with_text(
            &items,
            &turn(),
            "Done.\nREVIEW SKIPPED: 8 minutes left, a review would not finish",
        );
        assert_eq!(review_gate_block(&state, true, None, 0), None);
        // Skipped chỉ thỏa mãn ở budget-low.
        assert!(review_gate_block(&state, false, None, 0).is_some());

        // Deferred đóng finding Critical chỉ ở budget-low.
        let marker = marker_text(
            ReviewVerdict::FixFirst,
            vec![finding("1", "Critical", "src/a.rs")],
            false,
        );
        let items = reviewed_items(&marker);
        let state = analyze_review_with_text(
            &items,
            &turn(),
            "REVIEW RULING F1: deferred: needs a separate change for the CLI",
        );
        assert_eq!(state.open.len(), 1, "deferred nằm trong open: {state:?}");
        assert_eq!(review_gate_block(&state, true, None, 0), None);
        let note = review_gate_block(&state, false, None, 0).expect("bounce");
        assert!(note.contains("F1"), "{note}");
    }

    #[test]
    fn bounce_cap_is_two() {
        assert_eq!(MAX_REVIEW_BOUNCES, 2);
        let items = vec![user_item(1, TASK_TEXT)];
        let state = analyze_review(&items, &turn());
        assert!(review_gate_block(&state, false, None, 0).is_some());
        assert!(review_gate_block(&state, false, None, 1).is_some());
        // Hết 2 lượt: luôn cho kết thúc dù khóa khác (finding mới xuất hiện).
        assert_eq!(review_gate_block(&state, false, None, 2), None);
        assert_eq!(review_gate_block(&state, false, Some("other-key"), 2), None);

        let marker = marker_text(
            ReviewVerdict::FixFirst,
            vec![finding("1", "Critical", "src/a.rs")],
            false,
        );
        let state = analyze_review(&reviewed_items(&marker), &turn());
        assert_eq!(review_gate_block(&state, false, Some("other-key"), 2), None);
    }

    #[test]
    fn ready_marker_is_stale_after_later_edit_and_invalid_never_ready() {
        // Ready sạch: không chặn.
        let marker = marker_text(ReviewVerdict::Ready, vec![], false);
        let state = analyze_review(&reviewed_items(&marker), &turn());
        assert_eq!(state.class, ReviewGateClass::Ready);
        assert_eq!(state.review_id.as_deref(), Some("rev-3"));
        assert_eq!(review_gate_block(&state, false, None, 0), None);

        // Edit sau review ready → stale, chặn và đòi re-review.
        let mut items = reviewed_items(&marker);
        items.push((
            6,
            call("e1", "edit", serde_json::json!({"path": "src/other.rs"})),
        ));
        items.push((7, result("e1", "edit", "ok", false)));
        let state = analyze_review(&items, &turn());
        assert_eq!(state.class, ReviewGateClass::Stale);
        let note = review_gate_block(&state, false, None, 0).expect("bounce");
        assert!(note.contains("stale"), "{note}");
        assert!(note.contains("`request_review`"), "{note}");
        assert_eq!(
            analyze_turn(&items, &turn()).review.class,
            ReviewGateClass::Stale
        );

        // Timeout: verdict invalid, never ready.
        let marker = marker_text(ReviewVerdict::Invalid, vec![], true);
        let state = analyze_review(&reviewed_items(&marker), &turn());
        assert_eq!(state.class, ReviewGateClass::Invalid);
        assert_eq!(state.verdict, ReviewVerdict::Invalid);
        let note = review_gate_block(&state, false, None, 0).expect("bounce");
        assert!(note.contains("no usable verdict"), "{note}");
        assert!(note.contains("timed out"), "{note}");

        // Kết quả không có marker parse được cũng là invalid.
        let state = analyze_review(
            &reviewed_items("request_review failed: no subagent service is installed"),
            &turn(),
        );
        assert_eq!(state.class, ReviewGateClass::Invalid);
        assert!(review_gate_block(&state, false, None, 0).is_some());
    }

    #[test]
    fn latest_review_supersedes_older_and_minor_is_not_open() {
        let fix = marker_text(
            ReviewVerdict::FixFirst,
            vec![finding("1", "Critical", "src/a.rs")],
            false,
        );
        let ready = ReviewMarker {
            rev: 4,
            verdict: ReviewVerdict::Ready,
            findings: vec![finding("1", "Minor", "src/a.rs")],
            dropped: 0,
            pre_existing: 0,
            timeout: false,
            raw: None,
        }
        .render_line();
        let mut items = reviewed_items(&fix);
        items.push((
            6,
            call(
                "rev2",
                "request_review",
                serde_json::json!({"since": "rev-3"}),
            ),
        ));
        items.push((7, result("rev2", "request_review", &ready, false)));
        let state = analyze_review(&items, &turn());
        assert_eq!(state.class, ReviewGateClass::Ready);
        assert_eq!(state.review_id.as_deref(), Some("rev-4"));
        assert_eq!(state.last_review_seq, Some(7));
        assert!(state.open.is_empty(), "Minor không bao giờ mở: {state:?}");
        assert_eq!(review_gate_block(&state, false, None, 0), None);
    }

    #[test]
    fn parse_rulings_grammar_edges() {
        let rulings = parse_rulings(
            "REVIEW RULING F1: false-positive because \"a long enough verbatim quote\"\n\
             REVIEW RULING F2: fixed-by `cargo test`\n\
             REVIEW RULING F3: deferred: later\n\
             REVIEW RULING F4: deferred:\n\
             REVIEW RULING X9: deferred: bad id\n\
             REVIEW RULING F5: whatever: nope\n\
             just prose REVIEW RULING F6: deferred: not at line start (still parsed)",
        );
        let ids: Vec<&str> = rulings.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, vec!["F1", "F2", "F3", "F6"]);
        assert_eq!(
            rulings[0].kind,
            ReviewRulingKind::FalsePositive {
                quote: "a long enough verbatim quote".to_string()
            }
        );
        assert_eq!(
            rulings[1].kind,
            ReviewRulingKind::FixedBy {
                command: "cargo test".to_string()
            }
        );
        assert_eq!(
            review_skipped_reason("REVIEW SKIPPED:\nREVIEW SKIPPED: out of time"),
            Some("out of time".to_string())
        );
        assert_eq!(review_skipped_reason("nothing here"), None);
    }

    // --- M4 P4.3: budget block đầy đủ + ledger lệnh đầy đủ -----------------

    #[test]
    fn budget_block_includes_context_pressure() {
        let block = budget_block_full(&BudgetBlockInput {
            step: 60,
            max_steps: 100,
            stale_count: 1,
            minutes_left: Some(20),
            context_tokens: Some(121_400),
            compact_tokens: Some(130_000),
            masked_count: 3,
            hard_bounces: 2,
            soft_bounces: 1,
        })
        .expect("block at step 60");
        assert!(block.contains("Context: ~121k est. tokens"), "{block}");
        assert!(block.contains("compact at 130k"), "{block}");
        assert!(block.contains("3 masked result(s)"), "{block}");
        assert!(block.contains("bounces: hard 2, soft 1"), "{block}");
        assert!(block.contains("Stale: 1 edited files"), "{block}");
        // Đường cũ không có trường phụ: giữ nguyên byte cũ.
        let legacy = budget_block(60, 100, 1, Some(20)).expect("legacy block");
        assert!(!legacy.contains("Context:"), "{legacy}");
        assert!(
            legacy.starts_with("<budget>Step 60/100. Phase: IMPLEMENT."),
            "{legacy}"
        );
    }

    #[test]
    fn candidate_select_apply_counts_as_edit() {
        let items = vec![
            (
                1,
                call(
                    "c1",
                    "run_command",
                    serde_json::json!({"command": "cargo test"}),
                ),
            ),
            (
                2,
                result("c1", "run_command", "exit code: 0; 1.0s; 1 byte\nok", false),
            ),
            (
                3,
                call(
                    "s1",
                    "candidate_select",
                    serde_json::json!({"candidates": [], "apply": true}),
                ),
            ),
            (
                4,
                result(
                    "s1",
                    "candidate_select",
                    "<untrusted source=\"tool:candidate_select\">\nA ...\nCANDIDATE_SELECT winner=A\nCANDIDATE_SELECT applied=src/a.rs, src/b.rs\n</untrusted>",
                    false,
                ),
            ),
            (
                5,
                call(
                    "s2",
                    "candidate_select",
                    serde_json::json!({"candidates": []}),
                ),
            ),
            (
                6,
                result(
                    "s2",
                    "candidate_select",
                    "CANDIDATE_SELECT winner=A\nCANDIDATE_SELECT applied=\n",
                    false,
                ),
            ),
        ];
        assert_eq!(
            session_edited_paths(&items),
            vec![("src/a.rs".to_string(), 4), ("src/b.rs".to_string(), 4)]
        );
        // Lần chạy xanh trước apply thành stale.
        assert_eq!(stale_paths(&items, &turn()), vec!["src/a.rs", "src/b.rs"]);
    }

    #[test]
    fn ledger_joins_run_tests_and_run_probe() {
        let probe = "python /tmp/repro.py";
        let items = vec![
            (
                1,
                call(
                    "t1",
                    "run_tests",
                    serde_json::json!({"path": "tests/test_x.py"}),
                ),
            ),
            (
                2,
                result(
                    "t1",
                    "run_tests",
                    "<untrusted source=\"tool:run_tests\">\nexit code: 1\ncommand: python -m pytest tests/test_x.py -q --tb=short\nTESTS: 1 failed\n</untrusted>",
                    true,
                ),
            ),
            (
                3,
                call("p1", "run_probe", serde_json::json!({"probe": probe})),
            ),
            (
                4,
                result(
                    "p1",
                    "run_probe",
                    "<untrusted source=\"tool:run_probe\">\nexit code: 0\ncommand: python /tmp/repro.py\nverdict: RED_THEN_GREEN (fixed) — done\nexpect: red_then_green\npristine exit: 1 (tree: /opt/windagent/pristine)\ncurrent exit: 0 (tree: /work)\n</untrusted>",
                    false,
                ),
            ),
            (
                5,
                call("p2", "run_probe", serde_json::json!({"probe": probe})),
            ),
            (
                6,
                result(
                    "p2",
                    "run_probe",
                    "exit code: 1\ncommand: python /tmp/repro.py\nverdict: PRISTINE_UNAVAILABLE (no tree) — x",
                    true,
                ),
            ),
        ];
        let entries = verification_entries(&items, &turn());
        assert_eq!(entries.len(), 2, "{entries:?}");
        assert_eq!(entries[0].source, VerificationSource::RunTests);
        assert_eq!(
            entries[0].command,
            "python -m pytest tests/test_x.py -q --tb=short"
        );
        assert_eq!(entries[0].exit_code, Some(1));
        assert_eq!(
            entries[1].source,
            VerificationSource::RunProbe {
                phase: ProbePhase::Current
            }
        );
        assert_eq!(entries[1].command, probe);
        assert!(entries[1].is_green());

        // Bằng chứng hàng có thêm lần đỏ trên cây gốc, đứng trước Current.
        let evidence = session_evidence_entries(&items);
        assert_eq!(evidence.len(), 3, "{evidence:?}");
        assert_eq!(
            evidence[1].source,
            VerificationSource::RunProbe {
                phase: ProbePhase::Pristine
            }
        );
        assert_eq!(evidence[1].exit_code, Some(1));
        assert_eq!(evidence[2].exit_code, Some(0));
        // Lần đỏ trên cây gốc không bao giờ vào ledger kiểm chứng của cây hiện tại.
        assert!(
            session_verification_entries(&items)
                .iter()
                .all(|entry| !matches!(
                    entry.source,
                    VerificationSource::RunProbe {
                        phase: ProbePhase::Pristine
                    }
                ))
        );
    }

    #[test]
    fn ledger_keeps_full_command_and_render_truncates() {
        let long = format!("cargo test --lib {}", "x".repeat(300));
        let items = vec![
            (
                1,
                call("c1", "run_command", serde_json::json!({"command": long})),
            ),
            (
                2,
                result("c1", "run_command", "exit code: 0; 1.0s; 1 byte\nok", false),
            ),
        ];
        let entries = verification_entries(&items, &turn());
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].command.chars().count(),
            long.chars().count(),
            "storage must keep the full command"
        );
        assert_eq!(
            render_command(&entries[0].command).chars().count(),
            MAX_COMMAND_CHARS,
            "render truncates to the display cap"
        );
    }
}
