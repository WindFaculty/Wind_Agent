//! Auto model routing (`ModelRef::auto()`, DES-G4-028, ADR-G4-003):
//!
//! 1. Stage 1 eligibility (Rust): key present or auth none, supports tools when
//!    tools are present, context window >= estimate, circuit breaker not open,
//!    budget allows.
//! 2. Stage 2 classifier (only when >= 2 tiers have eligible models): asks the
//!    configured decision backend (`tier` and `task_type`) within `deadline_ms`
//!    (default 400 ms). If the Ollama classifier model is cold (`/api/ps`),
//!    classifies deterministically for this turn and warms the model in the
//!    background (`keep_alive: "10m"`) while respecting the single-resident
//!    VRAM rule. Any error or timeout falls back to the deterministic
//!    classifier (< 1 ms).
//! 3. Tier -> first eligible model (`free_first` prefers free/local); empty
//!    tier falls back to the next tier up, then down; nothing eligible returns
//!    a Vietnamese error.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use windagent_gateway_api::{
    DecisionBackend, DecisionBackendRef, ModelTier, Protocol, RoutingSource,
};
use windagent_types::{ModelId, ModelRef, ProviderId};

use crate::decision::{DecisionAnswer, DecisionClient, DecisionQuestion, DecisionRequest};
use crate::error::GatewayError;
use crate::ollama::{DEFAULT_CLASSIFIER_MODEL, OllamaModelInfo, same_ollama_model};

/// Default classification deadline in milliseconds (NFR-M2-002).
pub const DEFAULT_AUTO_DEADLINE_MS: u64 = 400;
/// Maximum context summary length passed to the Stage 2 classifier (DES-G4-028).
pub const MAX_CONTEXT_SUMMARY_CHARS: usize = 2_000;

pub const TASK_CHAT: &str = "chat";
pub const TASK_CODE: &str = "code";
pub const TASK_EDIT: &str = "edit";
pub const TASK_RESEARCH: &str = "research";
pub const TASK_BROWSE: &str = "browse";

pub const NO_ELIGIBLE_MODEL_VI: &str = "Không có model nào phù hợp cho chế độ tự động (Auto). Hãy kiểm tra khóa API, ngân sách hoặc Ollama.";

/// Turn inputs passed from the agent loop to auto model resolution.
#[derive(Debug, Clone)]
pub struct AutoResolveInput {
    /// Who is calling the model, for rule conditions.
    pub caller: windagent_model_routing::CallerKind,
    pub user_prompt: String,
    pub context_summary: String,
    pub has_tools: bool,
    pub estimated_tokens: u64,
}

/// Concrete model and decision metadata emitted as `SessionUpdate::RoutingDecided`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoResolution {
    pub chosen: ModelRef,
    pub protocol: Protocol,
    pub tier: ModelTier,
    pub task_type: String,
    pub source: RoutingSource,
    pub classifier: Option<ModelRef>,
    pub confidence: Option<String>,
    pub latency_ms: u64,
    pub note: Option<String>,
    /// Model cùng tầng (và tầng kế khi tầng đó chỉ có một model) để thử trước
    /// khi rơi xuống chuỗi dự phòng suy ra từ catalog (quality guard).
    pub fallback_models: Vec<ModelRef>,
    /// Which routing rule, tier or fallback picked the first model; `None`
    /// when no routing config was saved (legacy path).
    pub route: Option<windagent_model_routing::Cause>,
}

/// Stage-1 eligible model candidate in a tier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EligibleModel {
    pub reference: ModelRef,
    pub protocol: Protocol,
    pub free: bool,
    pub local: bool,
}

/// Stage-1 eligible models partitioned by tier.
#[derive(Debug, Clone, Default)]
pub struct TierPools {
    pub light: Vec<EligibleModel>,
    pub standard: Vec<EligibleModel>,
    pub strong: Vec<EligibleModel>,
}

impl TierPools {
    #[must_use]
    pub fn populated_tier_count(&self) -> usize {
        usize::from(!self.light.is_empty())
            + usize::from(!self.standard.is_empty())
            + usize::from(!self.strong.is_empty())
    }

    #[must_use]
    pub fn only_populated_tier(&self) -> Option<ModelTier> {
        match (
            !self.light.is_empty(),
            !self.standard.is_empty(),
            !self.strong.is_empty(),
        ) {
            (true, false, false) => Some(ModelTier::Light),
            (false, true, false) => Some(ModelTier::Standard),
            (false, false, true) => Some(ModelTier::Strong),
            _ => None,
        }
    }

    #[must_use]
    pub fn for_tier(&self, tier: ModelTier) -> &[EligibleModel] {
        match tier {
            ModelTier::Light => &self.light,
            ModelTier::Standard => &self.standard,
            ModelTier::Strong => &self.strong,
        }
    }

    /// Picks the first eligible model in `desired` (preferring free/local first
    /// when `free_first` is set), falling back to the next tier up, then down.
    #[must_use]
    pub fn pick(&self, desired: ModelTier, free_first: bool) -> Option<(ModelTier, EligibleModel)> {
        let order = match desired {
            ModelTier::Light => [ModelTier::Light, ModelTier::Standard, ModelTier::Strong],
            ModelTier::Standard => [ModelTier::Standard, ModelTier::Strong, ModelTier::Light],
            ModelTier::Strong => [ModelTier::Strong, ModelTier::Standard, ModelTier::Light],
        };
        for tier in order {
            let candidates = self.for_tier(tier);
            if candidates.is_empty() {
                continue;
            }
            if free_first
                && let Some(free) = candidates
                    .iter()
                    .find(|candidate| candidate.free || candidate.local)
            {
                return Some((tier, free.clone()));
            }
            return Some((tier, candidates[0].clone()));
        }
        None
    }
}

/// Output of the deterministic (< 1 ms) Vietnamese + English classifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeterministicDecision {
    pub tier: ModelTier,
    pub task_type: &'static str,
    pub note: &'static str,
}

/// Default classifier when `settings.auto_model` is unset: local Ollama
/// `tev1:4b-q4_K_M` when `/api/tags` lists it, otherwise `None`.
#[must_use]
pub fn default_classifier(discovered_ollama: &[OllamaModelInfo]) -> Option<DecisionBackendRef> {
    discovered_ollama
        .iter()
        .any(|model| same_ollama_model(&model.name, DEFAULT_CLASSIFIER_MODEL))
        .then(|| DecisionBackendRef {
            backend: DecisionBackend::Ollama,
            model: DEFAULT_CLASSIFIER_MODEL.to_string(),
        })
}

/// Maps a `DecisionBackendRef` to the `ModelRef` reported in `RoutingDecided.classifier`.
#[must_use]
pub fn classifier_model_ref(reference: &DecisionBackendRef) -> ModelRef {
    let provider = match reference.backend {
        DecisionBackend::Ollama => "ollama",
        DecisionBackend::Openrouter => "openrouter",
        DecisionBackend::Gemini => "gemini",
    };
    ModelRef {
        provider_id: ProviderId::from(provider),
        model_id: ModelId::from(reference.model.as_str()),
    }
}

/// Fast (< 1 ms) deterministic length + keyword cascade for Vietnamese and
/// English prompts.
#[must_use]
pub fn classify_deterministic(prompt: &str) -> DeterministicDecision {
    let trimmed = prompt.trim();
    if trimmed.is_empty() {
        return DeterministicDecision {
            tier: ModelTier::Light,
            task_type: TASK_CHAT,
            note: "Phân loại nhanh: tin nhắn ngắn.",
        };
    }

    let lower = trimmed.to_lowercase();
    let char_len = trimmed.chars().count();
    let line_count = trimmed.lines().count();
    let tokens = tokenize_words(&lower);

    let has_browse = is_browse_prompt(&lower, &tokens);
    let has_research = is_research_prompt(&lower, &tokens);
    let has_edit = is_edit_prompt(&lower, &tokens);
    let has_code = is_code_prompt(&lower, &tokens);

    if char_len <= 60
        && !has_browse
        && !has_research
        && !has_edit
        && !has_code
        && is_short_greeting(&lower, &tokens)
    {
        return DeterministicDecision {
            tier: ModelTier::Light,
            task_type: TASK_CHAT,
            note: "Phân loại nhanh: lời chào / hội thoại ngắn.",
        };
    }

    let task_type = if has_browse {
        TASK_BROWSE
    } else if has_research && !has_edit {
        TASK_RESEARCH
    } else if has_edit {
        TASK_EDIT
    } else if has_code {
        TASK_CODE
    } else {
        TASK_CHAT
    };

    if is_strong_prompt(&lower, &tokens, char_len, line_count) {
        return DeterministicDecision {
            tier: ModelTier::Strong,
            task_type,
            note: "Phân loại nhanh: yêu cầu dài hoặc nhiều bước.",
        };
    }

    if task_type == TASK_CHAT && char_len <= 160 && line_count <= 3 {
        return DeterministicDecision {
            tier: ModelTier::Light,
            task_type: TASK_CHAT,
            note: "Phân loại nhanh: câu hỏi ngắn.",
        };
    }

    DeterministicDecision {
        tier: ModelTier::Standard,
        task_type,
        note: "Phân loại nhanh theo từ khóa tác vụ.",
    }
}

/// Builds the state text sent to the Stage 2 decision backend: user prompt plus
/// context summary truncated to at most 2,000 characters.
#[must_use]
pub fn build_classifier_state(user_prompt: &str, context_summary: &str) -> String {
    let prompt = user_prompt.trim();
    let summary = truncate_chars(context_summary.trim(), MAX_CONTEXT_SUMMARY_CHARS);
    if summary.is_empty() {
        format!("User prompt:\n{prompt}")
    } else {
        format!("User prompt:\n{prompt}\n\nContext summary:\n{summary}")
    }
}

/// Builds the two canonical choice questions (`tier` and `task_type`) for Stage 2.
#[must_use]
pub fn classifier_questions() -> BTreeMap<String, DecisionQuestion> {
    BTreeMap::from([
        (
            "tier".to_string(),
            DecisionQuestion::Choice {
                instructions: "Select the model capability tier required to answer the user prompt accurately.".to_string(),
                criteria: BTreeMap::from([
                    (
                        "light".to_string(),
                        "Short greeting, quick factual question, or trivial single-sentence chat.".to_string(),
                    ),
                    (
                        "standard".to_string(),
                        "Typical coding, single-file edit, debugging, web research, or browsing task.".to_string(),
                    ),
                    (
                        "strong".to_string(),
                        "Complex multi-file refactor, system architecture, hard debugging, or multi-step planning.".to_string(),
                    ),
                ]),
            },
        ),
        (
            "task_type".to_string(),
            DecisionQuestion::Choice {
                instructions: "Classify the primary task type of the user prompt.".to_string(),
                criteria: BTreeMap::from([
                    (
                        TASK_CHAT.to_string(),
                        "General conversation, greeting, or conceptual explanation.".to_string(),
                    ),
                    (
                        TASK_CODE.to_string(),
                        "Writing code, explaining code, running tests, or diagnosing bugs.".to_string(),
                    ),
                    (
                        TASK_EDIT.to_string(),
                        "Editing, refactoring, renaming, or patching existing project files.".to_string(),
                    ),
                    (
                        TASK_RESEARCH.to_string(),
                        "Searching the web, looking up news, docs, or comparing options.".to_string(),
                    ),
                    (
                        TASK_BROWSE.to_string(),
                        "Opening a website, clicking UI elements, filling forms, or browser automation.".to_string(),
                    ),
                ]),
            },
        ),
    ])
}

/// Runs the Stage 2 decision flow against an explicit [`DecisionClient`] and
/// resolves a concrete [`AutoResolution`] from `pools`.
///
/// If `pools` has 0 eligible models, returns a Vietnamese error. If only 1 tier
/// has eligible models or `classifier` is `None`, skips the decision call and
/// uses the deterministic classifier.
pub async fn resolve_with_classifier(
    pools: &TierPools,
    input: &AutoResolveInput,
    free_first: bool,
    deadline: Duration,
    classifier: Option<Arc<dyn DecisionClient>>,
    cold_note: Option<String>,
) -> Result<AutoResolution, GatewayError> {
    if pools.populated_tier_count() == 0 {
        return Err(GatewayError::Client {
            status: 400,
            body: NO_ELIGIBLE_MODEL_VI.to_string(),
        });
    }

    let started = Instant::now();
    let det = classify_deterministic(&input.user_prompt);

    // Stage 2 only runs when >= 2 tiers have eligible models.
    if let Some(only_tier) = pools.only_populated_tier() {
        let (chosen_tier, model) =
            pools
                .pick(only_tier, free_first)
                .ok_or_else(|| GatewayError::Client {
                    status: 400,
                    body: NO_ELIGIBLE_MODEL_VI.to_string(),
                })?;
        return Ok(AutoResolution {
            chosen: model.reference,
            protocol: model.protocol,
            tier: chosen_tier,
            task_type: det.task_type.to_string(),
            source: RoutingSource::Deterministic,
            classifier: None,
            confidence: None,
            latency_ms: elapsed_ms(started.elapsed()),
            note: Some(
                "Chỉ còn một tầng model khả dụng; chọn trực tiếp không cần phân loại.".to_string(),
            ),
            fallback_models: Vec::new(),
            route: None,
        });
    }

    let Some(client) = classifier else {
        let (chosen_tier, model) =
            pools
                .pick(det.tier, free_first)
                .ok_or_else(|| GatewayError::Client {
                    status: 400,
                    body: NO_ELIGIBLE_MODEL_VI.to_string(),
                })?;
        let note = cold_note.unwrap_or_else(|| fallback_note(det.tier, chosen_tier, det.note));
        return Ok(AutoResolution {
            chosen: model.reference,
            protocol: model.protocol,
            tier: chosen_tier,
            task_type: det.task_type.to_string(),
            source: RoutingSource::Deterministic,
            classifier: None,
            confidence: None,
            latency_ms: elapsed_ms(started.elapsed()),
            note: Some(note),
            fallback_models: Vec::new(),
            route: None,
        });
    };

    let backend_ref = DecisionBackendRef {
        backend: client.backend(),
        model: client.model().to_string(),
    };
    let classifier_ref = classifier_model_ref(&backend_ref);
    let request = DecisionRequest {
        state: build_classifier_state(&input.user_prompt, &input.context_summary),
        questions: classifier_questions(),
        images: Vec::new(),
        deadline,
    };

    match client.decide(&request).await {
        Ok(result) => {
            if let Some(DecisionAnswer::Choice {
                choice: tier_str,
                confidence,
                ..
            }) = result.answers.get("tier")
                && let Some(desired_tier) = parse_tier(tier_str)
            {
                let task_type = match result.answers.get("task_type") {
                    Some(DecisionAnswer::Choice { choice, .. }) => choice.clone(),
                    _ => det.task_type.to_string(),
                };
                let (chosen_tier, model) =
                    pools
                        .pick(desired_tier, free_first)
                        .ok_or_else(|| GatewayError::Client {
                            status: 400,
                            body: NO_ELIGIBLE_MODEL_VI.to_string(),
                        })?;
                let note = if chosen_tier != desired_tier {
                    Some(format!(
                        "Tầng {} trống; đã chuyển sang tầng {}.",
                        tier_label(desired_tier),
                        tier_label(chosen_tier)
                    ))
                } else {
                    None
                };
                return Ok(AutoResolution {
                    chosen: model.reference,
                    protocol: model.protocol,
                    tier: chosen_tier,
                    task_type,
                    source: RoutingSource::DecisionModel,
                    classifier: Some(classifier_ref),
                    confidence: confidence.map(format_confidence),
                    latency_ms: result.latency_ms,
                    note,
                    fallback_models: Vec::new(),
                    route: None,
                });
            }
            // Classifier did not produce a valid tier -> deterministic fallback.
            let (chosen_tier, model) =
                pools
                    .pick(det.tier, free_first)
                    .ok_or_else(|| GatewayError::Client {
                        status: 400,
                        body: NO_ELIGIBLE_MODEL_VI.to_string(),
                    })?;
            Ok(AutoResolution {
                chosen: model.reference,
                protocol: model.protocol,
                tier: chosen_tier,
                task_type: det.task_type.to_string(),
                source: RoutingSource::Deterministic,
                classifier: Some(classifier_ref),
                confidence: None,
                latency_ms: elapsed_ms(started.elapsed()),
                note: Some(
                    "Model phân loại không trả nhãn hợp lệ; dùng phân loại nhanh.".to_string(),
                ),
                fallback_models: Vec::new(),
                route: None,
            })
        }
        Err(_) => {
            let (chosen_tier, model) =
                pools
                    .pick(det.tier, free_first)
                    .ok_or_else(|| GatewayError::Client {
                        status: 400,
                        body: NO_ELIGIBLE_MODEL_VI.to_string(),
                    })?;
            Ok(AutoResolution {
                chosen: model.reference,
                protocol: model.protocol,
                tier: chosen_tier,
                task_type: det.task_type.to_string(),
                source: RoutingSource::Deterministic,
                classifier: Some(classifier_ref),
                confidence: None,
                latency_ms: elapsed_ms(started.elapsed()),
                note: Some("Model phân loại quá hạn hoặc lỗi; dùng phân loại nhanh.".to_string()),
                fallback_models: Vec::new(),
                route: None,
            })
        }
    }
}

pub(crate) fn parse_tier(raw: &str) -> Option<ModelTier> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "light" => Some(ModelTier::Light),
        "standard" => Some(ModelTier::Standard),
        "strong" => Some(ModelTier::Strong),
        _ => None,
    }
}

fn tier_label(tier: ModelTier) -> &'static str {
    match tier {
        ModelTier::Light => "light",
        ModelTier::Standard => "standard",
        ModelTier::Strong => "strong",
    }
}

fn fallback_note(desired: ModelTier, chosen: ModelTier, base: &str) -> String {
    if desired == chosen {
        base.to_string()
    } else {
        format!(
            "{base} Tầng {} trống; đã chuyển sang tầng {}.",
            tier_label(desired),
            tier_label(chosen)
        )
    }
}

pub(crate) fn format_confidence(value: f64) -> String {
    let clamped = value.clamp(0.0, 1.0);
    let rendered = format!("{clamped:.4}");
    let trimmed = rendered.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

fn elapsed_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn tokenize_words(lower: &str) -> Vec<&str> {
    lower
        .split(|ch: char| !ch.is_alphanumeric() && ch != '_' && ch != '-')
        .filter(|token| !token.is_empty())
        .collect()
}

fn has_any_word(tokens: &[&str], words: &[&str]) -> bool {
    tokens.iter().any(|token| words.contains(token))
}

fn has_any_phrase(lower: &str, phrases: &[&str]) -> bool {
    phrases.iter().any(|phrase| lower.contains(phrase))
}

fn is_short_greeting(lower: &str, tokens: &[&str]) -> bool {
    const PHRASES: &[&str] = &[
        "xin chào",
        "xin chao",
        "chào bạn",
        "chao ban",
        "chào buổi",
        "cảm ơn",
        "cam on",
        "thank you",
        "good morning",
        "good afternoon",
        "good evening",
        "tạm biệt",
        "bạn khỏe không",
        "how are you",
        "who are you",
        "bạn là ai",
    ];
    const WORDS: &[&str] = &[
        "hi", "hello", "hey", "chào", "chao", "alo", "thanks", "thx", "ok", "okay", "oke", "bye",
        "yo", "helo",
    ];
    has_any_phrase(lower, PHRASES) || has_any_word(tokens, WORDS)
}

fn is_browse_prompt(lower: &str, tokens: &[&str]) -> bool {
    const PHRASES: &[&str] = &[
        "open website",
        "open the website",
        "open page",
        "open the page",
        "open url",
        "open in browser",
        "fill form",
        "fill out the form",
        "navigate to",
        "go to http",
        "visit http",
        "mở trang",
        "mo trang",
        "trang web",
        "trình duyệt",
        "trinh duyet",
        "bấm vào",
        "bam vao",
        "nhấn vào",
        "nhan vao",
        "nhấp vào",
        "điền form",
        "vào trang",
        "mở web",
        "truy cập trang",
        "đăng nhập vào",
    ];
    const WORDS: &[&str] = &[
        "website",
        "webpage",
        "browser",
        "click",
        "scroll",
        "screenshot",
    ];
    if has_any_phrase(lower, PHRASES) || has_any_word(tokens, WORDS) {
        return true;
    }
    let has_url = lower.contains("http://") || lower.contains("https://") || lower.contains("www.");
    has_url && has_any_word(tokens, &["open", "mở", "mo", "visit", "vào", "browse"])
}

fn is_research_prompt(lower: &str, tokens: &[&str]) -> bool {
    const PHRASES: &[&str] = &[
        "look up",
        "latest news",
        "find out",
        "release notes",
        "what happened",
        "web search",
        "search the web",
        "search for",
        "tìm kiếm",
        "tim kiem",
        "tìm hiểu",
        "tra cứu",
        "tra cuu",
        "tin tức",
        "tin tuc",
        "mới nhất",
        "moi nhat",
        "tìm thông tin",
        "tìm trên mạng",
        "tìm tài liệu",
        "so sánh",
    ];
    const WORDS: &[&str] = &["search", "lookup", "news", "research", "tìm"];
    has_any_phrase(lower, PHRASES) || has_any_word(tokens, WORDS)
}

fn is_edit_prompt(lower: &str, tokens: &[&str]) -> bool {
    const PHRASES: &[&str] = &[
        "update file",
        "fix bug",
        "fix the",
        "fix this",
        "add feature",
        "delete file",
        "chỉnh sửa",
        "chinh sua",
        "tái cấu trúc",
        "tai cau truc",
        "cập nhật tệp",
        "cập nhật file",
        "đổi tên",
        "viết lại",
        "vá lỗi",
        "sửa lỗi",
        "sua loi",
        "thêm tính năng",
        "triển khai",
    ];
    const WORDS: &[&str] = &[
        "edit",
        "refactor",
        "modify",
        "rewrite",
        "patch",
        "rename",
        "migrate",
        "implement",
        "sửa",
    ];
    has_any_phrase(lower, PHRASES) || has_any_word(tokens, WORDS)
}

fn is_code_prompt(lower: &str, tokens: &[&str]) -> bool {
    if lower.contains("```") {
        return true;
    }
    const PHRASES: &[&str] = &[
        "unit test",
        "stack trace",
        "viết code",
        "viet code",
        "lập trình",
        "lap trinh",
        "viết hàm",
        "viet ham",
        "kiểm thử",
        "chạy test",
        "lỗi biên dịch",
        "gỡ lỗi",
        "mã nguồn",
        "thuật toán",
        "viết chương trình",
    ];
    const WORDS: &[&str] = &[
        "code",
        "function",
        "class",
        "struct",
        "enum",
        "trait",
        "compile",
        "cargo",
        "test",
        "tests",
        "bug",
        "bugs",
        "error",
        "traceback",
        "debug",
        "script",
        "algorithm",
        "sql",
        "rust",
        "typescript",
        "python",
        "regex",
        "api",
        "endpoint",
        "crate",
    ];
    has_any_phrase(lower, PHRASES) || has_any_word(tokens, WORDS)
}

fn is_strong_prompt(lower: &str, tokens: &[&str], char_len: usize, line_count: usize) -> bool {
    if char_len >= 600 || line_count >= 12 {
        return true;
    }
    let has_numbered_steps = (lower.contains("1.") && lower.contains("2."))
        || (lower.contains("1)") && lower.contains("2)"));
    let bullet_lines = lower
        .lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            trimmed.starts_with("- ") || trimmed.starts_with("* ")
        })
        .count();
    let has_sequence_words = (has_any_word(tokens, &["first"])
        && has_any_word(tokens, &["second", "then", "finally"]))
        || (lower.contains("bước 1") && lower.contains("bước 2"))
        || (lower.contains("sau đó") && (lower.contains("cuối cùng") || lower.contains("rồi")));
    // A medium-length request that enumerates several parts ("covering a, b,
    // c and d") is multi-step even without numbering.
    let enumerated_parts = char_len >= 120 && lower.matches(',').count() >= 3;
    if has_numbered_steps || bullet_lines >= 3 || has_sequence_words || enumerated_parts {
        return true;
    }
    const STRONG_PHRASES: &[&str] = &[
        "architecture",
        "redesign",
        "refactor entire",
        "refactor the",
        "multi-file",
        "multiple files",
        "across all",
        "step by step",
        "step-by-step",
        "end-to-end",
        "from scratch",
        "optimize performance",
        "security audit",
        "root cause",
        "race condition",
        "deadlock",
        "comprehensive",
        "plan and implement",
        "migration plan",
        "migrate ",
        "zero downtime",
        "zero-downtime",
        "design a ",
        "design the ",
        "trade-off",
        "tradeoff",
        "kế hoạch chuyển",
        "di chuyển dữ liệu",
        "thiết kế hệ thống",
        "đánh đổi",
        "kiến trúc",
        "kien truc",
        "thiết kế lại",
        "toàn bộ",
        "toan bo",
        "nhiều tệp",
        "nhiều file",
        "từng bước",
        "từ đầu",
        "tối ưu hiệu năng",
        "kiểm toán bảo mật",
        "nguyên nhân gốc",
        "phân tích sâu",
        "lập kế hoạch",
    ];
    has_any_phrase(lower, STRONG_PHRASES)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_deterministic_routes_short_greeting_to_light_tier() {
        let decision = classify_deterministic("hello");
        assert_eq!(decision.tier, ModelTier::Light);
    }

    #[test]
    fn classify_deterministic_routes_code_task_to_standard_or_strong() {
        let decision = classify_deterministic("fix a rust compile error in Cargo.toml");
        assert!(matches!(
            decision.tier,
            ModelTier::Standard | ModelTier::Strong
        ));
    }

    #[test]
    fn classify_deterministic_routes_architecture_refactor_to_strong_tier() {
        let decision = classify_deterministic(
            "Design a zero-downtime migration plan and refactor the architecture across multiple files step by step",
        );
        assert_eq!(decision.tier, ModelTier::Strong);
    }

    #[test]
    fn classify_deterministic_routes_vietnamese_deep_analysis_to_strong_tier() {
        let decision = classify_deterministic(
            "Hãy lập kế hoạch thiết kế hệ thống và kiểm toán bảo mật từng bước",
        );
        assert_eq!(decision.tier, ModelTier::Strong);
    }

    #[test]
    fn classify_deterministic_routes_long_multiline_prompt_to_strong_tier() {
        let long_prompt = "line of specification\n".repeat(15);
        let decision = classify_deterministic(&long_prompt);
        assert_eq!(decision.tier, ModelTier::Strong);
    }

    #[test]
    fn classify_deterministic_handles_empty_prompt_without_panicking() {
        let decision = classify_deterministic("");
        assert_eq!(decision.tier, ModelTier::Light);
    }
}
