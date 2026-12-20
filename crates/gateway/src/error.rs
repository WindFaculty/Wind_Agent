//! Gateway error classes (DES-G3-052) and their protocol v3 mapping.

use std::time::{Duration, SystemTime};

use reqwest::header::{HeaderMap, RETRY_AFTER};
use windagent_protocol::redaction::redact_secrets;
use windagent_protocol::v3::{Budget, ErrorCode, SafeU64};

use crate::ratelimit::{RateLimitNotice, parse_rate_limit_response};

const MAX_BODY_CHARS: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GatewayError {
    /// 401/403. Never retried.
    Auth,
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
                | Self::Server { status: 500..=599 }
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

    /// Only provider faults count towards the circuit breaker; a bad key or a
    /// local cancellation must not open it. 429 counts, 401/402/404 do not.
    #[must_use]
    pub const fn is_provider_failure(&self) -> bool {
        matches!(
            self,
            Self::RateLimited { .. }
                | Self::QuotaExceeded { .. }
                | Self::Overloaded { .. }
                | Self::Server { status: 500..=599 }
                | Self::Timeout
                | Self::Network(_)
        )
    }

    #[must_use]
    pub fn error_code(&self) -> ErrorCode {
        match self {
            Self::Auth => ErrorCode::ProviderAuth,
            Self::RateLimited { retry_after } | Self::QuotaExceeded { retry_after, .. } => {
                ErrorCode::ProviderRateLimited {
                    retry_after_s: SafeU64::saturating(retry_after.as_secs()),
                }
            }
            Self::Overloaded { .. } => ErrorCode::ProviderOverloaded,
            Self::Server { status } | Self::Client { status, .. } => ErrorCode::ProviderError {
                status: SafeU64::saturating(u64::from(*status)),
            },
            Self::Timeout => ErrorCode::Timeout,
            Self::Network(_) => ErrorCode::ProviderError {
                status: SafeU64::saturating(0),
            },
            Self::Cancelled => ErrorCode::Cancelled,
            Self::BudgetExhausted { .. } => ErrorCode::ProviderError {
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
            Self::Timeout => {
                "Quá thời gian chờ phản hồi từ provider (timeout).".to_string()
            }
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
        match status {
            401 | 403 => Self::Auth,
            408 => Self::Timeout,
            429 => {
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
            _ => Self::Client {
                status,
                body: redacted_body(body),
            },
        }
    }
}

fn redacted_body(body: &str) -> String {
    let (clean, _) = redact_secrets(body.trim());
    clean.chars().take(MAX_BODY_CHARS).collect()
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

impl std::fmt::Display for GatewayError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Auth => write!(formatter, "provider authentication failed"),
            Self::RateLimited { retry_after } => {
                write!(
                    formatter,
                    "provider rate limited, retry after {}s",
                    retry_after.as_secs()
                )
            }
            Self::QuotaExceeded { detail, .. } => {
                write!(formatter, "provider rate limited: {}", detail.summary_vi())
            }
            Self::Overloaded { retry_after } => match retry_after {
                Some(delay) => write!(
                    formatter,
                    "provider overloaded, retry after {}s",
                    delay.as_secs()
                ),
                None => write!(formatter, "provider overloaded"),
            },
            Self::Server { status } => write!(formatter, "provider server error {status}"),
            Self::Client { status, body } => write!(formatter, "provider error {status}: {body}"),
            Self::Timeout => write!(formatter, "model stream idle timeout"),
            Self::Network(message) => write!(formatter, "model network error: {message}"),
            Self::Cancelled => write!(formatter, "model call cancelled"),
            Self::BudgetExhausted { .. } => write!(
                formatter,
                "Đã hết ngân sách và không còn model miễn phí hoặc cục bộ phù hợp. Hãy nâng giới hạn hoặc đổi model."
            ),
        }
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
        assert_eq!(GatewayError::Auth.error_code(), ErrorCode::ProviderAuth);
        assert_eq!(GatewayError::Cancelled.error_code(), ErrorCode::Cancelled);
        assert_eq!(GatewayError::Timeout.error_code(), ErrorCode::Timeout);
        assert_eq!(
            GatewayError::RateLimited {
                retry_after: Duration::from_secs(9)
            }
            .error_code(),
            ErrorCode::ProviderRateLimited {
                retry_after_s: SafeU64::new(9)
            }
        );
        assert_eq!(
            GatewayError::Server { status: 502 }.error_code(),
            ErrorCode::ProviderError {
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
        assert!(formatted.contains("Model deepseek-x not found"), "{formatted}");

        let leaked = GatewayError::Client {
            status: 400,
            body: "bad api_key=sk-secret-123456".to_string(),
        }
        .detailed_message_vi();
        assert!(!leaked.contains("sk-secret-123456"), "{leaked}");
    }
}
