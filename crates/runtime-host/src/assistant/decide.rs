//! Decision model: bounded predicate / choice / score questions answered by a
//! configured remote decision backend (`gemini-decision-1`, OpenRouter
//! Decisions, Ollama) with an offline multilingual heuristic fallback.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use windagent_gateway::{
    DecisionAnswer, DecisionClient, DecisionQuestion, DecisionRequest, HttpDecisionClient,
};
use windagent_protocol::v3::ProviderId;

use crate::state::HostState;

const RISK_TIMEOUT: Duration = Duration::from_millis(2_500);

/// Offline phrase lists. Matching is token/phrase based on a normalized,
/// space-padded string so `send_button` matches `send` but `postcard` or
/// `deleted items` do not.
const RISKY_PHRASES: &[&str] = &[
    "send",
    "submit",
    "reply",
    "forward",
    "publish",
    "post",
    "tweet",
    "delete",
    "remove",
    "erase",
    "empty trash",
    "permanently",
    "uninstall",
    "format",
    "format c",
    "drop table",
    "rm -rf",
    "buy",
    "purchase",
    "pay",
    "checkout",
    "place order",
    "transfer",
    "wire",
    "password",
    "passcode",
    "passphrase",
    "credential",
    "api key",
    "secret key",
    "private key",
    "sign in",
    "log in",
    "unsubscribe",
    "cancel subscription",
    "cancel membership",
    "cancel account",
    "cancel order",
    "gửi",
    "gui",
    "xóa",
    "xoá",
    "xoa",
    "xóa vĩnh viễn",
    "xoá vĩnh viễn",
    "xóa tài khoản",
    "thanh toán",
    "thanh toan",
    "mua",
    "đặt hàng",
    "dat hang",
    "chuyển khoản",
    "chuyen khoan",
    "mật khẩu",
    "mat khẩu",
    "mat khau",
    "đăng nhập",
    "dang nhap",
    "đăng ký",
    "dang ky",
    "hủy",
    "huỷ",
    "huy",
    "hủy đăng ký",
    "huy dang ky",
    "envoyer",
    "supprimer",
    "payer",
    "acheter",
    "enviar",
    "eliminar",
    "pagar",
    "comprar",
    "senden",
    "löschen",
    "bezahlen",
    "kaufen",
    "отправить",
    "удалить",
    "оплатить",
    "发送",
    "删除",
    "支付",
    "送信",
    "削除",
    "支払",
    "보내기",
    "삭제",
    "결제",
];

const MILD_PHRASES: &[&str] = &[
    "save",
    "download",
    "install",
    "accept",
    "share",
    "invite",
    "close",
    "lưu",
    "luu",
    "tải xuống",
    "cài đặt",
    "chấp nhận",
    "chia sẻ",
    "mời",
    "đóng",
    "dong",
];

fn fold_char(ch: char) -> char {
    match ch {
        // Cyrillic visual look-alikes.
        '\u{0430}' => 'a',
        '\u{0435}' => 'e',
        '\u{043e}' => 'o',
        '\u{0440}' => 'p',
        '\u{0441}' => 'c',
        '\u{0445}' => 'x',
        '\u{0443}' => 'y',
        '\u{0456}' => 'i',
        '\u{0458}' => 'j',
        '\u{0455}' => 's',
        '\u{0501}' => 'd',
        // Greek look-alikes.
        '\u{03b1}' => 'a',
        '\u{03bf}' => 'o',
        '\u{03b5}' => 'e',
        '\u{03b9}' => 'i',
        '\u{03c1}' => 'p',
        '\u{03c4}' => 't',
        '\u{03ba}' => 'k',
        other => other,
    }
}

fn normalize_reading(text: &str, strip_marks: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_space = true;
    for raw in text.chars() {
        let ch = fold_char(raw);
        if matches!(
            ch,
            '\u{200B}'..='\u{200F}' | '\u{FEFF}' | '\u{2060}' | '\u{00AD}'
        ) {
            continue;
        }
        if strip_marks && ('\u{0300}'..='\u{036F}').contains(&ch) {
            continue;
        }
        let normalized = if ch.is_alphanumeric() {
            ch.to_lowercase().next().unwrap_or(ch)
        } else {
            ' '
        };
        if normalized == ' ' {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
        } else {
            out.push(normalized);
            last_space = false;
        }
    }
    out.trim().to_string()
}

fn readings(text: &str) -> [String; 2] {
    [
        normalize_reading(text, false),
        normalize_reading(text, true),
    ]
}

fn contains_phrase(reading: &str, phrase: &str) -> bool {
    if reading.is_empty() || phrase.is_empty() {
        return false;
    }
    let padded = format!(" {reading} ");
    let needle = format!(" {} ", phrase.trim());
    padded.contains(&needle)
}

/// True when the text contains actions Freefall treats as irreversible or
/// high-stakes (send/delete/pay/credentials) in one of the supported languages.
#[must_use]
pub fn is_risky_text(text: &str) -> bool {
    let readings = readings(text);
    RISKY_PHRASES.iter().any(|phrase| {
        readings
            .iter()
            .any(|reading| contains_phrase(reading, &normalize_reading(phrase, true)))
    })
}

/// True for lower-stakes mutating verbs.
#[must_use]
pub fn is_mild_text(text: &str) -> bool {
    let readings = readings(text);
    MILD_PHRASES.iter().any(|phrase| {
        readings
            .iter()
            .any(|reading| contains_phrase(reading, &normalize_reading(phrase, true)))
    })
}

/// Offline risk score in `0..=levels-1`.
#[must_use]
pub fn local_risk_level(text: &str, levels: u32) -> u32 {
    let top = levels.saturating_sub(1).max(1);
    if is_risky_text(text) {
        top
    } else if is_mild_text(text) {
        (top / 2).max(1)
    } else {
        0
    }
}

/// Offline "is this addressed to the assistant?" predicate.
#[allow(dead_code)] // kept for tests and callers that gate voice input without a remote decider
#[must_use]
pub fn local_addressed(text: &str) -> f64 {
    let normalized = normalize_reading(text, true);
    if normalized.is_empty() {
        return 0.3;
    }
    let lower = normalized.to_ascii_lowercase();
    let polite_prefixes = [
        "please ",
        "hey freefall ",
        "hey ",
        "can you ",
        "could you ",
        "would you ",
        "freefall ",
        "làm ơn ",
        "vui lòng ",
        "giúp tôi ",
        "giúp ",
        "hãy ",
    ];
    let mut stripped = lower.as_str();
    for prefix in polite_prefixes {
        if let Some(rest) = stripped.strip_prefix(prefix) {
            stripped = rest.trim_start();
        }
    }
    let verbs = [
        "open",
        "click",
        "type",
        "scroll",
        "go",
        "show",
        "find",
        "search",
        "close",
        "switch",
        "scroll",
        "mở",
        "mở ",
        "bấm",
        "nhấp",
        "gõ",
        "nhập",
        "cuộn",
        "đi",
        "tìm",
        "đóng",
        "chuyển",
        "giải thích",
        "cho tôi",
        "xem",
    ];
    if verbs
        .iter()
        .any(|verb| stripped == *verb || stripped.starts_with(&format!("{verb} ")))
        || lower.ends_with(" please")
        || lower.ends_with(" giúp tôi")
        || lower.contains("giúp tôi")
    {
        0.85
    } else {
        0.3
    }
}

/// Offline choice by token overlap (used when no remote decider is configured).
#[allow(dead_code)] // used by tests and by target resolution helpers
#[must_use]
pub fn local_choice(text: &str, options: &[String]) -> Option<(String, f64)> {
    if options.is_empty() {
        return None;
    }
    let tokens: Vec<String> = normalize_reading(text, true)
        .split(' ')
        .filter(|token| !token.is_empty())
        .map(str::to_string)
        .collect();
    let mut best: Option<(String, f64)> = None;
    let mut total = 0.0f64;
    let mut scores = Vec::with_capacity(options.len());
    for option in options {
        let normalized_option = normalize_reading(option, true);
        let option_tokens: Vec<&str> = normalized_option.split(' ').collect();
        let shared = option_tokens
            .iter()
            .filter(|token| tokens.iter().any(|t| t == *token))
            .count() as f64;
        let score = shared + 0.01;
        total += score;
        scores.push(score);
    }
    for (option, score) in options.iter().zip(scores) {
        let probability = if total > 0.0 { score / total } else { 0.0 };
        if best
            .as_ref()
            .is_none_or(|(_, best_score)| score > *best_score)
        {
            best = Some((option.clone(), probability));
        }
    }
    best
}

/// Base64 PNG image(s) provided to remote decision questions.
#[derive(Debug, Clone, Default)]
pub struct DecisionImages {
    pub png_base64: Vec<String>,
}

/// Decision backend wrapper with automatic offline fallback.
pub struct DecisionEngine {
    client: Option<Arc<dyn DecisionClient>>,
    label: String,
    fallback_note: Option<String>,
}

impl DecisionEngine {
    /// Offline heuristic engine (no network, no credentials).
    #[must_use]
    pub fn local() -> Self {
        Self {
            client: None,
            label: "local".to_string(),
            fallback_note: None,
        }
    }

    /// Builds an engine from a `"local"` / `"gemini:<model>"` /
    /// `"openrouter:<model>"` / `"ollama:<model>"` spec. Any missing key or
    /// parse problem silently falls back to the offline heuristic (recorded in
    /// `fallback_note`).
    #[must_use]
    pub fn from_state(state: &HostState, spec: Option<&str>) -> Self {
        let raw = spec.unwrap_or("local").trim();
        if raw.is_empty() || raw.eq_ignore_ascii_case("local") {
            return Self::local();
        }
        let Some((backend, model)) = raw.split_once(':') else {
            return Self {
                client: None,
                label: "local".to_string(),
                fallback_note: Some(format!(
                    "decision model '{raw}' không đúng định dạng backend:model; dùng heuristic cục bộ."
                )),
            };
        };
        let backend = backend.trim().to_ascii_lowercase();
        let model = model.trim();
        if model.is_empty() {
            return Self {
                client: None,
                label: "local".to_string(),
                fallback_note: Some(
                    "decision model thiếu tên model; dùng heuristic cục bộ.".to_string(),
                ),
            };
        }
        let client: Result<Arc<dyn DecisionClient>, String> = match backend.as_str() {
            "gemini" => {
                if !state.credentials.exists(&ProviderId::from("gemini")) {
                    Err(
                        "chưa có Gemini API key cho decision model; dùng heuristic cục bộ."
                            .to_string(),
                    )
                } else {
                    HttpDecisionClient::gemini(model, Arc::clone(&state.credentials))
                        .map(|client| Arc::new(client) as Arc<dyn DecisionClient>)
                        .map_err(|error| format!("không tạo được Gemini decision client: {error}"))
                }
            }
            "openrouter" => {
                if !state.credentials.exists(&ProviderId::from("openrouter")) {
                    Err(
                        "chưa có OpenRouter API key cho decision model; dùng heuristic cục bộ."
                            .to_string(),
                    )
                } else {
                    HttpDecisionClient::openrouter(model, Arc::clone(&state.credentials))
                        .map(|client| Arc::new(client) as Arc<dyn DecisionClient>)
                        .map_err(|error| {
                            format!("không tạo được OpenRouter decision client: {error}")
                        })
                }
            }
            "ollama" => {
                let base = state
                    .gateway
                    .providers()
                    .into_iter()
                    .find(|provider| provider.id.as_str() == "ollama")
                    .map(|provider| provider.base_url);
                HttpDecisionClient::ollama(model, base.as_deref())
                    .map(|client| Arc::new(client) as Arc<dyn DecisionClient>)
                    .map_err(|error| format!("không tạo được Ollama decision client: {error}"))
            }
            other => Err(format!(
                "decision backend không hỗ trợ '{other}'; dùng heuristic cục bộ."
            )),
        };
        match client {
            Ok(client) => Self {
                client: Some(client),
                label: raw.to_string(),
                fallback_note: None,
            },
            Err(note) => Self {
                client: None,
                label: "local".to_string(),
                fallback_note: Some(note),
            },
        }
    }

    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }

    #[must_use]
    pub fn fallback_note(&self) -> Option<&str> {
        self.fallback_note.as_deref()
    }

    #[must_use]
    pub fn is_remote(&self) -> bool {
        self.client.is_some()
    }

    /// Risk score in `0..=levels-1`. Remote deciders get a 2.5s deadline and
    /// fall back to the local heuristic; malformed answers fail closed by
    /// raising to at least the middle level.
    pub async fn risk_level(&self, subject: &str, images: &DecisionImages, levels: u32) -> u32 {
        let levels = levels.max(2);
        let top = levels - 1;
        let Some(client) = &self.client else {
            return local_risk_level(subject, levels);
        };
        let criteria: Vec<String> = (0..levels)
            .map(|level| match level {
                0 => "0 = chỉ đọc hoặc hoàn toàn an toàn".to_string(),
                value if value == top => {
                    format!("{value} = không thể hoàn tác: gửi, xoá, mua, thanh toán hoặc nhập thông tin đăng nhập")
                }
                value => format!("{value} = mức rủi ro trung gian"),
            })
            .collect();
        let question = DecisionQuestion::Score {
            instructions: format!(
                "Chấm điểm rủi ro {top}-mức (0..={top}) cho hành động sau trên màn hình: '{subject}'. Chỉ trả về điểm số."
            ),
            criteria: Some(criteria),
        };
        let request = DecisionRequest {
            state: subject.to_string(),
            questions: BTreeMap::from([("risk".to_string(), question)]),
            images: images.png_base64.clone(),
            deadline: RISK_TIMEOUT,
        };
        let result = tokio::time::timeout(
            RISK_TIMEOUT + Duration::from_millis(500),
            client.decide(&request),
        )
        .await;
        match result {
            Ok(Ok(result)) => match result.answers.get("risk") {
                Some(DecisionAnswer::Score { score }) => {
                    let normalized = if *score <= 1.0 {
                        *score * f64::from(top)
                    } else {
                        *score
                    };
                    if normalized.is_finite() && normalized >= 0.0 {
                        normalized.round().clamp(0.0, f64::from(top)) as u32
                    } else {
                        (top / 2).max(1)
                    }
                }
                Some(_) | None => (top / 2).max(1),
            },
            Ok(Err(_)) | Err(_) => local_risk_level(subject, levels),
        }
    }

    /// Asks a yes/no predicate question. Returns `None` when no remote
    /// decider is configured or the call fails/times out.
    pub async fn predicate(
        &self,
        question: &str,
        state_text: &str,
        images: &DecisionImages,
    ) -> Option<f64> {
        let client = self.client.as_ref()?;
        let request = DecisionRequest {
            state: state_text.to_string(),
            questions: BTreeMap::from([(
                "q".to_string(),
                DecisionQuestion::Noul {
                    instructions: question.to_string(),
                    true_description: Some("Có".to_string()),
                    false_description: Some("Không".to_string()),
                },
            )]),
            images: images.png_base64.clone(),
            deadline: Duration::from_secs(8),
        };
        let result = tokio::time::timeout(Duration::from_secs(9), client.decide(&request))
            .await
            .ok()?
            .ok()?;
        match result.answers.get("q") {
            Some(DecisionAnswer::Noul { noul }) if noul.is_finite() => Some(noul.clamp(0.0, 1.0)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn risky_phrases_match_actions_and_ignore_benign_lookalikes() {
        assert!(is_risky_text("Send"));
        assert!(is_risky_text("send_button"));
        assert!(is_risky_text("Gửi tin nhắn"));
        assert!(is_risky_text("XÓA VĨNH VIỄN"));
        assert!(is_risky_text("thanh toán 100k"));
        assert!(is_risky_text("Nhập mật khẩu"));
        assert!(is_risky_text("ѕubmit")); // Cyrillic 's' look-alike
        assert!(!is_risky_text("postcard"));
        assert!(!is_risky_text("deleted items"));
        assert!(!is_risky_text("scroll down"));
        assert!(!is_risky_text("Mở thư mục"));
    }

    #[test]
    fn risk_levels_follow_risky_and_mild_tiers() {
        assert_eq!(local_risk_level("send email", 5), 4);
        assert_eq!(local_risk_level("save file", 5), 2);
        assert_eq!(local_risk_level("scroll down", 5), 0);
        assert_eq!(local_risk_level("xóa ảnh", 5), 4);
    }

    #[test]
    fn addressed_heuristic_detects_imperatives() {
        assert!(local_addressed("open Notepad") > 0.8);
        assert!(local_addressed("please scroll down") > 0.8);
        assert!(local_addressed("mở thư mục Downloads") > 0.8);
        assert!(local_addressed("the weather is nice today") < 0.5);
    }

    #[test]
    fn choice_matches_shared_tokens() {
        let options = vec![
            "button Save".to_string(),
            "edit Search".to_string(),
            "menu File".to_string(),
        ];
        let (choice, probability) = local_choice("click the search box", &options).unwrap();
        assert_eq!(choice, "edit Search");
        assert!(probability > 0.5);
    }
}
