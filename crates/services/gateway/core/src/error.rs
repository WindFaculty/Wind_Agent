//! Gateway error classes (DES-G3-052) and their protocol v3 mapping.

use std::time::{Duration, SystemTime};

use reqwest::header::{HeaderMap, RETRY_AFTER};
use windagent_gateway_api::Budget;
use windagent_gateway_api::CallFailure;
use windagent_redaction::redact_secrets;
use windagent_types::SafeU64;

use crate::ratelimit::{RateLimitNotice, parse_rate_limit_response};

const MAX_BODY_CHARS: usize = 500;

#[derive(Clone, PartialEq, Eq)]
pub enum GatewayError {
    /// 401/403. Never retried.
    Auth,
    /// 402/403: the API key is valid but the account is out of quota or balance.
    AccountQuota { status: u16 },
    /// 429. `retry_after` is already clamped to 5..=300 s.
    RateLimited { retry_after: Duration },
    /// 429 with structured quota details (e.g. Google `QuotaFailure`/`RetryInfo`
    /// or `x-ratelimit-*` headers).
    QuotaExceeded {
        retry_after: Duration,
        detail: Box<RateLimitNotice>,
    },
    /// 503/529 (or a provider error event while streaming).
    Overloaded { retry_after: Option<Duration> },
    /// A 5xx response. Adapters use status 0 for a provider error delivered
    /// inside a 200 stream.
    Server { status: u16 },
    /// A 4xx response with its (redacted) body.
    Client { status: u16, body: String },
    /// No byte arrived within the idle timeout.
    Timeout,
    /// Connection or stream framing error.
    Network(String),
    /// The caller cancelled the call.
    Cancelled,
    /// Every applicable budget is exhausted and no free/local model fits.
    /// `budget` is the narrowest binding/denied budget when known.
    BudgetExhausted { budget: Option<Box<Budget>> },
}

impl GatewayError {
    /// Transient provider or transport fault eligible for retry.
    #[must_use]
    pub const fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::RateLimited { .. }
                | Self::QuotaExceeded { .. }
                | Self::Overloaded { .. }
                | Self::Network(_)
                | Self::Timeout
                | Self::Server {
                    status: 0 | 500..=599
                }
        )
    }

    #[must_use]
    pub const fn is_retryable_before_first_byte(&self) -> bool {
        self.is_transient()
    }

    /// True when retrying the *same* model before the first byte makes sense.
    /// Daily quota exhaustion (e.g. Google RPD) or zero-quota models fail fast
    /// so the scheduler can fail over immediately without wasting retries.
    #[must_use]
    pub fn is_same_model_retryable(&self) -> bool {
        match self {
            Self::QuotaExceeded { detail, .. } => !detail.daily_exhausted && !detail.zero_quota,
            _ => self.is_retryable_before_first_byte(),
        }
    }

    /// True when another model/provider may serve the request: transient
    /// faults, invalid credentials, exhausted account quota, or a model that
    /// cannot serve this request. Request errors and context overflow stay put.
    #[must_use]
    pub fn is_failoverable(&self) -> bool {
        self.is_transient()
            || matches!(self, Self::Auth | Self::AccountQuota { .. })
            || self.is_model_unavailable()
    }

    /// True when retrying the same model is pointless even before failover:
    /// invalid/out-of-quota credentials, unavailable models, and exhausted
    /// daily/zero quota.
    #[must_use]
    pub fn same_model_retry_pointless(&self) -> bool {
        match self {
            Self::Auth | Self::AccountQuota { .. } => true,
            Self::QuotaExceeded { detail, .. } => detail.daily_exhausted || detail.zero_quota,
            _ => self.is_model_unavailable(),
        }
    }

    /// A `Client` error whose body says the model cannot serve requests at all
    /// (deleted, not a chat model, requires tools, ...). Context-overflow
    /// errors are never model-unavailable: the agent compacts on those.
    #[must_use]
    pub fn is_model_unavailable(&self) -> bool {
        let Self::Client { status, body } = self else {
            return false;
        };
        if *status == 413 || is_context_overflow_body(body) {
            return false;
        }
        *status == 404 || contains_any(body, MODEL_UNAVAILABLE_MARKERS)
    }

    /// True when the fault is account/key-wide and every model of the provider
    /// would fail the same way: invalid/expired credentials or exhausted
    /// account quota/balance. Transient upstream faults (5xx, timeout, network,
    /// rate limit) stay per-model so one failing upstream on an aggregator like
    /// OpenRouter never quarantines the whole provider.
    #[must_use]
    pub const fn is_provider_wide(&self) -> bool {
        matches!(self, Self::Auth | Self::AccountQuota { .. })
    }

    /// True when the provider should be quarantined at once instead of waiting
    /// for the breaker threshold: invalid/expired keys and an account out of
    /// quota or balance.
    #[must_use]
    pub const fn is_immediate_provider_quarantine(&self) -> bool {
        matches!(self, Self::Auth | Self::AccountQuota { .. })
    }

    /// Only provider faults count towards the circuit breaker; a bad key or a
    /// local cancellation must not open it. 429 counts, 401/402/404 do not.
    #[must_use]
    pub const fn is_provider_failure(&self) -> bool {
        matches!(
            self,
            Self::RateLimited { .. }
                | Self::QuotaExceeded { .. }
                | Self::Overloaded { .. }
                | Self::Server {
                    status: 0 | 500..=599
                }
                | Self::Timeout
                | Self::Network(_)
        )
    }

    #[must_use]
    pub fn failure(&self) -> CallFailure {
        match self {
            Self::Auth => CallFailure::ProviderAuth,
            Self::AccountQuota { status } => CallFailure::ProviderError {
                status: SafeU64::saturating(u64::from(*status)),
            },
            Self::RateLimited { retry_after } | Self::QuotaExceeded { retry_after, .. } => {
                CallFailure::ProviderRateLimited {
                    retry_after_s: SafeU64::saturating(retry_after.as_secs()),
                }
            }
            Self::Overloaded { .. } => CallFailure::ProviderOverloaded,
            Self::Server { status } | Self::Client { status, .. } => CallFailure::ProviderError {
                status: SafeU64::saturating(u64::from(*status)),
            },
            Self::Timeout => CallFailure::Timeout,
            Self::Network(_) => CallFailure::ProviderError {
                status: SafeU64::saturating(0),
            },
            Self::Cancelled => CallFailure::Cancelled,
            Self::BudgetExhausted { .. } => CallFailure::ProviderError {
                status: SafeU64::saturating(402),
            },
        }
    }

    #[must_use]
    pub fn detailed_message_vi(&self) -> String {
        let raw = match self {
            Self::Auth => {
                "Lỗi xác thực (401/403): Khóa API thiếu, không hợp lệ hoặc bị từ chối.".to_string()
            }
            Self::AccountQuota { status } => format!(
                "Provider hết hạn mức hoặc số dư (HTTP {status}): Khóa API hợp lệ nhưng tài khoản đã hết hạn mức hoặc số dư."
            ),
            Self::RateLimited { retry_after } => format!(
                "Giới hạn tần suất (HTTP 429): Provider yêu cầu thử lại sau {} giây.",
                retry_after.as_secs()
            ),
            Self::QuotaExceeded { detail, .. } => {
                format!("Giới hạn tần suất (HTTP 429): {}", detail.summary_vi())
            }
            Self::Overloaded { retry_after } => match retry_after {
                Some(delay) => format!(
                    "Provider đang quá tải (HTTP 503/529): Thử lại sau {} giây.",
                    delay.as_secs()
                ),
                None => "Provider đang quá tải (HTTP 503/529).".to_string(),
            },
            Self::Server { status: 0 } => {
                "Lỗi từ provider trong luồng phản hồi (stream error).".to_string()
            }
            Self::Server { status } => format!("Lỗi máy chủ provider (HTTP {status})."),
            Self::Client { status, body } => {
                let snippet = extract_error_snippet(body);
                if snippet.is_empty() {
                    format!("Lỗi yêu cầu (HTTP {status}).")
                } else {
                    format!("Lỗi yêu cầu (HTTP {status}): {snippet}")
                }
            }
            Self::Timeout => "Quá thời gian chờ phản hồi từ provider (timeout).".to_string(),
            Self::Network(message) => {
                let trimmed = message.trim();
                if trimmed.is_empty() {
                    "Lỗi kết nối mạng tới provider.".to_string()
                } else {
                    format!("Lỗi kết nối mạng: {trimmed}")
                }
            }
            Self::Cancelled => "Lượt gọi API đã bị hủy.".to_string(),
            Self::BudgetExhausted { .. } => {
                "Đã hết ngân sách và không còn model miễn phí hoặc cục bộ phù hợp.".to_string()
            }
        };
        let (clean, _) = redact_secrets(&raw);
        clean
    }

    /// Short Vietnamese label for live retry status in chat UI.
    #[must_use]
    pub fn retry_reason_vi(&self) -> String {
        match self {
            Self::Timeout => "Hết thời gian chờ phản hồi".to_string(),
            Self::AccountQuota { .. } => "Provider hết hạn mức hoặc số dư".to_string(),
            Self::RateLimited { .. } | Self::QuotaExceeded { .. } => {
                "Giới hạn tần suất (429)".to_string()
            }
            Self::Overloaded { .. } => "Provider đang quá tải".to_string(),
            Self::Server { status: 0 } => "Lỗi luồng từ provider".to_string(),
            Self::Server { status } => format!("Lỗi máy chủ ({status})"),
            Self::Network(_) => "Lỗi kết nối mạng".to_string(),
            _ => "Lỗi tạm thời từ provider".to_string(),
        }
    }

    #[must_use]
    pub fn from_reqwest(error: &reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::Timeout
        } else {
            Self::Network(error.to_string())
        }
    }

    /// Classifies a non-success HTTP response. The body is redacted before it
    /// is stored so an echoed key can never reach an event or log.
    #[must_use]
    pub fn from_response(status: u16, headers: &HeaderMap, body: &str) -> Self {
        // Context overflow and 413 stay a client error so the agent compacts.
        if (400..500).contains(&status) && (status == 413 || is_context_overflow_body(body)) {
            return Self::Client {
                status,
                body: redacted_body(body),
            };
        }
        match status {
            401 => Self::Auth,
            402 => Self::AccountQuota { status: 402 },
            403 => {
                if contains_any(body, ACCOUNT_QUOTA_MARKERS) {
                    return Self::AccountQuota { status: 403 };
                }
                if let Some(value) = body_json(body)
                    && let Some(error) = classify_wrapped_provider_error(Some(403), &value)
                {
                    return error;
                }
                Self::Auth
            }
            404 => Self::Client {
                status,
                body: redacted_body(body),
            },
            408 => Self::Timeout,
            429 => {
                if let Some(value) = body_json(body)
                    && let Some(wrapped) = classify_wrapped_provider_error(Some(429), &value)
                {
                    return match wrapped {
                        Self::RateLimited {
                            retry_after: default,
                        } => Self::RateLimited {
                            retry_after: retry_after(headers).unwrap_or(default),
                        },
                        other => other,
                    };
                }
                let notice = parse_rate_limit_response(headers, body);
                let retry = notice
                    .as_ref()
                    .and_then(|n| n.retry_delay)
                    .or_else(|| retry_after(headers))
                    .unwrap_or(Duration::from_secs(60));
                if let Some(detail) = notice {
                    Self::QuotaExceeded {
                        retry_after: retry,
                        detail: Box::new(detail),
                    }
                } else {
                    Self::RateLimited { retry_after: retry }
                }
            }
            503 | 529 => Self::Overloaded {
                retry_after: retry_after(headers),
            },
            500..=599 => Self::Server { status },
            _ => {
                if (400..500).contains(&status)
                    && let Some(value) = body_json(body)
                    && let Some(error) = classify_wrapped_provider_error(Some(status), &value)
                {
                    return error;
                }
                Self::Client {
                    status,
                    body: redacted_body(body),
                }
            }
        }
    }
}

const MODEL_UNAVAILABLE_MARKERS: &[&str] = &[
    "requires a non-empty 'tools'",
    "model not found",
    "does not exist",
    "no such model",
    "not a chat model",
    "model_not_found",
    "unknown model",
    "not available",
    "has been deprecated",
];

const CONTEXT_OVERFLOW_MARKERS: &[&str] = &[
    "context length",
    "maximum context",
    "too many tokens",
    "context_length_exceeded",
    "prompt is too long",
];

const ACCOUNT_QUOTA_MARKERS: &[&str] = &[
    "insufficient_user_quota",
    "insufficient_quota",
    "insufficient balance",
    "insufficient credits",
    "billing",
    "quota exceeded",
    "out of credits",
];

fn contains_any(body: &str, markers: &[&str]) -> bool {
    let lower = body.to_ascii_lowercase();
    markers.iter().any(|marker| lower.contains(marker))
}

fn is_context_overflow_body(body: &str) -> bool {
    contains_any(body, CONTEXT_OVERFLOW_MARKERS)
}

fn body_json(body: &str) -> Option<serde_json::Value> {
    let trimmed = body.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    serde_json::from_str(trimmed).ok()
}

fn status_code(value: Option<&serde_json::Value>) -> Option<u16> {
    match value? {
        serde_json::Value::Number(number) => {
            number.as_u64().and_then(|code| u16::try_from(code).ok())
        }
        serde_json::Value::String(text) => text.trim().parse::<u16>().ok(),
        _ => None,
    }
}

/// Recognises a provider (OpenRouter-style) error wrapped inside an HTTP 4xx
/// body or an in-stream error payload, and maps it to the underlying class.
/// Returns `None` when the payload is not a wrapped provider error.
#[must_use]
pub(crate) fn classify_wrapped_provider_error(
    http_status: Option<u16>,
    value: &serde_json::Value,
) -> Option<GatewayError> {
    let error = value
        .get("error")
        .filter(|error| !error.is_null())
        .unwrap_or(value);
    let metadata = error.get("metadata").filter(|m| !m.is_null());
    let message = error
        .get("message")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let has_metadata = metadata.is_some_and(|metadata| {
        metadata.get("raw").is_some_and(|raw| !raw.is_null())
            || metadata
                .get("provider_name")
                .is_some_and(|name| !name.is_null())
    });
    if !message
        .to_ascii_lowercase()
        .contains("provider returned error")
        && !has_metadata
    {
        return None;
    }
    let raw_text = match metadata.and_then(|metadata| metadata.get("raw")) {
        Some(serde_json::Value::String(text)) => text.clone(),
        Some(other) if !other.is_null() => other.to_string(),
        _ => String::new(),
    };
    let raw_json = serde_json::from_str::<serde_json::Value>(raw_text.trim()).ok();
    let inner_text = raw_json
        .as_ref()
        .and_then(|json| json.get("detail").or_else(|| json.get("message")))
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| raw_text.clone());
    let inner_status = status_code(error.get("code"))
        .or_else(|| {
            raw_json
                .as_ref()
                .and_then(|json| status_code(json.get("status")))
        })
        .or(http_status);
    let text = format!("{message} {inner_text}").to_ascii_lowercase();
    if inner_status == Some(429) || text.contains("rate-limited") || text.contains("rate limit") {
        return Some(GatewayError::RateLimited {
            retry_after: Duration::from_secs(60),
        });
    }
    if matches!(inner_status, Some(502 | 503 | 504 | 529))
        || [
            "overloaded",
            "unavailable",
            "degraded",
            "timeout",
            "temporarily",
        ]
        .iter()
        .any(|marker| text.contains(marker))
    {
        return Some(GatewayError::Overloaded { retry_after: None });
    }
    match inner_status {
        Some(status) if status >= 500 => Some(GatewayError::Server { status }),
        Some(401 | 403) => Some(GatewayError::Auth),
        Some(402) => Some(GatewayError::AccountQuota { status: 402 }),
        _ => Some(GatewayError::Server { status: 502 }),
    }
}

fn redacted_body(body: &str) -> String {
    let (clean, _) = redact_secrets(body.trim());
    clean.chars().take(MAX_BODY_CHARS).collect()
}

/// The message for people inside a JSON error body. A stored body is cut at
/// [`MAX_BODY_CHARS`], so it may no longer parse as a whole; the raw body stays
/// in [`GatewayError::Client`].
fn readable_error(body: &str) -> String {
    let whole = serde_json::from_str::<serde_json::Value>(body.trim()).is_ok();
    if !whole
        && body.trim_start().starts_with(['{', '['])
        && let Some((_, rest)) = body.split_once("\"message\"")
        && let Some(rest) = rest.trim_start().strip_prefix(':')
        && let Some(Ok(message)) = serde_json::Deserializer::from_str(rest)
            .into_iter::<String>()
            .next()
        && !message.trim().is_empty()
    {
        return message.trim().to_owned();
    }
    extract_error_snippet(body)
}

fn extract_error_snippet(body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) {
        let obj = value.get("error").unwrap_or(&value);
        let msg = obj
            .get("message")
            .or_else(|| obj.get("detail"))
            .or_else(|| obj.get("error_description"))
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let kind = obj
            .get("type")
            .or_else(|| obj.get("code"))
            .or_else(|| obj.get("status"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(msg) = msg {
            let formatted = match kind {
                Some(k) if !msg.contains(k) => format!("{k}: {msg}"),
                _ => msg.to_string(),
            };
            return formatted.chars().take(MAX_BODY_CHARS).collect();
        }
    }
    trimmed.chars().take(MAX_BODY_CHARS).collect()
}

impl std::fmt::Debug for GatewayError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let raw = match self {
            Self::Auth => "Auth".to_string(),
            Self::AccountQuota { status } => format!("AccountQuota {{ status: {status} }}"),
            Self::RateLimited { retry_after } => {
                format!("RateLimited {{ retry_after: {retry_after:?} }}")
            }
            Self::QuotaExceeded {
                retry_after,
                detail,
            } => format!("QuotaExceeded {{ retry_after: {retry_after:?}, detail: {detail:?} }}"),
            Self::Overloaded { retry_after } => {
                format!("Overloaded {{ retry_after: {retry_after:?} }}")
            }
            Self::Server { status } => format!("Server {{ status: {status} }}"),
            Self::Client { status, body } => {
                let (clean, _) = redact_secrets(body);
                format!("Client {{ status: {status}, body: {clean:?} }}")
            }
            Self::Timeout => "Timeout".to_string(),
            Self::Network(message) => {
                let (clean, _) = redact_secrets(message);
                format!("Network({clean:?})")
            }
            Self::Cancelled => "Cancelled".to_string(),
            Self::BudgetExhausted { budget } => {
                format!("BudgetExhausted {{ budget: {budget:?} }}")
            }
        };
        let (clean, _) = redact_secrets(&raw);
        formatter.write_str(&clean)
    }
}

impl std::fmt::Display for GatewayError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let raw = match self {
            Self::Auth => "provider authentication failed".to_string(),
            Self::AccountQuota { status } => {
                format!("provider account quota or balance exhausted (HTTP {status})")
            }
            Self::RateLimited { retry_after } => {
                format!(
                    "provider rate limited, retry after {}s",
                    retry_after.as_secs()
                )
            }
            Self::QuotaExceeded { detail, .. } => {
                format!("provider rate limited: {}", detail.summary_vi())
            }
            Self::Overloaded { retry_after } => match retry_after {
                Some(delay) => format!(
                    "provider overloaded, retry after {}s",
                    delay.as_secs()
                ),
                None => "provider overloaded".to_string(),
            },
            Self::Server { status } => format!("provider server error {status}"),
            Self::Client { status, body } => {
                let (clean, _) = redact_secrets(body);
                format!("provider error {status}: {}", readable_error(&clean))
            }
            Self::Timeout => "model stream idle timeout".to_string(),
            Self::Network(message) => {
                let (clean, _) = redact_secrets(message);
                format!("model network error: {clean}")
            }
            Self::Cancelled => "model call cancelled".to_string(),
            Self::BudgetExhausted { .. } => {
                "Đã hết ngân sách và không còn model miễn phí hoặc cục bộ phù hợp. Hãy nâng giới hạn hoặc đổi model.".to_string()
            }
        };
        let (clean, _) = redact_secrets(&raw);
        formatter.write_str(&clean)
    }
}

impl std::error::Error for GatewayError {}

fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    headers
        .get(RETRY_AFTER)?
        .to_str()
        .ok()
        .and_then(parse_retry_after)
}

/// `Retry-After` as delay-seconds or an HTTP-date, clamped to 5..=300 s.
#[must_use]
pub fn parse_retry_after(raw: &str) -> Option<Duration> {
    let raw = raw.trim();
    let seconds = match raw.parse::<u64>() {
        Ok(seconds) => seconds,
        Err(_) => {
            let when = httpdate::parse_http_date(raw).ok()?;
            when.duration_since(SystemTime::now())
                .map(|duration| duration.as_secs())
                .unwrap_or(0)
        }
    };
    Some(Duration::from_secs(seconds.clamp(5, 300)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_provider_error_reads_as_its_message() {
        let show = |body: &str| {
            GatewayError::Client {
                status: 400,
                body: body.to_owned(),
            }
            .to_string()
        };
        let body = r#"{"error":{"message":"Model không hỗ trợ ảnh.","type":"invalid_request"}}"#;
        assert_eq!(
            show(body),
            "provider error 400: invalid_request: Model không hỗ trợ ảnh."
        );
        // Cut in the middle of the details that follow the message.
        let cut = r#"{"error":{"message":"API key \"x\" sai.","details":[{"reason":"BAD"#;
        assert_eq!(show(cut), r#"provider error 400: API key "x" sai."#);
        assert_eq!(show("plain text"), "provider error 400: plain text");
    }

    #[test]
    fn classifies_http_statuses_and_clamps_retry_after() {
        let empty = HeaderMap::new();
        assert_eq!(
            GatewayError::from_response(401, &empty, ""),
            GatewayError::Auth
        );
        assert_eq!(
            GatewayError::from_response(408, &empty, ""),
            GatewayError::Timeout
        );
        assert_eq!(
            GatewayError::from_response(429, &empty, ""),
            GatewayError::RateLimited {
                retry_after: Duration::from_secs(60)
            }
        );
        assert_eq!(
            GatewayError::from_response(503, &empty, ""),
            GatewayError::Overloaded { retry_after: None }
        );
        assert_eq!(
            GatewayError::from_response(500, &empty, ""),
            GatewayError::Server { status: 500 }
        );
        match GatewayError::from_response(400, &empty, "api_key=leaked-value") {
            GatewayError::Client { status, body } => {
                assert_eq!(status, 400);
                assert!(!body.contains("leaked-value"), "{body}");
            }
            other => panic!("unexpected class: {other:?}"),
        }

        assert_eq!(parse_retry_after("7"), Some(Duration::from_secs(7)));
        assert_eq!(parse_retry_after("1"), Some(Duration::from_secs(5)));
        assert_eq!(parse_retry_after("9999"), Some(Duration::from_secs(300)));
        assert_eq!(parse_retry_after("soon"), None);
    }

    #[test]
    fn maps_errors_to_protocol_error_codes() {
        assert_eq!(GatewayError::Auth.failure(), CallFailure::ProviderAuth);
        assert_eq!(GatewayError::Cancelled.failure(), CallFailure::Cancelled);
        assert_eq!(GatewayError::Timeout.failure(), CallFailure::Timeout);
        assert_eq!(
            GatewayError::RateLimited {
                retry_after: Duration::from_secs(9)
            }
            .failure(),
            CallFailure::ProviderRateLimited {
                retry_after_s: SafeU64::new(9)
            }
        );
        assert_eq!(
            GatewayError::Server { status: 502 }.failure(),
            CallFailure::ProviderError {
                status: SafeU64::new(502)
            }
        );
    }

    #[test]
    fn only_provider_faults_are_retryable_and_count_for_the_breaker() {
        assert!(GatewayError::Server { status: 503 }.is_retryable_before_first_byte());
        assert!(
            !GatewayError::Client {
                status: 400,
                body: String::new()
            }
            .is_retryable_before_first_byte()
        );
        assert!(!GatewayError::Auth.is_provider_failure());
        assert!(GatewayError::Server { status: 500 }.is_provider_failure());
        assert!(
            GatewayError::RateLimited {
                retry_after: Duration::from_secs(5)
            }
            .is_provider_failure()
        );
        assert!(
            !GatewayError::Client {
                status: 402,
                body: String::new()
            }
            .is_provider_failure()
        );
        assert!(GatewayError::Network("reset".into()).is_retryable_before_first_byte());
        assert!(GatewayError::Timeout.is_retryable_before_first_byte());
        assert!(GatewayError::Timeout.is_provider_failure());
    }

    #[test]
    fn detailed_message_vi_formats_clear_redacted_error_descriptions() {
        assert!(GatewayError::Auth.detailed_message_vi().contains("401/403"));
        assert!(
            GatewayError::Server { status: 502 }
                .detailed_message_vi()
                .contains("502")
        );
        assert!(
            GatewayError::RateLimited {
                retry_after: Duration::from_secs(45),
            }
            .detailed_message_vi()
            .contains("45")
        );
        let client_json = GatewayError::Client {
            status: 400,
            body: r#"{"error":{"type":"invalid_request_error","message":"Model deepseek-x not found"}}"#
                .to_string(),
        };
        let formatted = client_json.detailed_message_vi();
        assert!(formatted.contains("HTTP 400"), "{formatted}");
        assert!(formatted.contains("invalid_request_error"), "{formatted}");
        assert!(
            formatted.contains("Model deepseek-x not found"),
            "{formatted}"
        );

        let leaked = GatewayError::Client {
            status: 400,
            body: "bad api_key=sk-secret-123456".to_string(),
        }
        .detailed_message_vi();
        assert!(!leaked.contains("sk-secret-123456"), "{leaked}");
    }

    #[test]
    fn classifies_account_quota_separately_from_auth() {
        let empty = HeaderMap::new();
        assert_eq!(
            GatewayError::from_response(
                403,
                &empty,
                r#"{"error":{"message":"Insufficient balance.","code":"insufficient_user_quota"}}"#
            ),
            GatewayError::AccountQuota { status: 403 }
        );
        assert_eq!(
            GatewayError::from_response(
                403,
                &empty,
                r#"{"error":{"message":"This API key has expired.","code":"api_key_expired"}}"#
            ),
            GatewayError::Auth
        );
        assert_eq!(
            GatewayError::from_response(402, &empty, r#"{"error":{"message":"pay"}}"#),
            GatewayError::AccountQuota { status: 402 }
        );
        let quota = GatewayError::AccountQuota { status: 403 };
        assert!(!quota.is_transient());
        assert!(!quota.is_provider_failure());
        assert!(quota.is_failoverable());
        assert!(quota.same_model_retry_pointless());
        assert!(!quota.is_same_model_retryable());
        assert_eq!(
            quota.failure(),
            CallFailure::ProviderError {
                status: SafeU64::new(403)
            }
        );
        assert!(quota.detailed_message_vi().contains("hết hạn mức"));
        assert!(quota.detailed_message_vi().contains("403"));
        assert!(quota.retry_reason_vi().contains("hạn mức"));
        assert!(quota.to_string().contains("403"));
    }

    #[test]
    fn classifies_wrapped_provider_errors_behind_4xx() {
        let empty = HeaderMap::new();
        // OpenRouter 400 wrapping a DEGRADED upstream function.
        let wrapped_400 = r#"{"error":{"message":"Provider returned error","code":400,"metadata":{"raw":"{\"status\":400,\"title\":\"Bad Request\",\"detail\":\"Function id 'x': DEGRADED function cannot be invoked\"}","provider_name":"NVIDIA"}}}"#;
        assert_eq!(
            GatewayError::from_response(400, &empty, wrapped_400),
            GatewayError::Overloaded { retry_after: None }
        );
        // OpenRouter 429 rate-limited upstream.
        let wrapped_429 = r#"{"error":{"message":"Provider returned error","code":429,"metadata":{"raw":"temporarily rate-limited upstream","provider_name":"OpenRouter"}}}"#;
        assert_eq!(
            GatewayError::from_response(429, &empty, wrapped_429),
            GatewayError::RateLimited {
                retry_after: Duration::from_secs(60)
            }
        );
        // Plain request error stays a client error.
        assert!(matches!(
            GatewayError::from_response(400, &empty, r#"{"error":{"message":"bad json"}}"#),
            GatewayError::Client { status: 400, .. }
        ));
        let json = |raw: &str| serde_json::from_str::<serde_json::Value>(raw).unwrap();
        assert_eq!(
            classify_wrapped_provider_error(
                None,
                &json(r#"{"error":{"code":"429","message":"Provider returned error"}}"#)
            ),
            Some(GatewayError::RateLimited {
                retry_after: Duration::from_secs(60)
            })
        );
        assert_eq!(
            classify_wrapped_provider_error(
                None,
                &json(
                    r#"{"error":{"code":500,"message":"Provider returned error","metadata":{"provider_name":"X"}}}"#
                )
            ),
            Some(GatewayError::Server { status: 500 })
        );
        assert_eq!(
            classify_wrapped_provider_error(
                None,
                &json(
                    r#"{"error":{"code":422,"message":"Provider returned error","metadata":{"provider_name":"X"}}}"#
                )
            ),
            Some(GatewayError::Server { status: 502 })
        );
        assert_eq!(
            classify_wrapped_provider_error(
                None,
                &json(
                    r#"{"error":{"code":401,"message":"Provider returned error","metadata":{"provider_name":"X"}}}"#
                )
            ),
            Some(GatewayError::Auth)
        );
        assert_eq!(
            classify_wrapped_provider_error(
                None,
                &json(
                    r#"{"error":{"code":402,"message":"Provider returned error","metadata":{"provider_name":"X"}}}"#
                )
            ),
            Some(GatewayError::AccountQuota { status: 402 })
        );
        assert_eq!(
            classify_wrapped_provider_error(None, &json(r#"{"error":{"message":"plain error"}}"#)),
            None
        );
        // Wrapped payloads never override a context-overflow body.
        let context_wrapped = r#"{"error":{"message":"Provider returned error","code":429,"metadata":{"raw":"maximum context length exceeded"}}}"#;
        assert!(matches!(
            GatewayError::from_response(400, &empty, context_wrapped),
            GatewayError::Client { status: 400, .. }
        ));
    }

    #[test]
    fn model_unavailable_and_context_overflow_are_distinct() {
        let unavailable = GatewayError::Client {
            status: 400,
            body:
                r#"{"error":{"message":"The toolcall model requires a non-empty 'tools' array"}}"#
                    .to_string(),
        };
        assert!(unavailable.is_model_unavailable());
        assert!(unavailable.is_failoverable());
        assert!(unavailable.same_model_retry_pointless());
        assert!(!unavailable.is_transient());
        let not_found = GatewayError::Client {
            status: 404,
            body: String::new(),
        };
        assert!(not_found.is_model_unavailable());
        assert!(not_found.is_failoverable());

        let empty = HeaderMap::new();
        let context = GatewayError::from_response(
            400,
            &empty,
            r#"{"error":{"message":"This model's maximum context length is 131072 tokens"}}"#,
        );
        assert!(matches!(context, GatewayError::Client { status: 400, .. }));
        assert!(!context.is_model_unavailable());
        assert!(!context.is_failoverable());
        assert!(!context.same_model_retry_pointless());
        let too_large = GatewayError::from_response(413, &empty, "too large");
        assert!(matches!(
            too_large,
            GatewayError::Client { status: 413, .. }
        ));
        assert!(!too_large.is_model_unavailable());
        assert!(!too_large.is_failoverable());
        let bad_request = GatewayError::Client {
            status: 400,
            body: r#"{"error":{"message":"invalid tool schema"}}"#.to_string(),
        };
        assert!(!bad_request.is_model_unavailable());
        assert!(!bad_request.is_failoverable());
    }

    #[test]
    fn server_zero_in_stream_and_failover_table() {
        let stream_error = GatewayError::Server { status: 0 };
        assert!(stream_error.is_transient());
        assert!(stream_error.is_provider_failure());
        assert!(stream_error.is_retryable_before_first_byte());
        assert!(stream_error.is_failoverable());
        assert!(!stream_error.same_model_retry_pointless());

        assert!(GatewayError::Auth.is_failoverable());
        assert!(GatewayError::Auth.same_model_retry_pointless());
        assert!(!GatewayError::Auth.is_same_model_retryable());
        assert!(!GatewayError::Auth.is_transient());
        assert!(!GatewayError::Auth.is_provider_failure());

        assert!(!GatewayError::Cancelled.is_failoverable());
        assert!(!GatewayError::BudgetExhausted { budget: None }.is_failoverable());
        assert!(!GatewayError::Cancelled.same_model_retry_pointless());

        for transient in [
            GatewayError::RateLimited {
                retry_after: Duration::from_secs(5),
            },
            GatewayError::Overloaded { retry_after: None },
            GatewayError::Server { status: 503 },
            GatewayError::Timeout,
            GatewayError::Network("reset".into()),
        ] {
            assert!(transient.is_failoverable(), "{transient:?}");
            assert!(!transient.same_model_retry_pointless(), "{transient:?}");
        }
    }

    #[test]
    fn provider_wide_and_immediate_quarantine_predicates() {
        let wide = [
            GatewayError::Auth,
            GatewayError::AccountQuota { status: 403 },
        ];
        for error in &wide {
            assert!(error.is_provider_wide(), "{error:?}");
        }
        let narrow = [
            GatewayError::Overloaded { retry_after: None },
            GatewayError::Server { status: 500 },
            GatewayError::Server { status: 0 },
            GatewayError::Network("reset".into()),
            GatewayError::Timeout,
            GatewayError::RateLimited {
                retry_after: Duration::from_secs(5),
            },
            GatewayError::QuotaExceeded {
                retry_after: Duration::from_secs(5),
                detail: Box::new(RateLimitNotice::default()),
            },
            GatewayError::Client {
                status: 400,
                body: String::new(),
            },
            GatewayError::Cancelled,
            GatewayError::BudgetExhausted { budget: None },
        ];
        for error in &narrow {
            assert!(!error.is_provider_wide(), "{error:?}");
        }

        assert!(GatewayError::Auth.is_immediate_provider_quarantine());
        assert!(GatewayError::AccountQuota { status: 403 }.is_immediate_provider_quarantine());
        for error in &narrow {
            assert!(!error.is_immediate_provider_quarantine(), "{error:?}");
        }
    }

    #[test]
    fn from_response_classifies_auth_and_account_quota_markers() {
        let headers = HeaderMap::new();
        assert!(matches!(
            GatewayError::from_response(401, &headers, "unauthorized"),
            GatewayError::Auth
        ));
        assert!(matches!(
            GatewayError::from_response(403, &headers, r#"{"error":{"code":"api_key_expired"}}"#),
            GatewayError::Auth
        ));
        assert!(matches!(
            GatewayError::from_response(402, &headers, "payment required"),
            GatewayError::AccountQuota { status: 402 }
        ));
        for marker in [
            "insufficient_user_quota",
            "insufficient_quota",
            "insufficient balance",
            "out of credits",
        ] {
            let err = GatewayError::from_response(403, &headers, marker);
            assert!(
                matches!(err, GatewayError::AccountQuota { status: 403 }),
                "marker {marker}: {err:?}"
            );
        }
    }

    #[test]
    fn from_response_unwraps_openrouter_wrapped_provider_errors() {
        let headers = HeaderMap::new();
        let wrapped_degraded = r#"{"error":{"message":"Provider returned error","code":400,"metadata":{"raw":"DEGRADED function unavailable","provider_name":"Nvidia"}}}"#;
        assert!(matches!(
            GatewayError::from_response(400, &headers, wrapped_degraded),
            GatewayError::Overloaded { .. }
        ));
        let wrapped_429 = r#"{"error":{"message":"Provider returned error","code":400,"metadata":{"raw":"{\"error\":{\"code\":429,\"message\":\"temporarily rate-limited upstream\"}}","provider_name":"Venice"}}}"#;
        assert!(matches!(
            GatewayError::from_response(400, &headers, wrapped_429),
            GatewayError::RateLimited { .. }
        ));
        let wrapped_503 = r#"{"error":{"message":"Provider returned error","code":400,"metadata":{"raw":"{\"error\":{\"code\":503,\"message\":\"service unavailable\"}}","provider_name":"Upstream"}}}"#;
        assert!(matches!(
            GatewayError::from_response(400, &headers, wrapped_503),
            GatewayError::Overloaded { .. }
        ));
        let wrapped_401 = r#"{"error":{"message":"Provider returned error","code":401,"metadata":{"raw":"invalid api key","provider_name":"Upstream"}}}"#;
        assert!(matches!(
            GatewayError::from_response(400, &headers, wrapped_401),
            GatewayError::Auth
        ));
        let wrapped_402 = r#"{"error":{"message":"Provider returned error","code":402,"metadata":{"raw":"insufficient balance","provider_name":"Upstream"}}}"#;
        assert!(matches!(
            GatewayError::from_response(400, &headers, wrapped_402),
            GatewayError::AccountQuota { .. }
        ));
    }

    #[test]
    fn from_response_classifies_server_and_overloaded_statuses() {
        let headers = HeaderMap::new();
        assert!(matches!(
            GatewayError::from_response(503, &headers, "cache_admission_unavailable"),
            GatewayError::Overloaded { .. }
        ));
        assert!(matches!(
            GatewayError::from_response(529, &headers, "overloaded"),
            GatewayError::Overloaded { .. }
        ));
        assert!(matches!(
            GatewayError::from_response(500, &headers, "internal error"),
            GatewayError::Server { status: 500 }
        ));
        assert!(matches!(
            GatewayError::from_response(502, &headers, "bad gateway"),
            GatewayError::Server { status: 502 }
        ));
        assert!(matches!(
            GatewayError::from_response(504, &headers, "gateway timeout"),
            GatewayError::Server { status: 504 }
        ));
    }

    #[test]
    fn from_response_429_respects_retry_after_header() {
        let mut headers = HeaderMap::new();
        headers.insert("retry-after", "12".parse().unwrap());
        let err = GatewayError::from_response(429, &headers, "slow down");
        assert!(matches!(
            err,
            GatewayError::RateLimited { retry_after } if retry_after == Duration::from_secs(12)
        ));
    }

    #[test]
    fn parse_retry_after_handles_numeric_clamping_and_invalid_values() {
        assert_eq!(parse_retry_after("42"), Some(Duration::from_secs(42)));
        assert_eq!(parse_retry_after("0"), Some(Duration::from_secs(5)));
        assert_eq!(parse_retry_after("9999"), Some(Duration::from_secs(300)));
        assert_eq!(parse_retry_after("not-a-date"), None);
        assert_eq!(parse_retry_after(""), None);
    }

    #[test]
    fn display_debug_and_detailed_message_redact_all_secret_prefixes() {
        let secrets = [
            "sk-or-v1-secret-token-1234567890abcdef",
            "nvapi-secret-nvidia-key-1234567890abcdef",
            "AIzaSySecretGoogleApiKey1234567890abcdef",
        ];
        for secret in secrets {
            let client = GatewayError::Client {
                status: 400,
                body: format!("rejected key Bearer {secret}"),
            };
            let net = GatewayError::Network(format!("failed with {secret}"));
            for rendered in [
                client.to_string(),
                format!("{client:?}"),
                client.detailed_message_vi(),
                net.to_string(),
                format!("{net:?}"),
                net.detailed_message_vi(),
            ] {
                assert!(
                    !rendered.contains(secret),
                    "secret leaked in rendered error: {rendered}"
                );
            }
        }
    }

    #[test]
    fn protocol_code_maps_every_gateway_error_variant() {
        assert_eq!(GatewayError::Auth.failure(), CallFailure::ProviderAuth);
        assert_eq!(
            GatewayError::AccountQuota { status: 403 }.failure(),
            CallFailure::ProviderError {
                status: SafeU64::saturating(403),
            }
        );
        assert_eq!(
            GatewayError::RateLimited {
                retry_after: Duration::from_secs(7),
            }
            .failure(),
            CallFailure::ProviderRateLimited {
                retry_after_s: SafeU64::saturating(7),
            }
        );
        assert_eq!(
            GatewayError::Overloaded { retry_after: None }.failure(),
            CallFailure::ProviderOverloaded
        );
        assert_eq!(GatewayError::Timeout.failure(), CallFailure::Timeout);
        assert_eq!(GatewayError::Cancelled.failure(), CallFailure::Cancelled);
        assert_eq!(
            GatewayError::BudgetExhausted { budget: None }.failure(),
            CallFailure::ProviderError {
                status: SafeU64::saturating(402),
            }
        );
    }

    #[test]
    fn quota_exceeded_daily_and_zero_quota_skip_same_model_retries() {
        let daily = GatewayError::QuotaExceeded {
            retry_after: Duration::from_secs(60),
            detail: Box::new(RateLimitNotice {
                daily_exhausted: true,
                ..RateLimitNotice::default()
            }),
        };
        assert!(daily.same_model_retry_pointless());
        assert!(!daily.is_same_model_retryable());
        assert!(daily.is_failoverable());

        let zero = GatewayError::QuotaExceeded {
            retry_after: Duration::from_secs(60),
            detail: Box::new(RateLimitNotice {
                zero_quota: true,
                ..RateLimitNotice::default()
            }),
        };
        assert!(zero.same_model_retry_pointless());
        assert!(!zero.is_same_model_retryable());
        assert!(zero.is_failoverable());

        let rpm = GatewayError::QuotaExceeded {
            retry_after: Duration::from_secs(5),
            detail: Box::new(RateLimitNotice {
                rpm_limit: Some(10),
                ..RateLimitNotice::default()
            }),
        };
        assert!(!rpm.same_model_retry_pointless());
        assert!(rpm.is_same_model_retryable());
    }

    #[test]
    fn retry_reason_vi_covers_all_retryable_variants() {
        assert!(!GatewayError::Timeout.retry_reason_vi().is_empty());
        assert!(
            !GatewayError::AccountQuota { status: 403 }
                .retry_reason_vi()
                .is_empty()
        );
        assert!(
            !GatewayError::RateLimited {
                retry_after: Duration::from_secs(1),
            }
            .retry_reason_vi()
            .is_empty()
        );
        assert!(
            !GatewayError::Overloaded { retry_after: None }
                .retry_reason_vi()
                .is_empty()
        );
        assert!(
            !GatewayError::Server { status: 0 }
                .retry_reason_vi()
                .is_empty()
        );
        assert!(
            !GatewayError::Server { status: 502 }
                .retry_reason_vi()
                .is_empty()
        );
        assert!(
            !GatewayError::Network("eof".into())
                .retry_reason_vi()
                .is_empty()
        );
    }

    #[test]
    fn model_unavailable_recognizes_tools_required_and_404() {
        let headers = HeaderMap::new();
        let needs_tools = GatewayError::from_response(
            400,
            &headers,
            r#"{"error":{"message":"This model requires a non-empty 'tools' array"}}"#,
        );
        assert!(needs_tools.is_model_unavailable());
        assert!(needs_tools.is_failoverable());
        assert!(needs_tools.same_model_retry_pointless());
    }
}
