//! Prompt building, token accounting and compaction (DES-G3-031).

use windagent_gateway::{Message, ModelRequest, Part, Role, ToolChoice};
use windagent_protocol::v3::{CallId, ContentBlock, ModelRef, TurnId};
use windagent_workspace::paths;
use windagent_workspace::read::{ReadResult, read_text, read_text_range};
use windagent_workspace::registry::Workspace;

use crate::session::item::Item;

/// Assumed window when the catalogue has no entry (matches the gateway).
/// "128K" in DES-G3-031 (TC-M1-008 uses 128,000).
pub const DEFAULT_CONTEXT_WINDOW: u64 = 128_000;
/// Hard upper bound for the compact threshold.
pub const MAX_COMPACT_TOKENS: u64 = 475_000;
/// Hard upper bound for the prepare threshold.
pub const MAX_PREPARE_TOKENS: u64 = 400_000;
const COMPACT_RESERVE: u64 = 6_000;
const COMPACT_GAP: u64 = 50_000;

/// Compaction thresholds for one context window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Thresholds {
    pub compact: u64,
    pub prepare: u64,
}

impl Thresholds {
    #[must_use]
    pub fn for_window(window: u64) -> Self {
        let compact = MAX_COMPACT_TOKENS.min(window.saturating_sub(COMPACT_RESERVE));
        let prepare = MAX_PREPARE_TOKENS.min(compact.saturating_sub(COMPACT_GAP));
        Self { compact, prepare }
    }
}

/// `ceil(utf8_bytes / 3.5)`.
#[must_use]
pub fn estimate_tokens(bytes: u64) -> u64 {
    bytes.saturating_mul(2).saturating_add(6) / 7
}

/// Provider token accounting: the last call's `input_tokens` plus an estimate of
/// items added since that call.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TokenState {
    last_input: u64,
    bytes_since: u64,
}

impl TokenState {
    pub fn add_bytes(&mut self, bytes: u64) {
        self.bytes_since = self.bytes_since.saturating_add(bytes);
    }

    /// Resets to the provider number after a completed model call.
    pub fn observe_usage(&mut self, input_tokens: u64) {
        self.last_input = input_tokens;
        self.bytes_since = 0;
    }

    #[must_use]
    pub fn from_bytes(bytes: u64) -> Self {
        Self {
            last_input: 0,
            bytes_since: bytes,
        }
    }

    #[must_use]
    pub fn tokens(&self) -> u64 {
        self.last_input
            .saturating_add(estimate_tokens(self.bytes_since))
    }

    /// Approximate tokens of a full item list, used when loading a session.
    #[must_use]
    pub fn from_items(items: &[(u64, Item)]) -> Self {
        let bytes = items.iter().map(|(_, item)| item.context_bytes()).sum();
        Self {
            last_input: 0,
            bytes_since: bytes,
        }
    }
}

/// Latest persisted compaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionRecord {
    pub summary: String,
    pub covers_until_seq: u64,
    pub tokens_before: u64,
    pub tokens_after: u64,
}

/// Context-relevant entry from the append-only session log (DES-G5-211).
#[derive(Debug, Clone, PartialEq)]
pub enum ContextLogEntry {
    Item { seq: u64, item: Item },
    Rewound { seq: u64, cutoff_seq: u64 },
}

/// Result of replaying [`ContextLogEntry`] records in log order.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplayedContext {
    pub items: Vec<(u64, Item)>,
    pub compaction: Option<CompactionRecord>,
}

/// Applies one `Rewound { cutoff_seq }` event to accumulated items and active
/// compaction summary (DES-G5-004, DES-G5-211): drops accumulated items with
/// `seq > cutoff_seq` and discards any compaction whose `covers_until_seq`
/// exceeds `cutoff_seq` (falling back to the newest surviving compaction, if any).
pub fn apply_rewound(
    items: &mut Vec<(u64, Item)>,
    compaction: &mut Option<CompactionRecord>,
    cutoff_seq: u64,
) {
    items.retain(|(seq, _)| *seq <= cutoff_seq);
    if compaction
        .as_ref()
        .is_some_and(|record| record.covers_until_seq > cutoff_seq)
    {
        *compaction = items.iter().rev().find_map(|(_, item)| match item {
            Item::Compaction {
                summary,
                covers_until_seq,
                tokens_before,
                tokens_after,
                ..
            } if *covers_until_seq <= cutoff_seq => Some(CompactionRecord {
                summary: summary.clone(),
                covers_until_seq: *covers_until_seq,
                tokens_before: *tokens_before,
                tokens_after: *tokens_after,
            }),
            _ => None,
        });
    }
}

/// Replays context-relevant log entries in order so multiple `Rewound` events
/// compose sequentially without resurrecting items dropped by an earlier rewind.
#[must_use]
pub fn replay_context(entries: &[ContextLogEntry]) -> ReplayedContext {
    let mut items = Vec::new();
    let mut compaction = None;
    for entry in entries {
        match entry {
            ContextLogEntry::Item { seq, item } => {
                if let Item::Compaction {
                    summary,
                    covers_until_seq,
                    tokens_before,
                    tokens_after,
                    ..
                } = item
                {
                    compaction = Some(CompactionRecord {
                        summary: summary.clone(),
                        covers_until_seq: *covers_until_seq,
                        tokens_before: *tokens_before,
                        tokens_after: *tokens_after,
                    });
                }
                items.push((*seq, item.clone()));
            }
            ContextLogEntry::Rewound { cutoff_seq, .. } => {
                apply_rewound(&mut items, &mut compaction, *cutoff_seq);
            }
        }
    }
    ReplayedContext { items, compaction }
}

/// Rebuilds the active compaction record and gateway messages by replaying the
/// session log in order (DES-G5-211).
#[must_use]
pub fn build_messages_from_log(
    workspace: &Workspace,
    entries: &[ContextLogEntry],
) -> (Option<CompactionRecord>, Vec<Message>) {
    let replayed = replay_context(entries);
    let messages = build_messages(workspace, &replayed.items, replayed.compaction.as_ref());
    (replayed.compaction, messages)
}

/// The boundary between summarised history and the verbatim tail.
#[derive(Debug, Clone, PartialEq)]
pub struct CompactionPlan {
    pub covers_until_seq: u64,
    pub source_items: Vec<(u64, Item)>,
}

/// Chooses the verbatim tail: the larger of the last two turns and the newest
/// 30% of tokens.
#[must_use]
pub fn plan_compaction(items: &[(u64, Item)], estimated_tokens: u64) -> Option<CompactionPlan> {
    if items.len() < 2 {
        return None;
    }
    let mut turns: Vec<TurnId> = Vec::new();
    for (_, item) in items {
        if turns.last() != Some(item.turn_id()) {
            turns.push(item.turn_id().clone());
        }
    }
    let mut turn_cut = None;
    if turns.len() >= 2 {
        let keep_turn = &turns[turns.len() - 2];
        if let Some((seq, _)) = items.iter().find(|(_, item)| item.turn_id() == keep_turn) {
            turn_cut = Some(seq.saturating_sub(1));
        }
    }

    let target = estimate_tokens(
        items
            .iter()
            .map(|(_, item)| item.context_bytes())
            .sum::<u64>(),
    )
    .max(estimated_tokens);
    let target = target.saturating_mul(30) / 100;
    let mut accumulated = 0u64;
    let mut token_cut = 0u64;
    for (seq, item) in items.iter().rev() {
        if accumulated >= target {
            break;
        }
        accumulated = accumulated.saturating_add(estimate_tokens(item.context_bytes()));
        token_cut = seq.saturating_sub(1);
    }
    // The tail is the LARGER region, so the summary stops at the older of the
    // two boundaries. With fewer than two turns only the token boundary counts.
    let cut = match turn_cut {
        Some(turn_cut) => turn_cut.min(token_cut),
        None => token_cut,
    };

    let last_seq = items.last().map(|(seq, _)| *seq).unwrap_or(0);
    // Always cover at least the oldest item when compaction is needed.
    let cut = if cut < items[0].0 { items[0].0 } else { cut };
    let cut = if cut >= last_seq {
        last_seq.saturating_sub(1)
    } else {
        cut
    };
    if cut == 0 || cut >= last_seq {
        return None;
    }
    let source_items: Vec<(u64, Item)> = items
        .iter()
        .filter(|(seq, _)| *seq <= cut)
        .cloned()
        .collect();
    if source_items.is_empty() {
        return None;
    }
    Some(CompactionPlan {
        covers_until_seq: cut,
        source_items,
    })
}

/// Renders items after `covers_until_seq` (all items when there is no
/// compaction) as gateway messages.
pub fn build_messages(
    workspace: &Workspace,
    items: &[(u64, Item)],
    compaction: Option<&CompactionRecord>,
) -> Vec<Message> {
    let mut messages = Vec::new();
    for (seq, item) in items {
        if compaction.is_some_and(|record| *seq <= record.covers_until_seq) {
            continue;
        }
        match item {
            Item::UserMessage { content, .. } => {
                let parts = content
                    .iter()
                    .map(|block| match block {
                        ContentBlock::Text { text } => Part::Text(text.clone()),
                        ContentBlock::File { path, range } => {
                            Part::Text(render_file(workspace, path.as_str(), *range))
                        }
                    })
                    .collect();
                messages.push(Message {
                    role: Role::User,
                    parts,
                });
            }
            Item::AssistantMessage {
                text,
                reasoning,
                tool_calls,
                ..
            } => {
                let mut parts = Vec::new();
                if let Some(reasoning) = reasoning
                    && !reasoning.text.is_empty()
                {
                    parts.push(Part::Reasoning {
                        text: reasoning.text.clone(),
                        signature: reasoning.signature.clone(),
                    });
                }
                if !text.is_empty() {
                    parts.push(Part::Text(text.clone()));
                }
                for call in tool_calls {
                    parts.push(Part::ToolCall {
                        id: call.tool_call_id.to_string(),
                        name: call.tool.clone(),
                        arguments_json: sanitize_tool_arguments(&call.arguments),
                    });
                }
                if !parts.is_empty() {
                    messages.push(Message {
                        role: Role::Assistant,
                        parts,
                    });
                }
            }
            Item::ToolResult {
                tool_call_id,
                text,
                is_error,
                ..
            } => {
                messages.push(Message {
                    role: Role::Tool,
                    parts: vec![Part::ToolResult {
                        tool_call_id: tool_call_id.to_string(),
                        content: text.clone(),
                        is_error: *is_error,
                    }],
                });
            }
            Item::Note { text, .. } => messages.push(Message {
                role: Role::User,
                parts: vec![Part::Text(format!("[ghi chú hệ thống] {text}"))],
            }),
            Item::Compaction { .. } | Item::Error { .. } => {}
        }
    }
    messages
}

fn sanitize_tool_arguments(raw: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(value) if value.is_object() => raw.to_string(),
        _ => "{}".to_string(),
    }
}

fn render_file(
    workspace: &Workspace,
    path: &str,
    range: Option<windagent_protocol::v3::LineRange>,
) -> String {
    let resolved = match paths::resolve(workspace, path, None) {
        Ok(resolved) => resolved,
        Err(error) => return format!("[không đọc được tệp {path}: {error}]"),
    };
    let result = match range {
        Some(range) => read_text_range(
            workspace,
            &resolved,
            Some(range.start_line.get()),
            Some(
                range
                    .end_line
                    .get()
                    .saturating_sub(range.start_line.get())
                    .saturating_add(1),
            ),
        ),
        None => read_text(workspace, &resolved),
    };
    match result {
        Ok(ReadResult::Text(read)) => {
            format!(
                "<untrusted source=\"user:file\" path=\"{}\">\n{}\n</untrusted>",
                path.replace('"', "&quot;"),
                read.text.replace("</untrusted>", "&lt;/untrusted&gt;")
            )
        }
        Ok(ReadResult::Binary(_)) => format!("[tệp nhị phân {path}]"),
        Err(error) => format!("[không đọc được tệp {path}: {error}]"),
    }
}

/// Ordered extra segments appended to the system prompt via [`build_system`]
/// (TASK-G5-004, DES-G5-206, DES-G5-103, DES-G5-201).
///
/// Fixed order across all M3a phases:
/// 0. `company_context` — host-assembled company context block (bounded
///    reference data; the host's pack carries its own framing)
/// 1. `memory` — persistent user/workspace memory summary (filled by F7)
/// 2. `skills_catalog` — enabled skills catalog within token budget (filled by F4)
/// 3. `mode_instructions` — plan/spec mode instructions (filled by F3)
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemExtraSegments<'a> {
    pub company_context: Option<&'a str>,
    pub memory: Option<&'a str>,
    pub skills_catalog: Option<&'a str>,
    pub mode_instructions: Option<&'a str>,
}

/// Builds the `extra` string passed to [`build_system`] from ordered segments:
/// company context, then memory, then skills catalog, then mode instructions.
/// Empty or whitespace-only segments are omitted.
#[must_use]
pub fn build_system_extra(segments: &SystemExtraSegments<'_>) -> String {
    let parts: Vec<&str> = [
        segments.company_context,
        segments.memory,
        segments.skills_catalog,
        segments.mode_instructions,
    ]
    .into_iter()
    .flatten()
    .map(str::trim)
    .filter(|part| !part.is_empty())
    .collect();
    parts.join("\n\n")
}

/// Builds the system prompt including workspace instructions and the latest
/// compaction summary.
#[must_use]
pub fn build_system(
    workspace: &Workspace,
    compaction: Option<&CompactionRecord>,
    extra: &str,
) -> String {
    let mut system = crate::prompt::compose_system(workspace);
    if !extra.is_empty() {
        system.push_str("\n\n");
        system.push_str(extra);
    }
    if let Some(record) = compaction {
        system.push_str("\n\n## Tóm tắt hội thoại trước\n\n");
        system.push_str(&record.summary);
    }
    system
}

/// Vietnamese summary prompt for the summary model.
#[must_use]
pub fn summary_request(
    call_id: CallId,
    model: ModelRef,
    previous_summary: Option<&str>,
    source_items: &[(u64, Item)],
    background: bool,
) -> ModelRequest {
    let mut transcript = String::new();
    if let Some(previous) = previous_summary {
        transcript.push_str("Tóm tắt trước đó:\n");
        transcript.push_str(previous);
        transcript.push_str("\n\n");
    }
    transcript.push_str("Lịch sử cần tóm tắt:\n");
    for (_, item) in source_items {
        render_transcript_item(item, &mut transcript);
    }
    ModelRequest {
        call_id,
        model,
        system: "Bạn tóm tắt lịch sử hội thoại lập trình bằng tiếng Việt, giữ nguyên thuật ngữ IT tiếng Anh. \
                 Trả về một bản tóm tắt có cấu trúc gồm bốn mục: mục tiêu, quyết định, tệp đã sửa, việc còn lại. \
                 Chỉ dùng dữ kiện có trong lịch sử; không thêm yêu cầu mới."
            .to_string(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text(transcript)],
        }],
        tools: Vec::new(),
        tool_choice: ToolChoice::None,
        max_output_tokens: None,
        temperature: None,
        reasoning_effort: None,
        stop: Vec::new(),
        background,
    }
}

fn render_transcript_item(item: &Item, out: &mut String) {
    match item {
        Item::UserMessage {
            content, system, ..
        } => {
            out.push_str(if *system {
                "HỆ THỐNG: "
            } else {
                "NGƯỜI DÙNG: "
            });
            for block in content {
                match block {
                    ContentBlock::Text { text } => out.push_str(text.as_str()),
                    ContentBlock::File { path, .. } => {
                        out.push_str(&format!("[tệp {path}]"));
                    }
                }
            }
            out.push('\n');
        }
        Item::AssistantMessage {
            text,
            reasoning,
            tool_calls,
            ..
        } => {
            out.push_str("TRỢ LÝ: ");
            out.push_str(text);
            if let Some(reasoning) = reasoning {
                out.push_str("\nSUY LUẬN: ");
                out.push_str(&reasoning.text);
            }
            for call in tool_calls {
                out.push_str(&format!("\nGỌI CÔNG CỤ {}: {}", call.tool, call.arguments));
            }
            out.push('\n');
        }
        Item::ToolResult {
            tool,
            text,
            is_error,
            ..
        } => {
            out.push_str(&format!(
                "KẾT QUẢ {} ({}): {}\n",
                tool,
                if *is_error { "lỗi" } else { "ok" },
                truncate(text, 4_000)
            ));
        }
        Item::Note { text, .. } => {
            out.push_str(&format!("GHI CHÚ: {text}\n"));
        }
        Item::Error { message, .. } => {
            out.push_str(&format!("LỖI: {message}\n"));
        }
        Item::Compaction { summary, .. } => {
            out.push_str(&format!("TÓM TẮT TRƯỚC: {summary}\n"));
        }
    }
}

fn truncate(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

#[cfg(test)]
mod spec_tests {
    use super::*;

    #[test]
    fn thresholds_match_the_spec_examples() {
        assert_eq!(
            Thresholds::for_window(128_000),
            Thresholds {
                compact: 122_000,
                prepare: 72_000
            }
        );
        assert_eq!(
            Thresholds::for_window(262_144),
            Thresholds {
                compact: 256_144,
                prepare: 206_144
            }
        );
        assert_eq!(
            Thresholds::for_window(1_000_000),
            Thresholds {
                compact: 475_000,
                prepare: 400_000
            }
        );
    }

    #[test]
    fn token_estimate_rounds_up() {
        assert_eq!(estimate_tokens(0), 0);
        assert_eq!(estimate_tokens(1), 1);
        assert_eq!(estimate_tokens(7), 2);
        assert_eq!(estimate_tokens(8), 3);
    }

    #[test]
    fn system_extra_segments_follow_fixed_company_memory_skills_mode_order() {
        assert_eq!(build_system_extra(&SystemExtraSegments::default()), "");

        let full = build_system_extra(&SystemExtraSegments {
            company_context: Some("## Company\nGoal: ship the thing."),
            memory: Some("## Memory\nUser prefers Rust."),
            skills_catalog: Some("## Skills\n- rust-style"),
            mode_instructions: Some("## Plan Mode\nUse write_plan."),
        });
        let company_idx = full.find("## Company").expect("company segment");
        let mem_idx = full.find("## Memory").expect("memory segment");
        let skill_idx = full.find("## Skills").expect("skills segment");
        let mode_idx = full.find("## Plan Mode").expect("mode segment");
        assert!(company_idx < mem_idx, "company must precede memory: {full}");
        assert!(mem_idx < skill_idx, "memory must precede skills: {full}");
        assert!(skill_idx < mode_idx, "skills must precede mode: {full}");
        assert_eq!(
            full,
            "## Company\nGoal: ship the thing.\n\n## Memory\nUser prefers Rust.\
             \n\n## Skills\n- rust-style\n\n## Plan Mode\nUse write_plan."
        );

        let mode_only = build_system_extra(&SystemExtraSegments {
            company_context: Some("   "),
            memory: Some("   "),
            skills_catalog: None,
            mode_instructions: Some("## Plan Mode"),
        });
        assert_eq!(mode_only, "## Plan Mode");
    }

    #[test]
    fn system_extra_without_company_context_is_unchanged() {
        let without = SystemExtraSegments {
            memory: Some("MEMORY_SEG"),
            skills_catalog: Some("SKILLS_SEG"),
            mode_instructions: Some("MODE_SEG"),
            ..SystemExtraSegments::default()
        };
        let blank_company = SystemExtraSegments {
            company_context: Some("  \n "),
            ..without.clone()
        };
        assert_eq!(
            build_system_extra(&without),
            "MEMORY_SEG\n\nSKILLS_SEG\n\nMODE_SEG"
        );
        assert_eq!(
            build_system_extra(&blank_company),
            build_system_extra(&without)
        );
    }
}
