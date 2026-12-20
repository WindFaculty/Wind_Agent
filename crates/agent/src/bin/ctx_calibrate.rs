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
use windagent_agent::context::estimate_tokens;
use windagent_protocol::v3::{ContentBlock, Protocol, SessionId};
use windagent_store::eventlog::{EventRecord, ItemCompleted, StoredEvent, read_log};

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
/// - `vietnamese`: có ≥ 5 ký tự chữ cái không-ASCII, hoặc tỉ lệ chữ cái
///   không-ASCII ≥ 2% tổng chữ cái; và không phải JSON.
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
    let mut non_ascii_alpha = 0u64;
    for ch in text.chars() {
        if ch.is_alphabetic() {
            if ch.is_ascii() {
                ascii_alpha += 1;
            } else {
                non_ascii_alpha += 1;
            }
        }
    }
    let total_alpha = ascii_alpha + non_ascii_alpha;
    if non_ascii_alpha >= 5 || (non_ascii_alpha > 0 && non_ascii_alpha * 50 >= total_alpha) {
        return ContentClass::Vietnamese;
    }

    if looks_like_code(trimmed) {
        return ContentClass::Code;
    }
    ContentClass::Other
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

struct Calibration {
    sessions: HashSet<SessionId>,
    calls_with_usage: u64,
    pairs_used: u64,
    pairs_skipped_reset: u64,
    pairs_skipped_nonmonotonic: u64,
    pairs_skipped_empty: u64,
    skipped_file_blocks: u64,
    skipped_items: u64,
    prev_total: Option<u64>,
    chunks: Vec<(ContentClass, u64)>,
    snapshot: Option<Vec<(ContentClass, u64)>>,
    overall: Vec<Sample>,
    classes: [Vec<Sample>; 5],
}

impl Calibration {
    fn new() -> Self {
        Self {
            sessions: HashSet::new(),
            calls_with_usage: 0,
            pairs_used: 0,
            pairs_skipped_reset: 0,
            pairs_skipped_nonmonotonic: 0,
            pairs_skipped_empty: 0,
            skipped_file_blocks: 0,
            skipped_items: 0,
            prev_total: None,
            chunks: Vec::new(),
            snapshot: None,
            overall: Vec::new(),
            classes: std::array::from_fn(|_| Vec::new()),
        }
    }

    fn process_events(&mut self, events: &[EventRecord]) {
        for record in events {
            self.sessions.insert(record.session_id.clone());
            match &record.event {
                StoredEvent::UserMessage(message) => {
                    for block in &message.content {
                        match block {
                            ContentBlock::Text { text } => self.push_chunk(text),
                            ContentBlock::File { .. } => self.skipped_file_blocks += 1,
                        }
                    }
                }
                StoredEvent::ItemCompleted(item) => self.handle_item(item),
                StoredEvent::ModelCallStarted(_) => {
                    // Log ghi `model_call_started(k) -> item assistant(k) ->
                    // model_call_finished(k)`, nên nội dung mới của call k là
                    // các chunk tích luỹ trước `model_call_started(k)` (giữa
                    // started(k-1) và started(k)); item sau started(k) thuộc
                    // call k+1.
                    let snapshot = std::mem::take(&mut self.chunks);
                    self.snapshot = Some(snapshot);
                }
                StoredEvent::ModelCallFinished(call) => {
                    if let Some(input_tokens) = call.input_tokens {
                        let total = prompt_total_tokens(
                            call.protocol,
                            input_tokens,
                            call.cache_read_tokens.unwrap_or(0),
                            call.cache_write_tokens.unwrap_or(0),
                        );
                        self.on_model_call(total);
                    }
                }
                StoredEvent::Compaction(_)
                | StoredEvent::Rewound(_)
                | StoredEvent::ModelChanged(_) => {
                    self.prev_total = None;
                    self.chunks.clear();
                    self.snapshot = None;
                }
                _ => {}
            }
        }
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
            // `user_message` item trùng với event `user_message`; note/error/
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

    fn on_model_call(&mut self, total: u64) {
        self.calls_with_usage += 1;
        // Dùng snapshot tại ModelCallStarted vừa qua; log cũ không có
        // ModelCallStarted thì fallback lấy pending chunks tại đây.
        let chunks = match self.snapshot.take() {
            Some(chunks) => chunks,
            None => std::mem::take(&mut self.chunks),
        };
        if let Some(prev) = self.prev_total {
            let delta_bytes: u64 = chunks.iter().map(|(_, bytes)| *bytes).sum();
            if delta_bytes == 0 {
                self.pairs_skipped_empty += 1;
            } else if total <= prev {
                self.pairs_skipped_nonmonotonic += 1;
            } else {
                self.record_pair(&chunks, delta_bytes, total - prev);
            }
        } else {
            self.pairs_skipped_reset += 1;
        }
        self.prev_total = Some(total);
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

fn analyze_files(files: &[PathBuf]) -> Report {
    let mut calibration = Calibration::new();
    for path in files {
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
            collect_jsonl(&input, &mut files);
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
    use windagent_protocol::v3::TurnId;
    use windagent_store::eventlog::{
        ItemCompleted, ModelCallFinished, ModelCallStarted, UserMessage, append_batch,
    };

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

    fn model_call_started(seq: u64) -> EventRecord {
        EventRecord::new(
            "test-session",
            seq,
            StoredEvent::ModelCallStarted(ModelCallStarted {
                call_id: format!("call-{seq}").into(),
                provider_id: "provider".into(),
                model_id: "model".into(),
                protocol: Protocol::OpenaiChat,
            }),
        )
    }

    fn model_call_finished(seq: u64, input_tokens: u64) -> EventRecord {
        EventRecord::new(
            "test-session",
            seq,
            StoredEvent::ModelCallFinished(ModelCallFinished {
                call_id: format!("call-{seq}").into(),
                turn_id: TurnId::from("turn-1"),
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
                stop_reason: Some("tool_calls".to_string()),
                error: None,
                source: None,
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
                }),
            ),
            model_call_started(2),
            model_call_finished(3, 1000),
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
            model_call_started(7),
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
            model_call_finished(9, 1005),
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
            model_call_started(11),
            model_call_finished(12, 1015),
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
}
