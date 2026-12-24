//! Mô phỏng offline (CT0.2): dựng lại messages của từng lần gọi model từ event
//! log dưới một `ContextPolicy` tùy chọn bằng chính
//! [`windagent_agent_context::window::build_messages_projected`], xuất bảng thành phần byte/token
//! ước lượng và prefix chung giữa hai request liên tiếp.
//!
//! Cách dùng: `ctx-replay [--json] [--workspace <dir>] [--profile ...] ...`.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use windagent_agent_context::window::{RenderedSize as _, ResolvePolicy as _};

use serde::Serialize;
use windagent_agent_api::ContextProfile;
use windagent_disk::ProfileRoot;
use windagent_gateway_api::{ImageSource, Message, ModelRequest, Part, Role, ToolChoice};
use windagent_session_api::log::ContextMeasure;
use windagent_session_api::log::{ContextBreakdown, EventRecord, ModelCallFinished, StoredEvent};
use windagent_session_api::{ContentBlock, SessionMode};
use windagent_session_store::read_log;
use windagent_types::{CallId, ModelId, ModelRef, ProviderId, TurnId};
use windagent_workspace::registry::{Workspace, WorkspaceRegistry};

use windagent_agent_api::context_policy::ContextPolicy;
use windagent_agent_api::item::Item;
use windagent_agent_context::window::{
    CompactionRecord, DEFAULT_CONTEXT_WINDOW, ProjectionLevel, ProjectionState, Thresholds,
    TokenState, apply_rewound, build_messages_projected, measure_request, projected_messages_bytes,
};

const MESSAGE_KEYS: [&str; 7] = [
    "user_text",
    "assistant_text",
    "reasoning",
    "tool_call_arguments",
    "tool_results",
    "images",
    "other",
];

/// `ctx-replay` không truyền cờ `--profile` thì replay dưới autonomous; `auto`
/// theo `ModeChanged` của log (bắt đầu ở `Normal`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ProfileChoice {
    #[default]
    Autonomous,
    Interactive,
    Auto,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub profile: ProfileChoice,
    pub context_window: u64,
    pub prepare: Option<u64>,
    pub compact: Option<u64>,
    pub hard: Option<u64>,
    pub keep_recent_results: Option<u64>,
    pub mask_tranche_bytes: Option<u64>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            profile: ProfileChoice::default(),
            context_window: DEFAULT_CONTEXT_WINDOW,
            prepare: None,
            compact: None,
            hard: None,
            keep_recent_results: None,
            mask_tranche_bytes: None,
        }
    }
}

impl Config {
    /// Chính sách gốc theo mode rồi áp các cờ CLI ghi đè.
    #[must_use]
    pub fn policy_for(&self, mode: SessionMode) -> ContextPolicy {
        let mode = match self.profile {
            ProfileChoice::Autonomous => SessionMode::Autonomous,
            ProfileChoice::Interactive => SessionMode::Normal,
            ProfileChoice::Auto => mode,
        };
        let mut policy = ContextPolicy::from_settings_with_env(None, mode, self.context_window);
        if let Some(value) = self.prepare {
            policy.prepare = Some(value);
        }
        if let Some(value) = self.compact {
            policy.compact = Some(value);
        }
        if let Some(value) = self.hard {
            policy.hard = Some(value);
        }
        if let Some(value) = self.keep_recent_results {
            policy.keep_recent_results = value;
        }
        if let Some(value) = self.mask_tranche_bytes {
            policy.mask_tranche_bytes = value;
        }
        policy
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Args {
    pub json: bool,
    pub workspace: Option<PathBuf>,
    pub config: Config,
    pub inputs: Vec<PathBuf>,
}

/// Đo cơ cấu một request đã dựng lại. Chỉ giữ các khoá message.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CallReport {
    pub call_id: String,
    pub turn_id: String,
    pub seq: u64,
    pub estimated_tokens: u64,
    pub components: BTreeMap<String, ContextMeasure>,
    pub msg_bytes: u64,
    pub total_tokens: u64,
    /// `masked_seqs.len()` — cùng định nghĩa `masked_results` của CT0.1.
    pub masked_results: u64,
    /// `dropped_seqs.len()` — seq đã bị rơi ở L3.
    pub dropped_seqs: usize,
    pub request_bytes: usize,
    pub common_prefix_bytes: usize,
    pub prefix_ratio: f64,
    pub input_tokens: Option<u64>,
    pub orig_msg_bytes: Option<u64>,
    pub orig_total_bytes: Option<u64>,
    pub orig_total_tokens: Option<u64>,
    pub orig_masked_results: Option<u64>,
    pub delta_msg_bytes: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SessionSummary {
    pub calls: usize,
    pub median_prefix_ratio: f64,
    /// Tỉ lệ gộp trên các cặp call liên tiếp:
    /// `sum(common_prefix_bytes) / sum(request_bytes của call trước)`.
    pub aggregate_prefix_ratio: f64,
    pub total_msg_bytes: u64,
    pub total_tokens: u64,
    pub total_masked: u64,
    pub total_dropped_seqs: u64,
    pub breakdown_mismatches: usize,
    /// CT4: số call có `input_tokens` thật từ `model_call_finished`.
    pub usage_calls: usize,
    /// CT4: `input_tokens` lớn nhất trong các call có usage (0 nếu không có).
    pub max_input_tokens: u64,
    /// CT4: số call có `input_tokens` ≥ 60% cửa sổ (`input_tokens * 5 >= window * 3`).
    pub calls_over_60pct: usize,
    /// CT4: số call có `input_tokens` ≥ 75% cửa sổ (`input_tokens * 4 >= window * 3`).
    pub calls_over_75pct: usize,
    /// CT4: số call có `input_tokens` ≥ 87,5% cửa sổ (`input_tokens * 8 >= window * 7`).
    pub calls_over_875pct: usize,
    /// CT4: số call vượt ngưỡng `prepare` của policy: dùng `input_tokens` thật
    /// khi có, không có thì dùng `estimated_tokens`; so `>=`.
    pub calls_over_prepare: usize,
    /// CT4: như `calls_over_prepare` với ngưỡng `compact`.
    pub calls_over_compact: usize,
    /// CT4: như `calls_over_prepare` với ngưỡng `hard`.
    pub calls_over_hard: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SessionReport {
    pub file: String,
    pub session_id: String,
    pub mode: String,
    pub model: Option<String>,
    pub profile: String,
    pub calls: Vec<CallReport>,
    pub summary: SessionSummary,
}

/// Parse tham số dòng lệnh (không gồm tên chương trình). Thiếu input hoặc cờ
/// sai trả lỗi để CLI in usage và exit 2.
pub fn parse_args<I>(args: I) -> Result<Args, String>
where
    I: IntoIterator<Item = OsString>,
{
    let mut iter = args.into_iter().collect::<Vec<_>>().into_iter();
    let mut parsed = Args::default();
    let mut inputs = Vec::new();
    while let Some(arg) = iter.next() {
        let Some(text) = arg.to_str() else {
            return Err("tham số không phải UTF-8 hợp lệ".to_string());
        };
        match text {
            "--json" => parsed.json = true,
            "--workspace" => {
                let value = next_os(&mut iter, "--workspace")?;
                parsed.workspace = Some(PathBuf::from(value));
            }
            "--profile" => {
                let value = next_os(&mut iter, "--profile")?;
                let value = value
                    .to_str()
                    .ok_or_else(|| "giá trị --profile không phải UTF-8".to_string())?;
                parsed.config.profile = match value {
                    "autonomous" => ProfileChoice::Autonomous,
                    "interactive" => ProfileChoice::Interactive,
                    "auto" => ProfileChoice::Auto,
                    other => return Err(format!("--profile không hợp lệ: {other}")),
                };
            }
            "--prepare" => {
                parsed.config.prepare = Some(next_number(&mut iter, text)?);
            }
            "--compact" => {
                parsed.config.compact = Some(next_number(&mut iter, text)?);
            }
            "--hard" => {
                parsed.config.hard = Some(next_number(&mut iter, text)?);
            }
            "--keep-recent" => {
                parsed.config.keep_recent_results = Some(next_number(&mut iter, text)?);
            }
            "--mask-tranche-bytes" => {
                parsed.config.mask_tranche_bytes = Some(next_number(&mut iter, text)?);
            }
            "--context-window" => {
                parsed.config.context_window = next_number(&mut iter, text)?;
            }
            _ if text.starts_with("--") => {
                return Err(format!("tùy chọn không hỗ trợ: {text}"));
            }
            _ => inputs.push(PathBuf::from(arg)),
        }
    }
    if inputs.is_empty() {
        return Err("thiếu tệp hoặc thư mục log".to_string());
    }
    parsed.inputs = inputs;
    Ok(parsed)
}

fn next_os(iter: &mut std::vec::IntoIter<OsString>, flag: &str) -> Result<OsString, String> {
    iter.next()
        .ok_or_else(|| format!("thiếu giá trị cho {flag}"))
}

fn next_number(iter: &mut std::vec::IntoIter<OsString>, flag: &str) -> Result<u64, String> {
    let raw = next_os(iter, flag)?;
    let text = raw
        .to_str()
        .ok_or_else(|| format!("giá trị {flag} không phải UTF-8"))?;
    text.parse::<u64>()
        .map_err(|_| format!("giá trị không hợp lệ cho {flag}: {text}"))
}

pub fn print_usage() {
    eprintln!(
        "usage: ctx-replay [--json] [--workspace <dir>] [--profile autonomous|interactive|auto] [--context-window N] [--prepare N] [--compact N] [--hard N] [--keep-recent N] [--mask-tranche-bytes N] <log.jsonl|dir>..."
    );
    eprintln!(
        "Mặc định --profile autonomous (replay autonomous), --context-window {DEFAULT_CONTEXT_WINDOW}; --profile auto theo ModeChanged trong log (bắt đầu Normal)."
    );
    eprintln!("Không có --workspace: file đính kèm không đọc được và được thay bằng placeholder.");
    eprintln!(
        "Giới hạn offline: chỉ thêm block <workflow> cho call autonomous; budget block theo bước và final-step message của loop không mô phỏng được."
    );
}

/// Mã hoá tất định danh sách message thành mảng byte để tính prefix chung.
#[must_use]
pub fn encode_messages(messages: &[Message]) -> Vec<u8> {
    let mut out = Vec::new();
    for message in messages {
        out.push(match message.role {
            Role::User => 0,
            Role::Assistant => 1,
            Role::Tool => 2,
        });
        for part in &message.parts {
            match part {
                Part::Text(text) => {
                    out.push(0);
                    push_str(&mut out, text);
                }
                Part::Reasoning { text, signature } => {
                    out.push(1);
                    push_str(&mut out, text);
                    match signature {
                        Some(signature) => {
                            out.push(1);
                            push_str(&mut out, signature);
                        }
                        None => out.push(0),
                    }
                }
                Part::ToolCall {
                    id,
                    name,
                    arguments_json,
                } => {
                    out.push(2);
                    push_str(&mut out, id);
                    push_str(&mut out, name);
                    push_str(&mut out, arguments_json);
                }
                Part::ToolResult {
                    tool_call_id,
                    content,
                    is_error,
                } => {
                    out.push(3);
                    push_str(&mut out, tool_call_id);
                    push_str(&mut out, content);
                    out.push(u8::from(*is_error));
                }
                Part::Image { media_type, source } => {
                    out.push(4);
                    push_str(&mut out, media_type);
                    match source {
                        ImageSource::Base64(data) => {
                            out.push(0);
                            push_str(&mut out, data);
                        }
                        ImageSource::Url(url) => {
                            out.push(1);
                            push_str(&mut out, url);
                        }
                    }
                }
            }
        }
    }
    out
}

fn push_str(out: &mut Vec<u8>, value: &str) {
    out.extend_from_slice(&(value.len() as u64).to_le_bytes());
    out.extend_from_slice(value.as_bytes());
}

#[must_use]
pub fn common_prefix_len(first: &[u8], second: &[u8]) -> usize {
    first
        .iter()
        .zip(second.iter())
        .take_while(|(left, right)| left == right)
        .count()
}

fn round4(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0
}

fn signed_delta(replay: u64, original: u64) -> i64 {
    let replay = i64::try_from(replay).unwrap_or(i64::MAX);
    let original = i64::try_from(original).unwrap_or(i64::MAX);
    replay.saturating_sub(original)
}

fn default_model() -> ModelRef {
    ModelRef {
        provider_id: ProviderId::from("replay"),
        model_id: ModelId::from("replay"),
    }
}

struct OpenCall {
    index: usize,
    start_total_item_bytes: u64,
}

#[derive(Clone, Copy)]
struct AssistantCheckpoint {
    item_index: usize,
    tokens_before: TokenState,
    total_before: u64,
}

struct Replay<'a> {
    workspace: &'a Workspace,
    policy: ContextPolicy,
    items: Vec<(u64, Item)>,
    compaction: Option<CompactionRecord>,
    mode: SessionMode,
    model: Option<ModelRef>,
    tokens: TokenState,
    projection: ProjectionState,
    calls: Vec<CallReport>,
    open: HashMap<String, OpenCall>,
    pending_breakdowns: HashMap<String, ContextBreakdown>,
    previous_encoded: Option<Vec<u8>>,
    total_item_bytes: u64,
    last_assistant_checkpoint: Option<AssistantCheckpoint>,
    session_id: String,
}

fn latest_user_prompt(items: &[(u64, Item)]) -> String {
    items
        .iter()
        .rev()
        .find_map(|(_, item)| match item {
            Item::UserMessage {
                content,
                system: false,
                ..
            } => {
                let text = content
                    .iter()
                    .filter_map(|block| match block {
                        ContentBlock::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                Some(text)
            }
            _ => None,
        })
        .unwrap_or_default()
}

impl Replay<'_> {
    fn item_bytes(&self, item: &Item) -> u64 {
        // `Session::complete_item` không cộng byte cho item Error.
        if matches!(item, Item::Error { .. }) {
            0
        } else {
            item.context_bytes_with_workspace(self.workspace, &self.policy)
        }
    }

    fn push_item(&mut self, seq: u64, item: Item) {
        if matches!(item, Item::AssistantMessage { .. }) {
            self.last_assistant_checkpoint = Some(AssistantCheckpoint {
                item_index: self.items.len(),
                tokens_before: self.tokens,
                total_before: self.total_item_bytes,
            });
        }
        let bytes = self.item_bytes(&item);
        self.tokens.add_bytes(bytes);
        self.total_item_bytes = self.total_item_bytes.saturating_add(bytes);
        self.items.push((seq, item));
    }

    fn rebuild_after_rewind(&mut self) {
        // `token_state_for` (trừ fixed overhead offline chưa đo được): sau
        // rewind ước lượng lại theo item còn lại + tóm tắt nén nếu có.
        self.tokens = match self.compaction.as_ref() {
            Some(compaction) => {
                let mut state = TokenState::from_bytes(compaction.summary.len() as u64);
                for (seq, item) in &self.items {
                    if *seq > compaction.covers_until_seq
                        && !matches!(item, Item::Compaction { .. })
                    {
                        state.add_bytes(item.context_bytes());
                    }
                }
                state
            }
            None => TokenState::from_items(&self.items),
        };
        self.total_item_bytes = self
            .items
            .iter()
            .map(|(_, item)| self.item_bytes(item))
            .sum();
        self.last_assistant_checkpoint = None;
    }

    fn start_call(&mut self, seq: u64, call_id: String, turn_id: TurnId) {
        let estimated_tokens = self.tokens.tokens();
        let mut messages = build_messages_projected(
            self.workspace,
            &self.items,
            self.compaction.as_ref(),
            &self.policy,
            &mut self.projection,
            estimated_tokens,
            &turn_id,
        );
        // Loop thêm hậu tố ephemeral `<workflow>` ở mỗi call autonomous.
        // Budget block theo bước và final-step message không mô phỏng được
        // offline vì phụ thuộc thời gian/step của phiên chạy.
        if self.mode == SessionMode::Autonomous || self.policy.profile == ContextProfile::Autonomous
        {
            let task_prompt = latest_user_prompt(&self.items);
            let workflow = windagent_agent_context::workflow::workflow_state(
                &self.items,
                (!task_prompt.trim().is_empty()).then_some(task_prompt.as_str()),
            );
            messages.push(Message {
                role: Role::User,
                parts: vec![Part::Text(workflow.render_block())],
            });
        }
        let masked_results = u64::try_from(self.projection.masked_seqs.len()).unwrap_or(u64::MAX);
        let dropped_seqs = self.projection.dropped_seqs.len();
        let model = self.model.clone().unwrap_or_else(default_model);
        let request = ModelRequest {
            call_id: CallId::from(call_id.as_str()),
            model,
            system: String::new(),
            messages: messages.clone(),
            tools: Vec::new(),
            tool_choice: ToolChoice::Auto,
            max_output_tokens: None,
            temperature: None,
            reasoning_effort: None,
            stop: Vec::new(),
            background: false,
            spend_scope: None,
            budget_exemptions: Vec::new(),
        };
        let breakdown = measure_request(&request, &turn_id, None, masked_results);
        let components: BTreeMap<String, ContextMeasure> = MESSAGE_KEYS
            .iter()
            .filter_map(|key| {
                breakdown
                    .components
                    .get(*key)
                    .map(|measure| ((*key).to_string(), measure.clone()))
            })
            .collect();
        let msg_bytes: u64 = components.values().map(|measure| measure.bytes).sum();
        let encoded = encode_messages(&messages);
        let request_bytes = encoded.len();
        let (common_prefix_bytes, prefix_ratio) = match self.previous_encoded.as_ref() {
            Some(previous) => {
                let common = common_prefix_len(previous, &encoded);
                let ratio = if previous.is_empty() {
                    0.0
                } else {
                    round4(common as f64 / previous.len() as f64)
                };
                (common, ratio)
            }
            None => (0, 0.0),
        };
        self.previous_encoded = Some(encoded);
        let index = self.calls.len();
        self.calls.push(CallReport {
            call_id: call_id.clone(),
            turn_id: turn_id.as_str().to_string(),
            seq,
            estimated_tokens,
            components,
            msg_bytes,
            total_tokens: breakdown.total_tokens,
            masked_results,
            dropped_seqs,
            request_bytes,
            common_prefix_bytes,
            prefix_ratio,
            input_tokens: None,
            orig_msg_bytes: None,
            orig_total_bytes: None,
            orig_total_tokens: None,
            orig_masked_results: None,
            delta_msg_bytes: None,
        });
        self.open.insert(
            call_id.clone(),
            OpenCall {
                index,
                start_total_item_bytes: self.total_item_bytes,
            },
        );
        if let Some(breakdown) = self.pending_breakdowns.remove(&call_id) {
            self.apply_breakdown(index, &breakdown);
        }
    }

    fn finish_call(&mut self, seq: u64, payload: &ModelCallFinished) {
        let call_id = payload.call_id.as_str().to_string();
        let mut fallback_tokens_without_usage = None;
        let (index, start_total) = match self.open.remove(&call_id) {
            Some(open) => (open.index, Some(open.start_total_item_bytes)),
            None => {
                if let Some(index) = self.calls.iter().position(|call| call.call_id == call_id) {
                    (index, None)
                } else {
                    // Log cũ không có `model_call_started`: mỗi finished là một
                    // call dùng trạng thái trước assistant item cuối cùng của
                    // chính call đó (item assistant đã được ghi trước finished).
                    let checkpoint = self.last_assistant_checkpoint.filter(|checkpoint| {
                        checkpoint.item_index < self.items.len()
                            && matches!(
                                self.items[checkpoint.item_index].1,
                                Item::AssistantMessage { .. }
                            )
                    });
                    if let Some(checkpoint) = checkpoint {
                        let current_tokens = self.tokens;
                        let current_total = self.total_item_bytes;
                        let removed = self.items.remove(checkpoint.item_index);
                        self.tokens = checkpoint.tokens_before;
                        self.total_item_bytes = checkpoint.total_before;
                        self.start_call(seq, call_id.clone(), payload.turn_id.clone());
                        self.items.insert(checkpoint.item_index, removed);
                        self.total_item_bytes = current_total;
                        if payload.input_tokens.is_none() {
                            fallback_tokens_without_usage = Some(current_tokens);
                        }
                    } else {
                        self.start_call(seq, call_id.clone(), payload.turn_id.clone());
                    }
                    let open = self
                        .open
                        .remove(&call_id)
                        .expect("call vừa được tạo phải có trong open");
                    (open.index, Some(open.start_total_item_bytes))
                }
            }
        };
        if let Some(input_tokens) = payload.input_tokens {
            // `Session` gọi `observe_usage` trước khi persist assistant item của
            // call này, nên giữ lại byte item xuất hiện sau `model_call_started`
            // (hoặc sau assistant của call cũ khi fallback không có started).
            let bytes_during_call = start_total
                .map(|start| self.total_item_bytes.saturating_sub(start))
                .unwrap_or(0);
            self.tokens.observe_usage(input_tokens);
            self.tokens.add_bytes(bytes_during_call);
        } else if let Some(tokens) = fallback_tokens_without_usage {
            self.tokens = tokens;
        }
        self.last_assistant_checkpoint = None;
        let call = &mut self.calls[index];
        if call.input_tokens.is_none() {
            call.input_tokens = payload.input_tokens;
        }
        if call.turn_id == "unknown" {
            call.turn_id = payload.turn_id.as_str().to_string();
        }
    }

    fn attach_breakdown(&mut self, breakdown: ContextBreakdown) {
        let call_id = breakdown.call_id.as_str().to_string();
        let index = self
            .open
            .get(&call_id)
            .map(|open| open.index)
            .or_else(|| self.calls.iter().rposition(|call| call.call_id == call_id));
        match index {
            Some(index) => self.apply_breakdown(index, &breakdown),
            None => {
                self.pending_breakdowns.insert(call_id, breakdown);
            }
        }
    }

    fn apply_breakdown(&mut self, index: usize, breakdown: &ContextBreakdown) {
        let orig_msg_bytes: u64 = MESSAGE_KEYS
            .iter()
            .filter_map(|key| breakdown.components.get(*key))
            .map(|measure| measure.bytes)
            .sum();
        let call = &mut self.calls[index];
        call.orig_msg_bytes = Some(orig_msg_bytes);
        call.orig_total_bytes = Some(breakdown.total_bytes);
        call.orig_total_tokens = Some(breakdown.total_tokens);
        call.orig_masked_results = Some(breakdown.masked_results);
        call.delta_msg_bytes = Some(signed_delta(call.msg_bytes, orig_msg_bytes));
    }
}

fn pct_at_least(tokens: u64, window: u64, numerator: u64, denominator: u64) -> bool {
    u128::from(tokens) * u128::from(denominator) >= u128::from(window) * u128::from(numerator)
}

fn summarize(calls: &[CallReport], window: u64, thresholds: Thresholds) -> SessionSummary {
    let mut ratios: Vec<f64> = calls.iter().map(|call| call.prefix_ratio).collect();
    ratios.sort_by(f64::total_cmp);
    let median_prefix_ratio = if ratios.is_empty() {
        0.0
    } else if ratios.len().is_multiple_of(2) {
        let middle = ratios.len() / 2;
        round4((ratios[middle - 1] + ratios[middle]) / 2.0)
    } else {
        round4(ratios[ratios.len() / 2])
    };
    let mut shared_prefix_bytes = 0u64;
    let mut previous_request_bytes = 0u64;
    for pair in calls.windows(2) {
        shared_prefix_bytes = shared_prefix_bytes
            .saturating_add(u64::try_from(pair[1].common_prefix_bytes).unwrap_or(u64::MAX));
        previous_request_bytes = previous_request_bytes
            .saturating_add(u64::try_from(pair[0].request_bytes).unwrap_or(u64::MAX));
    }
    let aggregate_prefix_ratio = if previous_request_bytes == 0 {
        0.0
    } else {
        round4(shared_prefix_bytes as f64 / previous_request_bytes as f64)
    };
    SessionSummary {
        calls: calls.len(),
        median_prefix_ratio,
        aggregate_prefix_ratio,
        total_msg_bytes: calls.iter().map(|call| call.msg_bytes).sum(),
        total_tokens: calls.iter().map(|call| call.total_tokens).sum(),
        total_masked: calls.iter().map(|call| call.masked_results).sum(),
        total_dropped_seqs: calls
            .iter()
            .map(|call| u64::try_from(call.dropped_seqs).unwrap_or(u64::MAX))
            .sum(),
        breakdown_mismatches: calls
            .iter()
            .filter(|call| call.delta_msg_bytes.is_some_and(|delta| delta != 0))
            .count(),
        usage_calls: calls
            .iter()
            .filter(|call| call.input_tokens.is_some())
            .count(),
        max_input_tokens: calls
            .iter()
            .filter_map(|call| call.input_tokens)
            .max()
            .unwrap_or(0),
        calls_over_60pct: calls
            .iter()
            .filter_map(|call| call.input_tokens)
            .filter(|tokens| pct_at_least(*tokens, window, 3, 5))
            .count(),
        calls_over_75pct: calls
            .iter()
            .filter_map(|call| call.input_tokens)
            .filter(|tokens| pct_at_least(*tokens, window, 3, 4))
            .count(),
        calls_over_875pct: calls
            .iter()
            .filter_map(|call| call.input_tokens)
            .filter(|tokens| pct_at_least(*tokens, window, 7, 8))
            .count(),
        calls_over_prepare: calls
            .iter()
            .filter(|call| call.input_tokens.unwrap_or(call.estimated_tokens) >= thresholds.prepare)
            .count(),
        calls_over_compact: calls
            .iter()
            .filter(|call| call.input_tokens.unwrap_or(call.estimated_tokens) >= thresholds.compact)
            .count(),
        calls_over_hard: calls
            .iter()
            .filter(|call| call.input_tokens.unwrap_or(call.estimated_tokens) >= thresholds.hard)
            .count(),
    }
}

fn threshold_summary_line(summary: &SessionSummary) -> String {
    format!(
        "Ngưỡng nén: usage_calls={} max_input_tokens={} over_60pct={} over_75pct={} over_875pct={} over_prepare={} over_compact={} over_hard={}",
        summary.usage_calls,
        summary.max_input_tokens,
        summary.calls_over_60pct,
        summary.calls_over_75pct,
        summary.calls_over_875pct,
        summary.calls_over_prepare,
        summary.calls_over_compact,
        summary.calls_over_hard
    )
}

fn profile_name(profile: ContextProfile) -> String {
    match profile {
        ContextProfile::Auto => "auto",
        ContextProfile::Interactive => "interactive",
        ContextProfile::Autonomous => "autonomous",
    }
    .to_string()
}

fn mode_name(mode: SessionMode) -> String {
    match mode {
        // Orchestrate (host coordinator mode) replays with the Normal label.
        SessionMode::Normal | SessionMode::Orchestrate => "normal",
        SessionMode::Plan => "plan",
        SessionMode::Spec => "spec",
        SessionMode::Autonomous => "autonomous",
    }
    .to_string()
}

/// Dựng lại một phiên từ danh sách event đã đọc.
#[must_use]
pub fn replay_events(
    events: &[EventRecord],
    config: &Config,
    workspace: &Workspace,
    file: &str,
) -> SessionReport {
    let session_id = events
        .first()
        .map(|record| record.session_id.as_str().to_string())
        .unwrap_or_default();
    let mut replay = Replay {
        workspace,
        policy: config.policy_for(SessionMode::Normal),
        items: Vec::new(),
        compaction: None,
        mode: SessionMode::Normal,
        model: None,
        tokens: TokenState::default(),
        projection: ProjectionState::default(),
        calls: Vec::new(),
        open: HashMap::new(),
        pending_breakdowns: HashMap::new(),
        previous_encoded: None,
        total_item_bytes: 0,
        last_assistant_checkpoint: None,
        session_id,
    };
    for record in events {
        match &record.event {
            StoredEvent::SessionCreated(payload) => {
                replay.model = Some(payload.model_ref.clone());
                replay.session_id = record.session_id.as_str().to_string();
            }
            StoredEvent::TurnStarted(payload) => {
                replay.model = Some(payload.model_ref.clone());
            }
            StoredEvent::ModelChanged(payload) => {
                replay.model = Some(payload.model_ref.clone());
            }
            StoredEvent::ModeChanged(payload) => {
                replay.mode = payload.mode;
                if config.profile == ProfileChoice::Auto {
                    replay.policy = config.policy_for(payload.mode);
                }
            }
            StoredEvent::UserMessage(payload) => {
                let content = if payload.content.is_empty() {
                    vec![ContentBlock::Text {
                        text: payload.text_preview.clone(),
                    }]
                } else {
                    payload.content.clone()
                };
                let item = Item::UserMessage {
                    item_id: payload.item_id.clone(),
                    turn_id: record
                        .turn_id
                        .clone()
                        .unwrap_or_else(|| TurnId::from("unknown")),
                    content,
                    system: payload.system.unwrap_or(false),
                };
                replay.push_item(record.seq, item);
            }
            StoredEvent::ItemCompleted(payload) => {
                if let Some(item) = payload.item.as_ref().and_then(Item::from_value) {
                    replay.push_item(record.seq, item);
                } else if payload.kind == windagent_agent_api::item::KIND_AGENT_MESSAGE
                    && let Some(preview) = &payload.text_preview
                {
                    let item = Item::AssistantMessage {
                        item_id: payload.item_id.clone(),
                        turn_id: record
                            .turn_id
                            .clone()
                            .unwrap_or_else(|| TurnId::from("unknown")),
                        text: preview.clone(),
                        reasoning: None,
                        tool_calls: Vec::new(),
                    };
                    replay.push_item(record.seq, item);
                }
            }
            StoredEvent::Compaction(payload) => {
                replay.compaction = Some(CompactionRecord {
                    summary: payload.summary.clone(),
                    covers_until_seq: payload.covers_until_seq,
                    tokens_before: payload.tokens_before,
                    tokens_after: payload.tokens_after,
                });
                let item = Item::Compaction {
                    item_id: payload.item_id.clone(),
                    turn_id: record
                        .turn_id
                        .clone()
                        .unwrap_or_else(|| TurnId::from("unknown")),
                    summary: payload.summary.clone(),
                    covers_until_seq: payload.covers_until_seq,
                    tokens_before: payload.tokens_before,
                    tokens_after: payload.tokens_after,
                };
                replay.push_item(record.seq, item);
                // Same reset as Session::reset_projection_after_compaction and
                // reset_token_estimate (projected bytes + summary; fixed
                // system/tool overhead is not known offline).
                replay.projection = ProjectionState {
                    level: ProjectionLevel::L1,
                    ..ProjectionState::default()
                };
                replay.last_assistant_checkpoint = None;
                let turn_id = TurnId::from("compaction");
                let mut state = replay.projection.clone();
                let messages = build_messages_projected(
                    workspace,
                    &replay.items,
                    replay.compaction.as_ref(),
                    &replay.policy,
                    &mut state,
                    0,
                    &turn_id,
                );
                let bytes = (payload.summary.len() as u64)
                    .saturating_add(projected_messages_bytes(&messages));
                replay.tokens = TokenState::from_bytes(bytes);
            }
            StoredEvent::Rewound(payload) => {
                if let Some(cutoff_seq) = payload.cutoff_seq {
                    apply_rewound(&mut replay.items, &mut replay.compaction, cutoff_seq);
                    replay.rebuild_after_rewind();
                }
            }
            StoredEvent::ModelCallStarted(payload) => {
                let call_id = payload.call_id.as_str().to_string();
                let turn_id = record
                    .turn_id
                    .clone()
                    .unwrap_or_else(|| TurnId::from("unknown"));
                replay.start_call(record.seq, call_id, turn_id);
            }
            StoredEvent::ModelCallFinished(payload) => {
                replay.finish_call(record.seq, payload);
            }
            StoredEvent::ContextBreakdown(payload) => {
                replay.attach_breakdown(payload.clone());
            }
            _ => {}
        }
    }
    let thresholds = windagent_agent_context::window::policy_thresholds(&replay.policy);
    let summary = summarize(&replay.calls, config.context_window, thresholds);
    SessionReport {
        file: file.to_string(),
        session_id: replay.session_id,
        mode: mode_name(replay.mode),
        model: replay
            .model
            .as_ref()
            .map(|model| format!("{}/{}", model.provider_id.as_str(), model.model_id.as_str())),
        profile: profile_name(replay.policy.profile),
        calls: replay.calls,
        summary,
    }
}

/// Đọc log và dựng lại một phiên.
pub fn replay_log(
    path: &Path,
    config: &Config,
    workspace: &Workspace,
) -> Result<SessionReport, windagent_session_store::StoreError> {
    let read = read_log(path)?;
    Ok(replay_events(
        &read.events,
        config,
        workspace,
        &path.display().to_string(),
    ))
}

struct TempPaths {
    profile: PathBuf,
    repo: Option<PathBuf>,
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

impl TempPaths {
    fn create(has_workspace: bool) -> io::Result<Self> {
        let unique = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let base = std::env::temp_dir();
        let pid = std::process::id();
        let profile = base.join(format!("windagent-ctx-replay-profile-{pid}-{unique}"));
        fs::create_dir_all(&profile)?;
        let repo = if has_workspace {
            None
        } else {
            let path = base.join(format!("windagent-ctx-replay-repo-{pid}-{unique}"));
            fs::create_dir_all(&path)?;
            Some(path)
        };
        Ok(Self { profile, repo })
    }
}

impl Drop for TempPaths {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.profile);
        if let Some(repo) = &self.repo {
            let _ = fs::remove_dir_all(repo);
        }
    }
}

fn collect_jsonl(directory: &Path, out: &mut Vec<PathBuf>) {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) => {
            eprintln!("không đọc được thư mục {}: {error}", directory.display());
            return;
        }
    };
    let mut children: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .collect();
    children.sort();
    for child in children {
        if child.is_dir() {
            collect_jsonl(&child, out);
        } else if child
            .extension()
            .is_some_and(|extension| extension.to_string_lossy() == "jsonl")
        {
            out.push(child);
        }
    }
}

/// Chạy toàn bộ CLI; trả mã thoát.
pub fn run_cli(args: &Args) -> i32 {
    let temp = match TempPaths::create(args.workspace.is_some()) {
        Ok(temp) => temp,
        Err(error) => {
            eprintln!("không tạo được thư mục tạm: {error}");
            return 1;
        }
    };
    let registry = WorkspaceRegistry::new(ProfileRoot::new(&temp.profile));
    let workspace_path = match &args.workspace {
        Some(path) => path.clone(),
        None => temp.repo.clone().expect("repo tạm khi thiếu --workspace"),
    };
    let workspace = match registry.open(&workspace_path) {
        Ok(workspace) => workspace,
        Err(error) => {
            eprintln!(
                "không mở được workspace {}: {error}",
                workspace_path.display()
            );
            return 1;
        }
    };
    if args.workspace.is_none() {
        eprintln!(
            "ctx-replay: không truyền --workspace; file đính kèm không đọc được (dùng placeholder)."
        );
    }

    let mut files = Vec::new();
    for input in &args.inputs {
        if input.is_dir() {
            collect_jsonl(input, &mut files);
        } else if input.is_file() {
            files.push(input.clone());
        } else {
            eprintln!("không tìm thấy: {}", input.display());
        }
    }
    files.sort();
    if files.is_empty() {
        eprintln!("không có tệp log nào đọc được");
        return 1;
    }

    let mut reports = Vec::new();
    let mut readable = 0usize;
    for path in &files {
        match read_log(path) {
            Ok(read) => {
                if let Some(warning) = &read.warning {
                    eprintln!("cảnh báo {}: {warning}", path.display());
                }
                readable += 1;
                reports.push(replay_events(
                    &read.events,
                    &args.config,
                    workspace.as_ref(),
                    &path.display().to_string(),
                ));
            }
            Err(error) => eprintln!("bỏ qua {}: {error}", path.display()),
        }
    }
    if readable == 0 {
        return 1;
    }
    if args.json {
        match serde_json::to_string_pretty(&reports) {
            Ok(serialized) => println!("{serialized}"),
            Err(error) => {
                eprintln!("không serialize được kết quả: {error}");
                return 1;
            }
        }
    } else {
        for (index, report) in reports.iter().enumerate() {
            if index > 0 {
                println!();
            }
            print_report_text(report);
        }
    }
    0
}

fn print_report_text(report: &SessionReport) {
    println!("=== {} ===", report.file);
    let session_id = if report.session_id.is_empty() {
        "n/a"
    } else {
        report.session_id.as_str()
    };
    let model = report.model.as_deref().unwrap_or("n/a");
    println!(
        "session_id={session_id} mode={} model={model} profile={} calls={}",
        report.mode,
        report.profile,
        report.calls.len()
    );
    println!(
        "Byte theo từng thành phần message; tok = ước lượng token tổng của messages; delta = replay_msg_bytes - orig_msg_bytes (n/a khi không có context_breakdown)."
    );
    println!(
        "{:>4}  {:>5}  {:<36}  {:>8}  {:>7} {:>7} {:>6} {:>8} {:>8} {:>6} {:>6}  {:>8} {:>7}  {:>7} {:>6}  {:>7}  {:>8} {:>7} {:>8}",
        "#",
        "seq",
        "call_id",
        "est_tok",
        "user",
        "asst",
        "rsn",
        "args",
        "res",
        "img",
        "other",
        "msg_B",
        "tok",
        "masked",
        "drop",
        "req_B",
        "prefix",
        "ratio",
        "delta"
    );
    for (index, call) in report.calls.iter().enumerate() {
        let component = |key: &str| call.components.get(key).map_or(0, |measure| measure.bytes);
        let delta = call
            .delta_msg_bytes
            .map_or_else(|| "n/a".to_string(), |value| value.to_string());
        println!(
            "{:>4}  {:>5}  {:<36}  {:>8}  {:>7} {:>7} {:>6} {:>8} {:>8} {:>6} {:>6}  {:>8} {:>7}  {:>7} {:>6}  {:>7}  {:>8} {:>7.4} {:>8}",
            index + 1,
            call.seq,
            call.call_id,
            call.estimated_tokens,
            component("user_text"),
            component("assistant_text"),
            component("reasoning"),
            component("tool_call_arguments"),
            component("tool_results"),
            component("images"),
            component("other"),
            call.msg_bytes,
            call.total_tokens,
            call.masked_results,
            call.dropped_seqs,
            call.request_bytes,
            call.common_prefix_bytes,
            call.prefix_ratio,
            delta
        );
    }
    let summary = &report.summary;
    println!(
        "Tổng kết: calls={} median_prefix_ratio={:.4} aggregate_prefix_ratio={:.4} (sum common_prefix_bytes / sum request_bytes của call trước) msg_bytes={} tokens={} masked={} dropped={} breakdown_mismatch={}",
        summary.calls,
        summary.median_prefix_ratio,
        summary.aggregate_prefix_ratio,
        summary.total_msg_bytes,
        summary.total_tokens,
        summary.total_masked,
        summary.total_dropped_seqs,
        summary.breakdown_mismatches
    );
    println!("{}", threshold_summary_line(summary));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use tempfile::TempDir;
    use windagent_disk::ProfileRoot;
    use windagent_gateway_api::Protocol;
    use windagent_session_api::RewindScope;
    use windagent_session_api::log::{
        ItemCompleted, ModelCallStarted, Rewound as StoredRewound, UserMessage as StoredUserMessage,
    };
    use windagent_session_store::append_batch;
    use windagent_workspace::registry::WorkspaceRegistry;

    use windagent_agent_api::item::PersistedToolCall;

    fn test_workspace() -> (TempDir, Arc<Workspace>) {
        let dir = tempfile::tempdir().expect("temp dir");
        let repo = dir.path().join("repo");
        fs::create_dir_all(&repo).expect("repo dir");
        let registry = WorkspaceRegistry::new(ProfileRoot::new(dir.path().join("profile")));
        let workspace = registry.open(&repo).expect("open workspace");
        (dir, workspace)
    }

    fn test_turn() -> TurnId {
        TurnId::from("turn-1")
    }

    fn user_event(seq: u64, turn: &TurnId, text: &str) -> EventRecord {
        let mut record = EventRecord::new(
            "test-session",
            seq,
            StoredEvent::UserMessage(StoredUserMessage {
                item_id: "user-1".into(),
                text_preview: text.to_string(),
                content: vec![ContentBlock::Text {
                    text: text.to_string(),
                }],
                system: None,
                activity_title: None,
                activity_ok: None,
            }),
        );
        record.turn_id = Some(turn.clone());
        record
    }

    fn item_event(seq: u64, turn: &TurnId, item: &Item) -> EventRecord {
        let mut record = EventRecord::new(
            "test-session",
            seq,
            StoredEvent::ItemCompleted(ItemCompleted {
                item_id: item.item_id().clone(),
                kind: item.kind().to_string(),
                text_preview: Some(item.text_preview()),
                item: item.to_value(),
            }),
        );
        record.turn_id = Some(turn.clone());
        record
    }

    fn started_event(seq: u64, call_id: &str, turn: &TurnId) -> EventRecord {
        let mut record = EventRecord::new(
            "test-session",
            seq,
            StoredEvent::ModelCallStarted(ModelCallStarted {
                call_id: call_id.into(),
                provider_id: "provider".into(),
                model_id: "model".into(),
                protocol: Protocol::OpenaiChat,
            }),
        );
        record.turn_id = Some(turn.clone());
        record
    }

    fn finished_event(seq: u64, call_id: &str, turn: &TurnId, input_tokens: u64) -> EventRecord {
        EventRecord::new(
            "test-session",
            seq,
            StoredEvent::ModelCallFinished(ModelCallFinished {
                call_id: call_id.into(),
                turn_id: turn.clone(),
                provider_id: "provider".into(),
                model_id: "model".into(),
                protocol: Protocol::OpenaiChat,
                started: 0,
                first_byte_ms: None,
                ended: 1,
                input_tokens: Some(input_tokens),
                output_tokens: Some(1),
                reasoning_tokens: None,
                cache_read_tokens: Some(0),
                cache_write_tokens: None,
                stop_reason: Some("stop".to_string()),
                error: None,
                error_code: None,
                source: None,
                caller: None,
                task_kind: None,
                routing: None,
                attempts: Vec::new(),
            }),
        )
    }

    #[test]
    fn encoding_and_common_prefix_are_deterministic() {
        let base = vec![Message {
            role: Role::User,
            parts: vec![Part::Text("xin chào".to_string())],
        }];
        let mut appended = base.clone();
        appended.push(Message {
            role: Role::Assistant,
            parts: vec![Part::Text("đáp".to_string())],
        });
        let base_bytes = encode_messages(&base);
        let appended_bytes = encode_messages(&appended);
        assert_eq!(
            common_prefix_len(&base_bytes, &appended_bytes),
            base_bytes.len()
        );
        assert_eq!(base_bytes, encode_messages(&base));

        let mut edited = base.clone();
        edited[0].parts = vec![Part::Text("khác".to_string())];
        let edited_bytes = encode_messages(&edited);
        assert!(common_prefix_len(&base_bytes, &edited_bytes) < base_bytes.len());
    }

    fn synthetic_events(turn: &TurnId) -> Vec<EventRecord> {
        let assistant = Item::AssistantMessage {
            item_id: "assistant-1".into(),
            turn_id: turn.clone(),
            text: "gọi tool".to_string(),
            reasoning: None,
            tool_calls: vec![PersistedToolCall {
                tool_call_id: "tool-1".into(),
                tool: "custom_tool".to_string(),
                arguments: "{}".to_string(),
            }],
        };
        let result = Item::ToolResult {
            item_id: "result-1".into(),
            turn_id: turn.clone(),
            tool_call_id: "tool-1".into(),
            tool: "custom_tool".to_string(),
            text: "dòng kết quả dài\n".repeat(120),
            is_error: false,
            content_ref: None,
            citations: None,
        };
        let second_assistant = Item::AssistantMessage {
            item_id: "assistant-2".into(),
            turn_id: turn.clone(),
            text: "xong".to_string(),
            reasoning: None,
            tool_calls: Vec::new(),
        };
        vec![
            user_event(1, turn, "chạy lệnh"),
            started_event(2, "call-1", turn),
            item_event(3, turn, &assistant),
            finished_event(4, "call-1", turn, 1_000),
            item_event(5, turn, &result),
            started_event(6, "call-2", turn),
            item_event(7, turn, &second_assistant),
            finished_event(8, "call-2", turn, 1_500),
        ]
    }

    #[test]
    fn replay_masks_only_in_autonomous_and_is_deterministic() {
        let (_dir, workspace) = test_workspace();
        let log_dir = TempDir::new().expect("log dir");
        let path = log_dir.path().join("session.jsonl");
        let turn = test_turn();
        append_batch(&path, &synthetic_events(&turn)).expect("append batch");

        let interactive = Config {
            profile: ProfileChoice::Interactive,
            prepare: Some(10),
            keep_recent_results: Some(0),
            ..Config::default()
        };
        let autonomous = Config {
            profile: ProfileChoice::Autonomous,
            prepare: Some(10),
            keep_recent_results: Some(0),
            ..Config::default()
        };
        let interactive_report =
            replay_log(&path, &interactive, workspace.as_ref()).expect("replay interactive");
        let autonomous_report =
            replay_log(&path, &autonomous, workspace.as_ref()).expect("replay autonomous");

        assert_eq!(interactive_report.calls.len(), 2);
        assert_eq!(autonomous_report.calls.len(), 2);
        let interactive_call = &interactive_report.calls[1];
        let autonomous_call = &autonomous_report.calls[1];
        assert_eq!(interactive_call.masked_results, 0);
        assert!(autonomous_call.masked_results > 0);
        assert!(
            autonomous_call.components["tool_results"].bytes
                < interactive_call.components["tool_results"].bytes
        );
        assert!(
            autonomous_call.components["user_text"].bytes
                > interactive_call.components["user_text"].bytes,
            "autonomous phải có block <workflow> ephemeral"
        );
        assert!(autonomous_call.msg_bytes < interactive_call.msg_bytes);
        let expected_aggregate = round4(
            autonomous_report.calls[1].common_prefix_bytes as f64
                / autonomous_report.calls[0].request_bytes as f64,
        );
        assert_eq!(
            autonomous_report.summary.aggregate_prefix_ratio,
            expected_aggregate
        );

        // Chạy lại cùng input + tham số phải giống hệt từng byte.
        let autonomous_again =
            replay_log(&path, &autonomous, workspace.as_ref()).expect("replay again");
        assert_eq!(
            serde_json::to_string(&autonomous_report).expect("serialize"),
            serde_json::to_string(&autonomous_again).expect("serialize")
        );
        assert_eq!(autonomous_report, autonomous_again);
    }

    #[test]
    fn context_breakdown_matches_replayed_messages() {
        let (_dir, workspace) = test_workspace();
        let log_dir = TempDir::new().expect("log dir");
        let path = log_dir.path().join("session.jsonl");
        let turn = test_turn();
        let user_text = "nội dung thử";
        let items = vec![(
            1u64,
            Item::UserMessage {
                item_id: "user-1".into(),
                turn_id: turn.clone(),
                content: vec![ContentBlock::Text {
                    text: user_text.to_string(),
                }],
                system: false,
            },
        )];
        let expected_messages =
            windagent_agent_context::window::build_messages(workspace.as_ref(), &items, None);
        let request = ModelRequest {
            call_id: CallId::from("call-1"),
            model: default_model(),
            system: String::new(),
            messages: expected_messages,
            tools: Vec::new(),
            tool_choice: ToolChoice::Auto,
            max_output_tokens: None,
            temperature: None,
            reasoning_effort: None,
            stop: Vec::new(),
            background: false,
            spend_scope: None,
            budget_exemptions: Vec::new(),
        };
        let breakdown = measure_request(&request, &turn, None, 0);
        let events = vec![
            user_event(1, &turn, user_text),
            started_event(2, "call-1", &turn),
            EventRecord::new(
                "test-session",
                3,
                StoredEvent::ContextBreakdown(breakdown.clone()),
            ),
            finished_event(4, "call-1", &turn, 123),
        ];
        append_batch(&path, &events).expect("append batch");
        let config = Config {
            profile: ProfileChoice::Interactive,
            ..Config::default()
        };
        let report = replay_log(&path, &config, workspace.as_ref()).expect("replay");
        assert_eq!(report.calls.len(), 1);
        let call = &report.calls[0];
        assert_eq!(call.orig_msg_bytes, Some(call.msg_bytes));
        assert_eq!(call.delta_msg_bytes, Some(0));
        assert_eq!(call.orig_total_bytes, Some(breakdown.total_bytes));
        assert_eq!(call.orig_total_tokens, Some(breakdown.total_tokens));
        assert_eq!(call.input_tokens, Some(123));
    }

    #[test]
    fn legacy_log_without_model_call_started_measures_before_last_assistant() {
        let (_dir, workspace) = test_workspace();
        let log_dir = TempDir::new().expect("log dir");
        let path = log_dir.path().join("legacy.jsonl");
        let turn = test_turn();
        let first_text = "trả lời một";
        let second_text = "trả lời hai";
        let first_assistant = Item::AssistantMessage {
            item_id: "assistant-1".into(),
            turn_id: turn.clone(),
            text: first_text.to_string(),
            reasoning: None,
            tool_calls: Vec::new(),
        };
        let second_assistant = Item::AssistantMessage {
            item_id: "assistant-2".into(),
            turn_id: turn.clone(),
            text: second_text.to_string(),
            reasoning: None,
            tool_calls: Vec::new(),
        };
        let events = vec![
            user_event(1, &turn, "hỏi"),
            item_event(2, &turn, &first_assistant),
            finished_event(3, "call-1", &turn, 1_000),
            item_event(4, &turn, &second_assistant),
            finished_event(5, "call-2", &turn, 1_500),
        ];
        append_batch(&path, &events).expect("append batch");
        let config = Config {
            profile: ProfileChoice::Interactive,
            ..Config::default()
        };
        let report = replay_log(&path, &config, workspace.as_ref()).expect("replay");
        assert_eq!(report.calls.len(), 2);
        assert_eq!(report.calls[0].components["assistant_text"].bytes, 0);
        assert_eq!(
            report.calls[0].estimated_tokens,
            windagent_agent_context::window::estimate_tokens("hỏi".len() as u64)
        );
        assert_eq!(
            report.calls[1].components["assistant_text"].bytes,
            first_text.len() as u64,
            "không được đo sau assistant của chính call"
        );
        assert_eq!(
            report.calls[1].estimated_tokens,
            1_000 + windagent_agent_context::window::estimate_tokens(first_text.len() as u64)
        );
    }

    #[test]
    fn rewind_rebuilds_token_state_and_drops_removed_items() {
        let (_dir, workspace) = test_workspace();
        let log_dir = TempDir::new().expect("log dir");
        let path = log_dir.path().join("rewind.jsonl");
        let turn = test_turn();
        let user_text = "nhiệm vụ";
        let kept_text = "câu trả lời một";
        let dropped_text = "nội dung đã bị bỏ";
        let kept = Item::AssistantMessage {
            item_id: "assistant-1".into(),
            turn_id: turn.clone(),
            text: kept_text.to_string(),
            reasoning: None,
            tool_calls: Vec::new(),
        };
        let dropped = Item::AssistantMessage {
            item_id: "assistant-2".into(),
            turn_id: turn.clone(),
            text: dropped_text.to_string(),
            reasoning: None,
            tool_calls: Vec::new(),
        };
        let events = vec![
            user_event(1, &turn, user_text),
            started_event(2, "call-1", &turn),
            item_event(3, &turn, &kept),
            finished_event(4, "call-1", &turn, 500),
            item_event(5, &turn, &dropped),
            EventRecord::new(
                "test-session",
                6,
                StoredEvent::Rewound(StoredRewound {
                    checkpoint_id: "cp-1".to_string(),
                    scope: RewindScope::Conversation,
                    cutoff_seq: Some(4),
                    rescue_checkpoint_id: None,
                }),
            ),
            started_event(7, "call-2", &turn),
            finished_event(8, "call-2", &turn, 600),
        ];
        append_batch(&path, &events).expect("append batch");
        let config = Config {
            profile: ProfileChoice::Interactive,
            ..Config::default()
        };
        let report = replay_log(&path, &config, workspace.as_ref()).expect("replay");
        assert_eq!(report.calls.len(), 2);
        let call2 = &report.calls[1];
        assert_eq!(
            call2.components["assistant_text"].bytes,
            kept_text.len() as u64
        );
        assert_eq!(call2.components["user_text"].bytes, user_text.len() as u64);
        assert_eq!(
            call2.estimated_tokens,
            windagent_agent_context::window::estimate_tokens(
                (user_text.len() + kept_text.len()) as u64
            )
        );
    }

    fn call_report(input_tokens: Option<u64>, estimated_tokens: u64) -> CallReport {
        CallReport {
            call_id: "call".to_string(),
            turn_id: "turn".to_string(),
            seq: 1,
            estimated_tokens,
            components: BTreeMap::new(),
            msg_bytes: 0,
            total_tokens: estimated_tokens,
            masked_results: 0,
            dropped_seqs: 0,
            request_bytes: 0,
            common_prefix_bytes: 0,
            prefix_ratio: 0.0,
            input_tokens,
            orig_msg_bytes: None,
            orig_total_bytes: None,
            orig_total_tokens: None,
            orig_masked_results: None,
            delta_msg_bytes: None,
        }
    }

    #[test]
    fn summary_counts_usage_at_threshold_boundaries_for_128k_window() {
        let window = 128_000;
        let policy = ContextPolicy::from_settings(None, SessionMode::Autonomous, window);
        let thresholds = Thresholds::for_policy(window, Some(&policy));
        assert_eq!(
            thresholds,
            Thresholds {
                prepare: 67_200,
                compact: 95_200,
                hard: 112_000,
            }
        );
        let calls = vec![
            call_report(None, 112_000),
            call_report(Some(76_799), 10),
            call_report(Some(76_800), 10),
            call_report(Some(95_999), 10),
            call_report(Some(96_000), 10),
            call_report(Some(111_999), 10),
            call_report(Some(112_000), 10),
        ];
        let summary = summarize(&calls, window, thresholds);
        assert_eq!(summary.usage_calls, 6);
        assert_eq!(summary.max_input_tokens, 112_000);
        assert_eq!(summary.calls_over_60pct, 5);
        assert_eq!(summary.calls_over_75pct, 3);
        assert_eq!(summary.calls_over_875pct, 1);
        assert_eq!(summary.calls_over_prepare, 7);
        assert_eq!(summary.calls_over_compact, 5);
        assert_eq!(summary.calls_over_hard, 2);

        let json = serde_json::to_value(&summary).expect("json");
        for key in [
            "usage_calls",
            "max_input_tokens",
            "calls_over_60pct",
            "calls_over_75pct",
            "calls_over_875pct",
            "calls_over_prepare",
            "calls_over_compact",
            "calls_over_hard",
        ] {
            assert!(json.get(key).is_some(), "thiếu trường JSON {key}");
        }
        let line = threshold_summary_line(&summary);
        for key in [
            "usage_calls=6",
            "max_input_tokens=112000",
            "over_60pct=5",
            "over_75pct=3",
            "over_875pct=1",
            "over_prepare=7",
            "over_compact=5",
            "over_hard=2",
        ] {
            assert!(line.contains(key), "thiếu {key} trong dòng text: {line}");
        }
    }

    #[test]
    fn parse_args_requires_inputs_and_reads_options() {
        assert!(parse_args(Vec::<OsString>::new()).is_err());
        assert!(parse_args([OsString::from("--json")]).is_err());
        assert_eq!(Config::default().context_window, DEFAULT_CONTEXT_WINDOW);
        assert!(parse_args(["a.jsonl", "--repo-map-tokens", "10"].map(OsString::from)).is_err());
        let parsed = parse_args(
            [
                "--profile",
                "interactive",
                "--prepare",
                "10",
                "--context-window",
                "64000",
                "a.jsonl",
            ]
            .into_iter()
            .map(OsString::from),
        )
        .expect("parse args");
        assert_eq!(parsed.config.profile, ProfileChoice::Interactive);
        assert_eq!(parsed.config.prepare, Some(10));
        assert_eq!(parsed.config.context_window, 64_000);
        assert_eq!(parsed.inputs, vec![PathBuf::from("a.jsonl")]);
    }
}
