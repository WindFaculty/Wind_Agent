//! Why a model call failed.

use std::time::Duration;

use windagent_redaction::redact_secrets;
use windagent_types::SafeU64;

use crate::{Budget, CallFailure, RateLimitNotice};

/// A stored error body is cut at this many characters.
pub const MAX_ERROR_BODY_CHARS: usize = 500;

#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum GatewayError {
    /// The service connection failed. A partially executed call must not be replayed.
    Service(windagent_service::CallError),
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

impl From<windagent_service::CallError> for GatewayError {
    fn from(error: windagent_service::CallError) -> Self {
        Self::Service(error)
    }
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
            Self::Service(_) | Self::Network(_) => CallFailure::ProviderError {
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
            Self::Service(_) => "Dịch vụ gọi model gián đoạn. Hãy thử lại.".to_string(),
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

/// The provider refused the request because it does not fit the context.
#[must_use]
pub fn is_context_overflow_body(body: &str) -> bool {
    contains_any(body, CONTEXT_OVERFLOW_MARKERS)
}

fn contains_any(body: &str, markers: &[&str]) -> bool {
    let lower = body.to_ascii_lowercase();
    markers.iter().any(|marker| lower.contains(marker))
}

/// The message for people inside a JSON error body. A stored body is cut at
/// [`MAX_ERROR_BODY_CHARS`], so it may no longer parse as a whole; the raw body stays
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
            return formatted.chars().take(MAX_ERROR_BODY_CHARS).collect();
        }
    }
    trimmed.chars().take(MAX_ERROR_BODY_CHARS).collect()
}

impl std::fmt::Debug for GatewayError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let raw = match self {
            Self::Service(error) => format!("Service({error})"),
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
            Self::Service(_) => self.detailed_message_vi(),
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
}
