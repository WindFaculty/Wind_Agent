//! Pure projections from durable rows onto the desktop DTOs.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::dto::*;
use wind_kernel::{SessionId, Timestamp};
use wind_model::domain::ContentBlock;

const PREVIEW_CHARS: usize = 140;
const SUMMARY_CHARS: usize = 200;
const LOG_MESSAGE_CHARS: usize = 300;

// ---------------------------------------------------------------------------
// Pure mapping helpers
// ---------------------------------------------------------------------------

pub(crate) fn token_totals(usage: &wind_adapters::persistence::UsageTotals) -> TokenTotalsView {
    TokenTotalsView {
        input: usage.input_tokens,
        output: usage.output_tokens,
        cache_read: usage.cache_read_tokens,
        cache_write: usage.cache_write_tokens,
        total: usage.total_tokens,
        cost_usd: usage.cost_usd,
    }
}

pub(crate) fn add_usage(
    totals: &mut TokenTotalsView,
    row: &wind_adapters::persistence::ModelUsageRow,
) {
    totals.input = sum(totals.input, row.input_tokens);
    totals.output = sum(totals.output, row.output_tokens);
    totals.cache_read = sum(totals.cache_read, row.cache_read_tokens);
    totals.cache_write = sum(totals.cache_write, row.cache_write_tokens);
    totals.total = sum(totals.total, row.total_tokens);
    totals.cost_usd = sum_f64(totals.cost_usd, row.cost_usd);
}

pub(crate) fn sum(base: Option<u64>, value: Option<u64>) -> Option<u64> {
    match (base, value) {
        (Some(base), Some(value)) => Some(base.saturating_add(value)),
        (Some(base), None) => Some(base),
        (None, Some(value)) => Some(value),
        (None, None) => None,
    }
}

pub(crate) fn sum_f64(base: Option<f64>, value: Option<f64>) -> Option<f64> {
    match (base, value) {
        (Some(base), Some(value)) => Some(base + value),
        (Some(base), None) => Some(base),
        (None, Some(value)) => Some(value),
        (None, None) => None,
    }
}

pub(crate) fn runtime_state_from_session(state: &str) -> &'static str {
    match state {
        "CREATED" => "INITIAL",
        "ACTIVE" => "RUNNING",
        "PAUSED" => "PAUSED",
        "COMPLETED" => "COMPLETED",
        "CANCELLED" => "CANCELLED",
        "FAILED" => "FAILED",
        // The `sessions.state` CHECK constraint makes this unreachable; the
        // fallback stays a named state rather than a panic on a legacy row.
        _ => "INITIAL",
    }
}

pub(crate) fn runtime_state_from_task(state: &str) -> String {
    match state {
        "PAUSED" => "PAUSED".to_string(),
        "BLOCKED" | "WAITING_APPROVAL" | "WAITING_CHILDREN" => "WAITING".to_string(),
        "COMPLETED" => "COMPLETED".to_string(),
        "FAILED" => "FAILED".to_string(),
        "CANCELLED" => "CANCELLED".to_string(),
        "PENDING" | "QUEUED" | "CLAIMED" | "RUNNING" | "READY" | "VERIFYING" | "RETRY_PENDING" => {
            "RUNNING".to_string()
        }
        _ => "INITIAL".to_string(),
    }
}

pub(crate) fn is_terminal_task(state: &str) -> bool {
    matches!(state, "COMPLETED" | "FAILED" | "CANCELLED")
}

pub(crate) fn role_name(role: &str) -> String {
    let mut chars = role.chars();
    let title = match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => role.to_string(),
    };
    format!("{title} Agent")
}

pub(crate) fn session_title(session: &SessionId) -> String {
    let raw = session.as_str();
    let short: String = raw.chars().take(12).collect();
    format!("Session {short}")
}

pub(crate) fn message_preview(row: &wind_adapters::persistence::TurnMessageRow) -> Option<String> {
    let blocks = parse_blocks(&row.blocks_json)?;
    let text = blocks.iter().find_map(|block| match block {
        ContentBlock::Text { text } => Some(text.clone()),
        _ => None,
    })?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(truncate_chars(trimmed, PREVIEW_CHARS))
}

pub(crate) fn parse_blocks(blocks_json: &str) -> Option<Vec<ContentBlock>> {
    serde_json::from_str(blocks_json).ok()
}

#[derive(Default)]
pub(crate) struct ToolIndex {
    /// Effective provider call id -> canonical call id.
    pub(crate) by_provider: BTreeMap<String, String>,
    /// Canonical call id -> (tool name, ok, duration ms).
    pub(crate) by_call: BTreeMap<String, (String, Option<bool>, Option<u64>)>,
}

pub(crate) fn render_message(
    row: &wind_adapters::persistence::TurnMessageRow,
    model: Option<String>,
    index: &ToolIndex,
) -> AgentMessageView {
    let parts = match parse_blocks(&row.blocks_json) {
        Some(blocks) => blocks
            .iter()
            .filter_map(|block| render_part(block, index))
            .collect(),
        None => Vec::new(),
    };
    AgentMessageView {
        id: row.message_id.clone(),
        session_id: row.session_id.as_str().to_string(),
        role: row.role.clone(),
        at: row.created_at.unix_millis(),
        phase: if row.partial { "streaming" } else { "final" }.to_string(),
        parts,
        // Per-message token counts are not durable (ADR-008: deltas are
        // transient); the turn-level aggregate lives in `agent_usage_get`.
        model,
        tokens: None,
        attachments: Vec::new(),
    }
}

pub(crate) fn render_part(block: &ContentBlock, index: &ToolIndex) -> Option<MessagePartView> {
    match block {
        ContentBlock::Text { text } => Some(MessagePartView::Text { text: text.clone() }),
        ContentBlock::Reasoning { text } => Some(MessagePartView::Thinking { text: text.clone() }),
        ContentBlock::ToolCall {
            provider_call_id,
            tool_name,
            arguments,
        } => {
            let call_id = provider_call_id
                .clone()
                .unwrap_or_else(|| format!("call_{tool_name}"));
            Some(MessagePartView::ToolCall {
                call_id,
                tool: tool_name.clone(),
                summary: bounded_json(arguments),
                // A model tool call carries no risk class; the operation row
                // does, and it is surfaced by `agent_tools_list`.
                risk: None,
            })
        }
        ContentBlock::ToolResult {
            tool_call_id,
            content,
        } => {
            let canonical = index
                .by_provider
                .get(tool_call_id)
                .cloned()
                .unwrap_or_else(|| tool_call_id.clone());
            let (tool, ok, duration_ms) = index.by_call.get(&canonical)?;
            Some(MessagePartView::ToolResult {
                call_id: tool_call_id.clone(),
                tool: tool.clone(),
                // Unresolvable results are dropped, never rendered with an
                // invented `ok`.
                ok: (*ok)?,
                summary: truncate_chars(content, SUMMARY_CHARS),
                duration_ms: *duration_ms,
            })
        }
    }
}

pub(crate) fn bounded_json(value: &Value) -> String {
    let text = serde_json::to_string(value).unwrap_or_default();
    truncate_chars(&text, SUMMARY_CHARS)
}

pub(crate) fn truncate_chars(text: &str, max: usize) -> String {
    let redacted = wind_platform::observability::redact_text(text);
    let collapsed = redacted.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max {
        return collapsed;
    }
    let mut out: String = collapsed.chars().take(max).collect();
    out.push_str("...");
    out
}

pub(crate) fn tool_ok(state: &str) -> Option<bool> {
    match state {
        "SUCCEEDED" => Some(true),
        "FAILED" | "DENIED" | "CANCELLED" => Some(false),
        _ => None,
    }
}

pub(crate) fn tool_risk(side_effect_class: &str) -> Option<String> {
    match side_effect_class {
        "READ_ONLY" => Some("low".to_string()),
        "WORKSPACE_MUTATION" | "PROCESS" => Some("medium".to_string()),
        "NETWORK" | "EXTERNAL_SIDE_EFFECT" => Some("high".to_string()),
        _ => None,
    }
}

pub(crate) fn tool_view(
    session: &SessionId,
    row: &wind_adapters::persistence::ToolOperationRow,
) -> ToolInvocationView {
    let summary = match row.error_message_safe.as_deref() {
        Some(error) => format!(
            "{} · {}",
            truncate_chars(&row.arguments_json, PREVIEW_CHARS),
            error
        ),
        None => truncate_chars(&row.arguments_json, PREVIEW_CHARS),
    };
    ToolInvocationView {
        id: row.operation_id.as_str().to_string(),
        session_id: session.as_str().to_string(),
        subagent_id: row.task_id.as_ref().map(|task| task.as_str().to_string()),
        tool: row.tool_id.clone(),
        started_at: row.created_at.unix_millis(),
        ended_at: row.finished_at.map(Timestamp::unix_millis),
        ok: tool_ok(row.state.as_str()),
        summary,
        risk: tool_risk(&row.side_effect_class),
        approved_by: match row.policy_outcome.as_deref() {
            Some("ASK") => Some("user".to_string()),
            Some("ALLOW") => Some("policy".to_string()),
            _ => None,
        },
    }
}

pub(crate) fn log_entry(
    session: &SessionId,
    event: &wind_adapters::persistence::EventRow,
) -> LogEntryView {
    LogEntryView {
        seq: event.sequence,
        session_id: session.as_str().to_string(),
        at: event.occurred_at.unix_millis(),
        level: log_level(&event.kind).to_string(),
        source: event
            .kind
            .split('.')
            .next()
            .unwrap_or("runtime")
            .to_string(),
        message: truncate_chars(
            &format!("{} {}", event.kind, event.payload),
            LOG_MESSAGE_CHARS,
        ),
    }
}

pub(crate) fn log_level(kind: &str) -> &'static str {
    if kind.contains("failed") || kind.contains("error") {
        "error"
    } else if kind.contains("cancel")
        || kind.contains("denied")
        || kind.contains("blocked")
        || kind.contains("waiting")
        || kind.contains("approval")
        || kind.contains("degraded")
    {
        "warn"
    } else if kind.contains("created")
        || kind.contains("started")
        || kind.contains("completed")
        || kind.contains("submitted")
    {
        "info"
    } else {
        "debug"
    }
}

pub(crate) fn nest_nodes(flat: Vec<SubAgentNodeView>) -> Vec<SubAgentNodeView> {
    let ids: BTreeSet<String> = flat.iter().map(|node| node.id.clone()).collect();
    let mut children: BTreeMap<String, Vec<SubAgentNodeView>> = BTreeMap::new();
    let mut roots: Vec<SubAgentNodeView> = Vec::new();
    for mut node in flat {
        match node.parent_id.clone() {
            Some(parent) if ids.contains(&parent) => {
                children.entry(parent).or_default().push(node);
            }
            _ => {
                node.parent_id = None;
                roots.push(node);
            }
        }
    }
    fn attach(
        mut node: SubAgentNodeView,
        children: &mut BTreeMap<String, Vec<SubAgentNodeView>>,
    ) -> SubAgentNodeView {
        let nested = children
            .remove(&node.id)
            .unwrap_or_default()
            .into_iter()
            .map(|child| attach(child, children))
            .collect();
        node.children = nested;
        node
    }
    roots
        .into_iter()
        .map(|root| attach(root, &mut children))
        .collect()
}

pub(crate) fn flatten_nodes(nodes: &[SubAgentNodeView]) -> Vec<SubAgentNodeView> {
    let mut out = Vec::new();
    for node in nodes {
        out.push(node.clone());
        out.extend(flatten_nodes(&node.children));
    }
    out
}
