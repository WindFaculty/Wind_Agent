//! Công cụ offline hiệu chỉnh `estimate_tokens` bằng `usage.input_tokens` thật
//! đã ghi trong event log.
//!
//! Ý tưởng: với hai `model_call_finished` liên tiếp trong cùng một phiên, chênh
//! lệch tổng prompt token phản ánh số token thật của phần nội dung mới thêm vào
//! giữa hai call (triệt tiêu system prompt và tool specs cố định). Đối chiếu
//! chênh lệch đó với `estimate_tokens(byte_nội_dung_mới)` để ước lượng hệ số
//! bytes/token theo từng loại nội dung.
//!
//! Cách dùng: `ctx-calibrate [--json] <file-or-dir>...`.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::exit;

use serde::Serialize;
use serde_json::Value;
use windagent_agent_context::window::estimate_tokens;
use windagent_gateway_api::Protocol;
use windagent_session_api::ContentBlock;
use windagent_session_api::log::{EventRecord, ItemCompleted, StoredEvent};
use windagent_session_store::read_log;
use windagent_types::{CallId, ModelId, ProviderId, SessionId};

/// Công thức tổng prompt token thật của một call, theo protocol.
const PROMPT_TOKEN_FORMULA: &str = "OpenAI (openai_chat/openai_responses) và mặc định: \
input_tokens (đã gồm cached tokens theo chuẩn provider); \
Anthropic (anthropic_messages): input_tokens + cache_read_tokens + cache_write_tokens \
(input_tokens của Anthropic không gồm cache).";
/// Cách tính p95: nearest-rank trên danh sách đã sắp xếp; median là trung vị
/// (trung bình hai giá trị giữa khi n chẵn).
const PERCENTILE_METHOD: &str =
    "p95 = nearest-rank (ceil(0.95*n)); median = trung vị (n chẵn: trung bình hai giá trị giữa).";

/// Mẫu tối thiểu để coi thống kê theo lớp là đủ tin cậy.
const MIN_CLASS_SAMPLES: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContentClass {
    Vietnamese,
    Code,
    Json,
    Other,
    Mixed,
}

impl ContentClass {
    const CHUNK_CLASSES: [Self; 4] = [Self::Vietnamese, Self::Code, Self::Json, Self::Other];

    fn index(self) -> usize {
        match self {
            Self::Vietnamese => 0,
            Self::Code => 1,
            Self::Json => 2,
            Self::Other => 3,
            Self::Mixed => 4,
        }
    }
}

/// Heuristic phân loại nội dung (hàm thuần):
/// - `json`: sau khi trim bắt đầu bằng `{` hoặc `[` và parse JSON thành công.
/// - `vietnamese`: có ≥ 5 chữ cái Latin có dấu tiếng Việt (tập ký tự Việt),
///   hoặc tỉ lệ chữ cái đó ≥ 2% tổng chữ cái ASCII + Việt; và không phải JSON.
///   CJK/Cyrillic hay chữ Latin khác không được tính vào tiêu chí này.
/// - `code`: mật độ dấu câu ASCII ≥ 18%, hoặc có dòng chứa dấu hiệu mã (từ khóa
///   `fn `, `pub `, `impl `, `use `, `def `, `class `, `#include`, `import `,
///   `//`, `/*`, `};`, `);`, `->`, `=>`, `{`, `}`, hoặc dòng bắt đầu bằng `#`)
///   với mật độ dấu câu ≥ 8%; và không phải JSON/tiếng Việt.
/// - còn lại `other`.
fn classify_text(text: &str) -> ContentClass {
    let trimmed = text.trim();
    if (trimmed.starts_with('{') || trimmed.starts_with('['))
        && serde_json::from_str::<Value>(trimmed).is_ok()
    {
        return ContentClass::Json;
    }

    let mut ascii_alpha = 0u64;
    let mut vietnamese_letters = 0u64;
    for ch in text.chars() {
        if ch.is_ascii_alphabetic() {
            ascii_alpha += 1;
        } else if is_vietnamese_letter(ch) {
            vietnamese_letters += 1;
        }
    }
    let total_alpha = ascii_alpha + vietnamese_letters;
    if vietnamese_letters >= 5 || (vietnamese_letters > 0 && vietnamese_letters * 50 >= total_alpha)
    {
        return ContentClass::Vietnamese;
    }

    if looks_like_code(trimmed) {
        return ContentClass::Code;
    }
    ContentClass::Other
}

/// Tập chữ cái Latin có dấu tiếng Việt (precomposed); loại trừ CJK/Cyrillic.
fn is_vietnamese_letter(ch: char) -> bool {
    matches!(
        ch,
        'à' | 'á'
            | 'ạ'
            | 'ả'
            | 'ã'
            | 'â'
            | 'ầ'
            | 'ấ'
            | 'ậ'
            | 'ẩ'
            | 'ẫ'
            | 'ă'
            | 'ằ'
            | 'ắ'
            | 'ặ'
            | 'ẳ'
            | 'ẵ'
            | 'è'
            | 'é'
            | 'ẹ'
            | 'ẻ'
            | 'ẽ'
            | 'ê'
            | 'ề'
            | 'ế'
            | 'ệ'
            | 'ể'
            | 'ễ'
            | 'ì'
            | 'í'
            | 'ị'
            | 'ỉ'
            | 'ĩ'
            | 'ò'
            | 'ó'
            | 'ọ'
            | 'ỏ'
            | 'õ'
            | 'ô'
            | 'ồ'
            | 'ố'
            | 'ộ'
            | 'ổ'
            | 'ỗ'
            | 'ơ'
            | 'ờ'
            | 'ớ'
            | 'ợ'
            | 'ở'
            | 'ỡ'
            | 'ù'
            | 'ú'
            | 'ụ'
            | 'ủ'
            | 'ũ'
            | 'ư'
            | 'ừ'
            | 'ứ'
            | 'ự'
            | 'ử'
            | 'ữ'
            | 'ỳ'
            | 'ý'
            | 'ỵ'
            | 'ỷ'
            | 'ỹ'
            | 'đ'
            | 'À'
            | 'Á'
            | 'Ạ'
            | 'Ả'
            | 'Ã'
            | 'Â'
            | 'Ầ'
            | 'Ấ'
            | 'Ậ'
            | 'Ẩ'
            | 'Ẫ'
            | 'Ă'
            | 'Ằ'
            | 'Ắ'
            | 'Ặ'
            | 'Ẳ'
            | 'Ẵ'
            | 'È'
            | 'É'
            | 'Ẹ'
            | 'Ẻ'
            | 'Ẽ'
            | 'Ê'
            | 'Ề'
            | 'Ế'
            | 'Ệ'
            | 'Ể'
            | 'Ễ'
            | 'Ì'
            | 'Í'
            | 'Ị'
            | 'Ỉ'
            | 'Ĩ'
            | 'Ò'
            | 'Ó'
            | 'Ọ'
            | 'Ỏ'
            | 'Õ'
            | 'Ô'
            | 'Ồ'
            | 'Ố'
            | 'Ộ'
            | 'Ổ'
            | 'Ỗ'
            | 'Ơ'
            | 'Ờ'
            | 'Ớ'
            | 'Ợ'
            | 'Ở'
            | 'Ỡ'
            | 'Ù'
            | 'Ú'
            | 'Ụ'
            | 'Ủ'
            | 'Ũ'
            | 'Ư'
            | 'Ừ'
            | 'Ứ'
            | 'Ự'
            | 'Ử'
            | 'Ữ'
            | 'Ỳ'
            | 'Ý'
            | 'Ỵ'
            | 'Ỷ'
            | 'Ỹ'
            | 'Đ'
    )
}

fn looks_like_code(text: &str) -> bool {
    let mut non_ws = 0u64;
    let mut punct = 0u64;
    for ch in text.chars() {
        if ch.is_whitespace() {
            continue;
        }
        non_ws += 1;
        if ch.is_ascii_punctuation() {
            punct += 1;
        }
    }
    if non_ws == 0 {
        return false;
    }
    let punct_ratio = punct as f64 / non_ws as f64;
    if punct_ratio >= 0.18 {
        return true;
    }
    let marker_lines = text
        .lines()
        .filter(|line| {
            let line = line.trim_start();
            line.starts_with('#')
                || [
                    "fn ", "pub ", "impl ", "use ", "def ", "class ", "#include", "import ", "//",
                    "/*", "};", ");", "->", "=>", "{", "}",
                ]
                .iter()
                .any(|marker| line.contains(marker))
        })
        .count();
    marker_lines >= 1 && punct_ratio >= 0.08
}

/// Tổng prompt token thật của một model call theo protocol.
///
/// OpenAI (`openai_chat`/`openai_responses`) và mặc định: `input_tokens`.
/// Anthropic (`anthropic_messages`): `input_tokens + cache_read_tokens +
/// cache_write_tokens` vì `input_tokens` của Anthropic không gồm cache.
fn prompt_total_tokens(
    protocol: Protocol,
    input_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
) -> u64 {
    match protocol {
        Protocol::AnthropicMessages => input_tokens
            .saturating_add(cache_read_tokens)
            .saturating_add(cache_write_tokens),
        _ => input_tokens,
    }
}

#[derive(Debug, Clone, Copy)]
struct Sample {
    bytes: u64,
    tokens: u64,
    signed_rel_error: f64,
    abs_rel_error: f64,
    tokens_per_byte: f64,
    bytes_per_token: f64,
}

#[derive(Debug, Serialize)]
struct Metrics {
    n: usize,
    bytes: u64,
    tokens: u64,
    median_signed_rel_error: Option<f64>,
    p95_abs_rel_error: Option<f64>,
    median_tokens_per_byte: Option<f64>,
    median_bytes_per_token: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    warning: Option<String>,
}

#[derive(Debug, Serialize)]
struct GlobalStats {
    sessions: usize,
    calls_with_usage: u64,
    pairs_used: u64,
    pairs_skipped_reset: u64,
    pairs_skipped_nonmonotonic: u64,
    pairs_skipped_empty: u64,
    pairs_skipped_file_content: u64,
    skipped_file_blocks: u64,
    skipped_items: u64,
    median_signed_rel_error: Option<f64>,
    p95_abs_rel_error: Option<f64>,
    median_tokens_per_byte: Option<f64>,
    median_bytes_per_token: Option<f64>,
}

#[derive(Debug, Serialize)]
struct ClassStats {
    vietnamese: Metrics,
    code: Metrics,
    json: Metrics,
    other: Metrics,
    mixed: Metrics,
}

#[derive(Debug, Serialize)]
struct Report {
    prompt_token_formula: &'static str,
    percentile_method: &'static str,
    global: GlobalStats,
    classes: ClassStats,
}

fn median(mut values: Vec<f64>) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    if values.len().is_multiple_of(2) {
        Some((values[mid - 1] + values[mid]) / 2.0)
    } else {
        Some(values[mid])
    }
}

/// Percentile nearest-rank: thứ hạng `ceil(p/100 * n)`, index 1-based.
fn percentile_nearest_rank(mut values: Vec<f64>, p: f64) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let rank = (p / 100.0 * values.len() as f64).ceil() as usize;
    let index = rank.saturating_sub(1).min(values.len() - 1);
    Some(values[index])
}

fn metrics_from(samples: &[Sample], warn_below_threshold: bool) -> Metrics {
    let n = samples.len();
    let bytes = samples.iter().map(|sample| sample.bytes).sum();
    let tokens = samples.iter().map(|sample| sample.tokens).sum();
    let warning = if warn_below_threshold && n < MIN_CLASS_SAMPLES {
        Some(format!("n = {n} < {MIN_CLASS_SAMPLES}: độ tin cậy thấp"))
    } else {
        None
    };
    Metrics {
        n,
        bytes,
        tokens,
        median_signed_rel_error: median(
            samples
                .iter()
                .map(|sample| sample.signed_rel_error)
                .collect(),
        ),
        p95_abs_rel_error: percentile_nearest_rank(
            samples.iter().map(|sample| sample.abs_rel_error).collect(),
            95.0,
        ),
        median_tokens_per_byte: median(
            samples
                .iter()
                .map(|sample| sample.tokens_per_byte)
                .collect(),
        ),
        median_bytes_per_token: median(
            samples
                .iter()
                .map(|sample| sample.bytes_per_token)
                .collect(),
        ),
        warning,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ModelIdentity {
    provider_id: ProviderId,
    model_id: ModelId,
    protocol: Protocol,
}

#[derive(Debug, Clone, Default)]
struct ChunkSnapshot {
    chunks: Vec<(ContentClass, u64)>,
    file_blocks: u64,
}

impl ChunkSnapshot {
    fn total_bytes(&self) -> u64 {
        self.chunks.iter().map(|(_, bytes)| *bytes).sum()
    }
}

struct StartedCall {
    call_id: CallId,
    snapshot: ChunkSnapshot,
}

struct Calibration {
    sessions: HashSet<SessionId>,
    current_session: Option<SessionId>,
    calls_with_usage: u64,
    pairs_used: u64,
    pairs_skipped_reset: u64,
    pairs_skipped_nonmonotonic: u64,
    pairs_skipped_empty: u64,
    pairs_skipped_file_content: u64,
    skipped_file_blocks: u64,
    skipped_items: u64,
    prev_total: Option<u64>,
    prev_model: Option<ModelIdentity>,
    chunks: Vec<(ContentClass, u64)>,
    pending_file_blocks: u64,
    started: Option<StartedCall>,
    overall: Vec<Sample>,
    classes: [Vec<Sample>; 5],
}

impl Calibration {
    fn new() -> Self {
        Self {
            sessions: HashSet::new(),
            current_session: None,
            calls_with_usage: 0,
            pairs_used: 0,
            pairs_skipped_reset: 0,
            pairs_skipped_nonmonotonic: 0,
            pairs_skipped_empty: 0,
            pairs_skipped_file_content: 0,
            skipped_file_blocks: 0,
            skipped_items: 0,
            prev_total: None,
            prev_model: None,
            chunks: Vec::new(),
            pending_file_blocks: 0,
            started: None,
            overall: Vec::new(),
            classes: std::array::from_fn(|_| Vec::new()),
        }
    }

    fn reset_pair_chain(&mut self) {
        self.prev_total = None;
        self.prev_model = None;
    }

    fn reset_pair_state(&mut self) {
        self.reset_pair_chain();
        self.chunks.clear();
        self.pending_file_blocks = 0;
        self.started = None;
    }

    fn begin_file(&mut self) {
        self.reset_pair_state();
        self.current_session = None;
    }

    fn process_events(&mut self, events: &[EventRecord]) {
        for record in events {
            if self.current_session.as_ref() != Some(&record.session_id) {
                self.reset_pair_state();
                self.current_session = Some(record.session_id.clone());
            }
            self.sessions.insert(record.session_id.clone());
            match &record.event {
                StoredEvent::UserMessage(message) => {
                    for block in &message.content {
                        match block {
                            ContentBlock::Text { text } => self.push_chunk(text),
                            ContentBlock::File { .. } => {
                                self.skipped_file_blocks += 1;
                                self.pending_file_blocks += 1;
                            }
                        }
                    }
                }
                StoredEvent::ItemCompleted(item) => self.handle_item(item),
                StoredEvent::ModelCallStarted(call) => {
                    // Log ghi `model_call_started(k) -> item assistant(k) ->
                    // model_call_finished(k)`, nên nội dung mới của call k là
                    // các chunk tích luỹ trước `model_call_started(k)` (giữa
                    // started(k-1) và started(k)); item sau started(k) thuộc
                    // call k+1.
                    let snapshot = ChunkSnapshot {
                        chunks: std::mem::take(&mut self.chunks),
                        file_blocks: std::mem::take(&mut self.pending_file_blocks),
                    };
                    self.started = Some(StartedCall {
                        call_id: call.call_id.clone(),
                        snapshot,
                    });
                }
                StoredEvent::ModelCallFinished(call) => self.handle_model_call_finished(call),
                StoredEvent::Compaction(_)
                | StoredEvent::Rewound(_)
                | StoredEvent::ModelChanged(_) => self.reset_pair_state(),
                _ => {}
            }
        }
    }

    fn handle_model_call_finished(&mut self, call: &windagent_session_api::log::ModelCallFinished) {
        // Call của external coding agent qua loopback gateway là luồng context
        // riêng, không ghép vào chuỗi prompt của phiên chính.
        if call.source.as_deref() == Some("external_agent") {
            return;
        }
        let Some(input_tokens) = call.input_tokens else {
            if self
                .started
                .as_ref()
                .is_some_and(|started| started.call_id == call.call_id)
            {
                self.started = None;
            }
            return;
        };
        let used = if let Some(started) = self.started.as_ref() {
            if started.call_id != call.call_id {
                return;
            }
            self.started
                .take()
                .map(|started| started.snapshot)
                .unwrap_or_default()
        } else {
            // Log cũ không có ModelCallStarted: fallback lấy pending tại đây.
            ChunkSnapshot {
                chunks: std::mem::take(&mut self.chunks),
                file_blocks: std::mem::take(&mut self.pending_file_blocks),
            }
        };
        let identity = ModelIdentity {
            provider_id: call.provider_id.clone(),
            model_id: call.model_id.clone(),
            protocol: call.protocol,
        };
        let total = prompt_total_tokens(
            call.protocol,
            input_tokens,
            call.cache_read_tokens.unwrap_or(0),
            call.cache_write_tokens.unwrap_or(0),
        );
        self.on_model_call(total, identity, &used);
    }

    fn handle_item(&mut self, payload: &ItemCompleted) {
        let Some(item) = payload.item.as_ref() else {
            self.skipped_items += 1;
            return;
        };
        match item.get("kind").and_then(Value::as_str) {
            Some("assistant_message") => {
                if let Some(text) = item.get("text").and_then(Value::as_str) {
                    self.push_chunk(text);
                }
                if let Some(text) = item
                    .get("reasoning")
                    .and_then(|reasoning| reasoning.get("text"))
                    .and_then(Value::as_str)
                {
                    self.push_chunk(text);
                }
                if let Some(tool_calls) = item.get("tool_calls").and_then(Value::as_array) {
                    for call in tool_calls {
                        if let Some(tool) = call.get("tool").and_then(Value::as_str) {
                            self.push_chunk(tool);
                        }
                        // `arguments` là chuỗi JSON; đẩy riêng để heuristic nhận
                        // đúng lớp `json` thay vì dính tiền tố tên tool.
                        if let Some(arguments) = call.get("arguments").and_then(Value::as_str) {
                            self.push_chunk(arguments);
                        }
                    }
                }
            }
            Some("tool_result") => {
                if let Some(text) = item.get("text").and_then(Value::as_str) {
                    self.push_chunk(text);
                }
            }
            // Item::Note được render thành user message kèm tiền tố này, nên
            // tính đúng cả prefix + text vào byte model thấy.
            Some("note") => {
                if let Some(text) = item.get("text").and_then(Value::as_str) {
                    let rendered = format!("[ghi chú hệ thống] {text}");
                    self.push_chunk(&rendered);
                }
            }
            // `user_message` item trùng với event `user_message`; error/
            // compaction không phải nội dung gửi model.
            _ => {}
        }
    }

    fn push_chunk(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.chunks.push((
            classify_text(text),
            u64::try_from(text.len()).unwrap_or(u64::MAX),
        ));
    }

    fn on_model_call(&mut self, total: u64, identity: ModelIdentity, used: &ChunkSnapshot) {
        self.calls_with_usage += 1;
        // Failover/reroute đổi model/provider/protocol mà không có ModelChanged:
        // không ghép cặp qua ranh giới đổi model, nhưng giữ pending chunks sau
        // started của call này cho call kế tiếp.
        if self
            .prev_model
            .as_ref()
            .is_some_and(|previous| previous != &identity)
        {
            self.reset_pair_chain();
        }
        if let Some(prev) = self.prev_total {
            if used.file_blocks > 0 {
                self.pairs_skipped_file_content += 1;
            } else {
                let delta_bytes = used.total_bytes();
                if delta_bytes == 0 {
                    self.pairs_skipped_empty += 1;
                } else if total <= prev {
                    self.pairs_skipped_nonmonotonic += 1;
                } else {
                    self.record_pair(&used.chunks, delta_bytes, total - prev);
                }
            }
        } else {
            self.pairs_skipped_reset += 1;
        }
        self.prev_total = Some(total);
        self.prev_model = Some(identity);
    }

    fn record_pair(&mut self, chunks: &[(ContentClass, u64)], delta_bytes: u64, delta_tokens: u64) {
        let est = estimate_tokens(delta_bytes);
        let signed_rel_error = (est as f64 - delta_tokens as f64) / delta_tokens as f64;
        let sample = Sample {
            bytes: delta_bytes,
            tokens: delta_tokens,
            signed_rel_error,
            abs_rel_error: signed_rel_error.abs(),
            tokens_per_byte: delta_tokens as f64 / delta_bytes as f64,
            bytes_per_token: delta_bytes as f64 / delta_tokens as f64,
        };
        self.pairs_used += 1;
        self.overall.push(sample);

        let mut per_class = [0u64; 4];
        for (class, bytes) in chunks {
            if let Some(index) = ContentClass::CHUNK_CLASSES
                .iter()
                .position(|candidate| candidate == class)
            {
                per_class[index] = per_class[index].saturating_add(*bytes);
            }
        }
        let mut best_index = 0usize;
        let mut best_bytes = 0u64;
        for (index, bytes) in per_class.iter().enumerate() {
            if *bytes > best_bytes {
                best_bytes = *bytes;
                best_index = index;
            }
        }
        // Lớp chiếm ưu thế phải chiếm ≥ 80% byte; ngược lại là `mixed`.
        let pair_class = if best_bytes.saturating_mul(5) >= delta_bytes.saturating_mul(4) {
            ContentClass::CHUNK_CLASSES[best_index]
        } else {
            ContentClass::Mixed
        };
        self.classes[pair_class.index()].push(sample);
    }

    fn report(&self) -> Report {
        let overall_metrics = metrics_from(&self.overall, false);
        let global = GlobalStats {
            sessions: self.sessions.len(),
            calls_with_usage: self.calls_with_usage,
            pairs_used: self.pairs_used,
            pairs_skipped_reset: self.pairs_skipped_reset,
            pairs_skipped_nonmonotonic: self.pairs_skipped_nonmonotonic,
            pairs_skipped_empty: self.pairs_skipped_empty,
            pairs_skipped_file_content: self.pairs_skipped_file_content,
            skipped_file_blocks: self.skipped_file_blocks,
            skipped_items: self.skipped_items,
            median_signed_rel_error: overall_metrics.median_signed_rel_error,
            p95_abs_rel_error: overall_metrics.p95_abs_rel_error,
            median_tokens_per_byte: overall_metrics.median_tokens_per_byte,
            median_bytes_per_token: overall_metrics.median_bytes_per_token,
        };
        let classes = ClassStats {
            vietnamese: metrics_from(&self.classes[ContentClass::Vietnamese.index()], true),
            code: metrics_from(&self.classes[ContentClass::Code.index()], true),
            json: metrics_from(&self.classes[ContentClass::Json.index()], true),
            other: metrics_from(&self.classes[ContentClass::Other.index()], true),
            mixed: metrics_from(&self.classes[ContentClass::Mixed.index()], true),
        };
        Report {
            prompt_token_formula: PROMPT_TOKEN_FORMULA,
            percentile_method: PERCENTILE_METHOD,
            global,
            classes,
        }
    }
}

fn collect_jsonl(directory: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    const MAX_DEPTH: usize = 64;
    if depth > MAX_DEPTH {
        eprintln!(
            "bỏ qua thư mục quá sâu (> {MAX_DEPTH}): {}",
            directory.display()
        );
        return;
    }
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
        let metadata = match fs::symlink_metadata(&child) {
            Ok(metadata) => metadata,
            Err(_) => continue,
        };
        if metadata.file_type().is_symlink() {
            continue;
        }
        if metadata.is_dir() {
            collect_jsonl(&child, depth + 1, out);
        } else if metadata.is_file()
            && child
                .extension()
                .is_some_and(|extension| extension.to_string_lossy() == "jsonl")
        {
            out.push(child);
        }
    }
}

fn analyze_files(files: &[PathBuf]) -> Report {
    let mut calibration = Calibration::new();
    for path in files {
        calibration.begin_file();
        match read_log(path) {
            Ok(read) => {
                if let Some(warning) = &read.warning {
                    eprintln!("cảnh báo {}: {warning}", path.display());
                }
                calibration.process_events(&read.events);
            }
            Err(error) => eprintln!("bỏ qua {}: {error}", path.display()),
        }
    }
    calibration.report()
}

fn format_optional(value: Option<f64>) -> String {
    value.map_or_else(|| "n/a".to_string(), |value| format!("{value:.4}"))
}

fn print_text(report: &Report) {
    println!("=== Hiệu chỉnh estimate_tokens bằng usage thật ===");
    println!(
        "Công thức total prompt tokens: {}",
        report.prompt_token_formula
    );
    println!("p95: {}", report.percentile_method);
    println!();
    let global = &report.global;
    println!("Phiên: {}", global.sessions);
    println!("Call có usage: {}", global.calls_with_usage);
    println!("Cặp dùng được: {}", global.pairs_used);
    println!(
        "Cặp bỏ — reset/chưa có call trước: {}",
        global.pairs_skipped_reset
    );
    println!(
        "Cặp bỏ — không đơn điệu (delta_tokens <= 0): {}",
        global.pairs_skipped_nonmonotonic
    );
    println!("Cặp bỏ — rỗng (0 byte mới): {}", global.pairs_skipped_empty);
    println!(
        "Cặp bỏ — có File block (thiếu byte body): {}",
        global.pairs_skipped_file_content
    );
    println!("Bỏ qua File blocks: {}", global.skipped_file_blocks);
    println!("Bỏ qua item thiếu item: {}", global.skipped_items);
    println!();
    println!("Toàn cục:");
    println!("  n = {}", global.pairs_used);
    println!(
        "  median_signed_rel_error = {}",
        format_optional(global.median_signed_rel_error)
    );
    println!(
        "  p95_abs_rel_error = {}",
        format_optional(global.p95_abs_rel_error)
    );
    println!(
        "  median_tokens_per_byte = {}",
        format_optional(global.median_tokens_per_byte)
    );
    println!(
        "  median_bytes_per_token = {}",
        format_optional(global.median_bytes_per_token)
    );
    println!();
    for (name, metrics) in [
        ("vietnamese", &report.classes.vietnamese),
        ("code", &report.classes.code),
        ("json", &report.classes.json),
        ("other", &report.classes.other),
        ("mixed", &report.classes.mixed),
    ] {
        println!("Lớp {name}:");
        println!(
            "  n = {}, bytes = {}, tokens = {}",
            metrics.n, metrics.bytes, metrics.tokens
        );
        println!(
            "  median_signed_rel_error = {}",
            format_optional(metrics.median_signed_rel_error)
        );
        println!(
            "  p95_abs_rel_error = {}",
            format_optional(metrics.p95_abs_rel_error)
        );
        println!(
            "  median_tokens_per_byte = {}",
            format_optional(metrics.median_tokens_per_byte)
        );
        println!(
            "  median_bytes_per_token (hệ số đề xuất bytes/token) = {}",
            format_optional(metrics.median_bytes_per_token)
        );
        if let Some(warning) = &metrics.warning {
            println!("  CẢNH BÁO: {warning}");
        }
        println!();
    }
}

fn print_usage() {
    eprintln!("usage: ctx-calibrate [--json] <file-or-dir>...");
}

fn main() {
    let mut json = false;
    let mut inputs: Vec<PathBuf> = Vec::new();
    for arg in std::env::args_os().skip(1) {
        let text = arg.to_string_lossy();
        if text == "--json" {
            json = true;
        } else if text.starts_with("--") {
            eprintln!("tùy chọn không hỗ trợ: {text}");
            print_usage();
            exit(2);
        } else {
            inputs.push(PathBuf::from(arg));
        }
    }
    if inputs.is_empty() {
        print_usage();
        exit(2);
    }

    let mut files = Vec::new();
    for input in inputs {
        if input.is_dir() {
            collect_jsonl(&input, 0, &mut files);
        } else if input.is_file() {
            files.push(input);
        } else {
            eprintln!("không tìm thấy: {}", input.display());
        }
    }
    files.sort();

    let report = analyze_files(&files);
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).expect("serialize report")
        );
    } else {
        print_text(&report);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::TempDir;
    use windagent_session_api::log::{
        ItemCompleted, ModelCallFinished, ModelCallStarted, UserMessage,
    };
    use windagent_session_store::append_batch;
    use windagent_types::TurnId;

    #[test]
    fn classify_covers_four_classes() {
        let vietnamese = "Đây là một đoạn văn tiếng Việt có đầy đủ dấu thanh và dấu mũ để kiểm tra heuristic phân loại nội dung.";
        assert_eq!(classify_text(vietnamese), ContentClass::Vietnamese);

        let rust = "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}";
        assert_eq!(classify_text(rust), ContentClass::Code);
        let python = "def add(a, b):\n    return a + b\n";
        assert_eq!(classify_text(python), ContentClass::Code);

        let json_object = r#"{"name":"test","count":3,"items":[1,2]}"#;
        assert_eq!(classify_text(json_object), ContentClass::Json);
        let json_array = r#" [1, 2, 3] "#;
        assert_eq!(classify_text(json_array), ContentClass::Json);

        let plain = "The quick brown fox jumps over the lazy dog.";
        assert_eq!(classify_text(plain), ContentClass::Other);

        // CJK/Cyrillic không được tính là tiếng Việt chỉ vì là chữ non-ASCII.
        let cjk = "这是一段没有任何越南语符号的中文文本";
        assert_eq!(classify_text(cjk), ContentClass::Other);
        let cyrillic = "Привет мир это тестовый текст";
        assert_eq!(classify_text(cyrillic), ContentClass::Other);
    }

    #[test]
    fn prompt_total_uses_protocol_formula() {
        assert_eq!(prompt_total_tokens(Protocol::OpenaiChat, 100, 50, 30), 100);
        assert_eq!(
            prompt_total_tokens(Protocol::OpenaiResponses, 100, 50, 30),
            100
        );
        assert_eq!(
            prompt_total_tokens(Protocol::AnthropicMessages, 100, 50, 30),
            180
        );
        assert_eq!(prompt_total_tokens(Protocol::Ollama, 100, 50, 30), 100);
    }

    fn model_call_started(session: &str, seq: u64, call_id: &str) -> EventRecord {
        EventRecord::new(
            session,
            seq,
            StoredEvent::ModelCallStarted(ModelCallStarted {
                call_id: call_id.into(),
                provider_id: "provider".into(),
                model_id: "model".into(),
                protocol: Protocol::OpenaiChat,
            }),
        )
    }

    fn model_call_finished(
        session: &str,
        seq: u64,
        call_id: &str,
        input_tokens: u64,
    ) -> EventRecord {
        model_call_finished_full(
            session,
            seq,
            call_id,
            input_tokens,
            "provider",
            "model",
            Protocol::OpenaiChat,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn model_call_finished_full(
        session: &str,
        seq: u64,
        call_id: &str,
        input_tokens: u64,
        provider_id: &str,
        model_id: &str,
        protocol: Protocol,
        source: Option<&str>,
    ) -> EventRecord {
        EventRecord::new(
            session,
            seq,
            StoredEvent::ModelCallFinished(ModelCallFinished {
                call_id: call_id.into(),
                turn_id: TurnId::from("turn-1"),
                provider_id: provider_id.into(),
                model_id: model_id.into(),
                protocol,
                started: 0,
                first_byte_ms: None,
                ended: 1,
                input_tokens: Some(input_tokens),
                output_tokens: Some(1),
                reasoning_tokens: None,
                cache_read_tokens: Some(0),
                cache_write_tokens: None,
                stop_reason: Some("tool_calls".to_string()),
                error: None,
                error_code: None,
                source: source.map(str::to_string),
                caller: None,
                task_kind: None,
                routing: None,
                attempts: Vec::new(),
            }),
        )
    }

    fn item_completed(
        session: &str,
        seq: u64,
        item_id: &str,
        kind: &str,
        item: Value,
    ) -> EventRecord {
        EventRecord::new(
            session,
            seq,
            StoredEvent::ItemCompleted(ItemCompleted {
                item_id: item_id.into(),
                kind: kind.to_string(),
                text_preview: None,
                item: Some(item),
            }),
        )
    }

    #[test]
    fn analyze_synthetic_log_counts_delta_and_bytes() {
        let dir = TempDir::new().expect("temp dir");
        let path = dir.path().join("session.jsonl");

        let events = vec![
            EventRecord::new(
                "test-session",
                1,
                StoredEvent::UserMessage(UserMessage {
                    item_id: "user-1".into(),
                    text_preview: "Xin chào".to_string(),
                    content: vec![
                        ContentBlock::Text {
                            text: "Xin chào".to_string(),
                        },
                        ContentBlock::File {
                            path: "note.txt".to_string(),
                            range: None,
                        },
                    ],
                    system: None,
                    activity_title: None,
                    activity_ok: None,
                }),
            ),
            model_call_started("test-session", 2, "c1"),
            model_call_finished("test-session", 3, "c1", 1000),
            // Assistant của call 1 nằm sau started(1), trước started(2).
            EventRecord::new(
                "test-session",
                4,
                StoredEvent::ItemCompleted(ItemCompleted {
                    item_id: "assistant-1".into(),
                    kind: "agent_message".to_string(),
                    text_preview: None,
                    item: Some(json!({
                        "item_id": "assistant-1",
                        "kind": "assistant_message",
                        "text": "hello",
                        "tool_calls": [{
                            "tool": "t",
                            "arguments": "{}",
                            "tool_call_id": "call-1"
                        }]
                    })),
                }),
            ),
            EventRecord::new(
                "test-session",
                5,
                StoredEvent::ItemCompleted(ItemCompleted {
                    item_id: "tool-1".into(),
                    kind: "tool_result".to_string(),
                    text_preview: None,
                    item: Some(json!({
                        "item_id": "tool-1",
                        "kind": "tool_result",
                        "text": "ok"
                    })),
                }),
            ),
            EventRecord::new(
                "test-session",
                6,
                StoredEvent::ItemCompleted(ItemCompleted {
                    item_id: "missing-item".into(),
                    kind: "note".to_string(),
                    text_preview: None,
                    item: None,
                }),
            ),
            model_call_started("test-session", 7, "c2"),
            // Assistant của call 2 nằm sau started(2): phải thuộc call 3, không
            // được tính vào delta của chính call 2.
            EventRecord::new(
                "test-session",
                8,
                StoredEvent::ItemCompleted(ItemCompleted {
                    item_id: "assistant-2".into(),
                    kind: "agent_message".to_string(),
                    text_preview: None,
                    item: Some(json!({
                        "item_id": "assistant-2",
                        "kind": "assistant_message",
                        "text": "later"
                    })),
                }),
            ),
            model_call_finished("test-session", 9, "c2", 1005),
            EventRecord::new(
                "test-session",
                10,
                StoredEvent::ItemCompleted(ItemCompleted {
                    item_id: "tool-2".into(),
                    kind: "tool_result".to_string(),
                    text_preview: None,
                    item: Some(json!({
                        "item_id": "tool-2",
                        "kind": "tool_result",
                        "text": "zz"
                    })),
                }),
            ),
            model_call_started("test-session", 11, "c3"),
            model_call_finished("test-session", 12, "c3", 1015),
        ];
        append_batch(&path, &events).expect("append batch");

        let report = analyze_files(std::slice::from_ref(&path));
        assert_eq!(report.global.sessions, 1);
        assert_eq!(report.global.calls_with_usage, 3);
        assert_eq!(report.global.pairs_used, 2);
        assert_eq!(report.global.pairs_skipped_reset, 1);
        assert_eq!(report.global.skipped_file_blocks, 1);
        assert_eq!(report.global.skipped_items, 1);

        // Pair call 2: snapshot tại started(2) = "hello"(5) + "t"(1) + "{}"(2)
        // + "ok"(2) = 10 byte, delta = 5 token. "later" (assistant của call 2)
        // không được tính vào đây.
        // Pair call 3: snapshot tại started(3) = "later"(5) + "zz"(2) = 7
        // byte, delta = 1015 - 1005 = 10 token.
        assert_eq!(report.classes.other.n, 2);
        assert_eq!(report.classes.other.bytes, 17);
        assert_eq!(report.classes.other.tokens, 15);
        // estimate_tokens(10) = ceil(10 / 3.5) = 3 => (3 - 5) / 5 = -0.4;
        // estimate_tokens(7) = ceil(7 / 3.5) = 2 => (2 - 10) / 10 = -0.8;
        // median của [-0.4, -0.8] = -0.6.
        let signed = report
            .classes
            .other
            .median_signed_rel_error
            .expect("signed error");
        assert!((signed - (-0.6)).abs() < 1e-9, "signed = {signed}");
        assert!(report.classes.other.warning.is_some());
        assert_eq!(report.classes.json.n, 0);
    }

    #[test]
    fn analyze_two_files_resets_pair_between_sessions() {
        let dir = TempDir::new().expect("temp dir");
        let path_a = dir.path().join("a.jsonl");
        let path_b = dir.path().join("b.jsonl");

        append_batch(
            &path_a,
            &[
                model_call_started("session-a", 1, "a1"),
                model_call_finished("session-a", 2, "a1", 1000),
            ],
        )
        .expect("append batch a");
        append_batch(
            &path_b,
            &[
                EventRecord::new(
                    "session-b",
                    1,
                    StoredEvent::UserMessage(UserMessage {
                        item_id: "user-b".into(),
                        text_preview: "Xin chào".to_string(),
                        content: vec![ContentBlock::Text {
                            text: "Xin chào".to_string(),
                        }],
                        system: None,
                        activity_title: None,
                        activity_ok: None,
                    }),
                ),
                model_call_started("session-b", 2, "b1"),
                model_call_finished("session-b", 3, "b1", 1200),
            ],
        )
        .expect("append batch b");

        let report = analyze_files(&[path_a, path_b]);
        assert_eq!(report.global.sessions, 2);
        assert_eq!(report.global.calls_with_usage, 2);
        assert_eq!(report.global.pairs_used, 0);
        assert_eq!(report.global.pairs_skipped_reset, 2);
    }

    #[test]
    fn note_item_counts_rendered_prefix_bytes() {
        let dir = TempDir::new().expect("temp dir");
        let path = dir.path().join("note.jsonl");
        let text = "việc";
        let expected_bytes =
            u64::try_from(format!("[ghi chú hệ thống] {text}").len()).expect("len fits u64");

        append_batch(
            &path,
            &[
                model_call_started("session-note", 1, "c1"),
                model_call_finished("session-note", 2, "c1", 1000),
                item_completed(
                    "session-note",
                    3,
                    "note-1",
                    "note",
                    json!({"item_id": "note-1", "kind": "note", "text": text}),
                ),
                model_call_started("session-note", 4, "c2"),
                model_call_finished("session-note", 5, "c2", 1005),
            ],
        )
        .expect("append batch note");

        let report = analyze_files(std::slice::from_ref(&path));
        assert_eq!(report.global.pairs_used, 1);
        assert_eq!(report.classes.vietnamese.n, 1);
        assert_eq!(report.classes.vietnamese.bytes, expected_bytes);
    }

    #[test]
    fn pair_with_file_block_is_skipped() {
        let dir = TempDir::new().expect("temp dir");
        let path = dir.path().join("file.jsonl");

        append_batch(
            &path,
            &[
                model_call_started("session-file", 1, "c1"),
                model_call_finished("session-file", 2, "c1", 1000),
                EventRecord::new(
                    "session-file",
                    3,
                    StoredEvent::UserMessage(UserMessage {
                        item_id: "user-file".into(),
                        text_preview: "ok".to_string(),
                        content: vec![
                            ContentBlock::Text {
                                text: "ok".to_string(),
                            },
                            ContentBlock::File {
                                path: "a.rs".to_string(),
                                range: None,
                            },
                        ],
                        system: None,
                        activity_title: None,
                        activity_ok: None,
                    }),
                ),
                model_call_started("session-file", 4, "c2"),
                model_call_finished("session-file", 5, "c2", 1005),
            ],
        )
        .expect("append batch file");

        let report = analyze_files(std::slice::from_ref(&path));
        assert_eq!(report.global.calls_with_usage, 2);
        assert_eq!(report.global.pairs_used, 0);
        assert_eq!(report.global.pairs_skipped_reset, 1);
        assert_eq!(report.global.pairs_skipped_file_content, 1);
        assert_eq!(report.global.skipped_file_blocks, 1);
    }

    #[test]
    fn skips_external_agent_and_resets_on_model_identity_change() {
        let dir = TempDir::new().expect("temp dir");
        let path = dir.path().join("identity.jsonl");

        append_batch(
            &path,
            &[
                model_call_started("session-id", 1, "c1"),
                model_call_finished("session-id", 2, "c1", 1000),
                item_completed(
                    "session-id",
                    3,
                    "a1",
                    "agent_message",
                    json!({"item_id": "a1", "kind": "assistant_message", "text": "hello"}),
                ),
                model_call_started("session-id", 4, "c2"),
                model_call_finished("session-id", 5, "c2", 1010),
                model_call_finished_full(
                    "session-id",
                    6,
                    "external-1",
                    99_999,
                    "provider",
                    "model",
                    Protocol::OpenaiChat,
                    Some("external_agent"),
                ),
                item_completed(
                    "session-id",
                    7,
                    "a2",
                    "agent_message",
                    json!({"item_id": "a2", "kind": "assistant_message", "text": "later"}),
                ),
                model_call_started("session-id", 8, "c3"),
                model_call_finished_full(
                    "session-id",
                    9,
                    "c3",
                    1020,
                    "provider-2",
                    "model-2",
                    Protocol::OpenaiChat,
                    None,
                ),
                item_completed(
                    "session-id",
                    10,
                    "a3",
                    "agent_message",
                    json!({"item_id": "a3", "kind": "assistant_message", "text": "again"}),
                ),
                model_call_started("session-id", 11, "c4"),
                model_call_finished_full(
                    "session-id",
                    12,
                    "c4",
                    1030,
                    "provider-2",
                    "model-2",
                    Protocol::OpenaiChat,
                    None,
                ),
            ],
        )
        .expect("append batch identity");

        let report = analyze_files(std::slice::from_ref(&path));
        // External agent call bị bỏ hoàn toàn (không tính vào calls_with_usage).
        assert_eq!(report.global.calls_with_usage, 4);
        // c1 bị reset (chưa có call trước), c3 bị reset do đổi provider/model.
        assert_eq!(report.global.pairs_skipped_reset, 2);
        assert_eq!(report.global.pairs_used, 2);
        assert_eq!(report.classes.other.n, 2);
        assert_eq!(report.classes.other.bytes, 10);
        assert_eq!(report.classes.other.tokens, 20);
    }
}
