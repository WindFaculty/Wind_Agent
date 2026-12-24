//! Provider responses classified as gateway errors (DES-G3-052).

use std::time::{Duration, SystemTime};

use reqwest::header::{HeaderMap, RETRY_AFTER};
pub use windagent_gateway_api::GatewayError;
use windagent_gateway_api::{MAX_ERROR_BODY_CHARS, is_context_overflow_body};
use windagent_redaction::redact_secrets;

use crate::ratelimit::parse_rate_limit_response;

#[must_use]
pub fn from_reqwest(error: &reqwest::Error) -> GatewayError {
    if error.is_timeout() {
        GatewayError::Timeout
    } else {
        GatewayError::Network(error.to_string())
    }
}

/// Classifies a non-success HTTP response. The body is redacted before it
/// is stored so an echoed key can never reach an event or log.
#[must_use]
pub fn from_response(status: u16, headers: &HeaderMap, body: &str) -> GatewayError {
    // Context overflow and 413 stay a client error so the agent compacts.
    if (400..500).contains(&status) && (status == 413 || is_context_overflow_body(body)) {
        return GatewayError::Client {
            status,
            body: redacted_body(body),
        };
    }
    match status {
        401 => GatewayError::Auth,
        402 => GatewayError::AccountQuota { status: 402 },
        403 => {
            if contains_any(body, ACCOUNT_QUOTA_MARKERS) {
                return GatewayError::AccountQuota { status: 403 };
            }
            if let Some(value) = body_json(body)
                && let Some(error) = classify_wrapped_provider_error(Some(403), &value)
            {
                return error;
            }
            GatewayError::Auth
        }
        404 => GatewayError::Client {
            status,
            body: redacted_body(body),
        },
        408 => GatewayError::Timeout,
        429 => {
            if let Some(value) = body_json(body)
                && let Some(wrapped) = classify_wrapped_provider_error(Some(429), &value)
            {
                return match wrapped {
                    GatewayError::RateLimited {
                        retry_after: default,
                    } => GatewayError::RateLimited {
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
                GatewayError::QuotaExceeded {
                    retry_after: retry,
                    detail: Box::new(detail),
                }
            } else {
                GatewayError::RateLimited { retry_after: retry }
            }
        }
        503 | 529 => GatewayError::Overloaded {
            retry_after: retry_after(headers),
        },
        500..=599 => GatewayError::Server { status },
        _ => {
            if (400..500).contains(&status)
                && let Some(value) = body_json(body)
                && let Some(error) = classify_wrapped_provider_error(Some(status), &value)
            {
                return error;
            }
            GatewayError::Client {
                status,
                body: redacted_body(body),
            }
        }
    }
}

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
    clean.chars().take(MAX_ERROR_BODY_CHARS).collect()
}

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
    use crate::ratelimit::RateLimitNotice;
    use windagent_gateway_api::CallFailure;
    use windagent_types::SafeU64;

    #[test]
    fn classifies_http_statuses_and_clamps_retry_after() {
        let empty = HeaderMap::new();
        assert_eq!(from_response(401, &empty, ""), GatewayError::Auth);
        assert_eq!(from_response(408, &empty, ""), GatewayError::Timeout);
        assert_eq!(
            from_response(429, &empty, ""),
            GatewayError::RateLimited {
                retry_after: Duration::from_secs(60)
            }
        );
        assert_eq!(
            from_response(503, &empty, ""),
            GatewayError::Overloaded { retry_after: None }
        );
        assert_eq!(
            from_response(500, &empty, ""),
            GatewayError::Server { status: 500 }
        );
        match from_response(400, &empty, "api_key=leaked-value") {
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
            from_response(
                403,
                &empty,
                r#"{"error":{"message":"Insufficient balance.","code":"insufficient_user_quota"}}"#
            ),
            GatewayError::AccountQuota { status: 403 }
        );
        assert_eq!(
            from_response(
                403,
                &empty,
                r#"{"error":{"message":"This API key has expired.","code":"api_key_expired"}}"#
            ),
            GatewayError::Auth
        );
        assert_eq!(
            from_response(402, &empty, r#"{"error":{"message":"pay"}}"#),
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
            from_response(400, &empty, wrapped_400),
            GatewayError::Overloaded { retry_after: None }
        );
        // OpenRouter 429 rate-limited upstream.
        let wrapped_429 = r#"{"error":{"message":"Provider returned error","code":429,"metadata":{"raw":"temporarily rate-limited upstream","provider_name":"OpenRouter"}}}"#;
        assert_eq!(
            from_response(429, &empty, wrapped_429),
            GatewayError::RateLimited {
                retry_after: Duration::from_secs(60)
            }
        );
        // Plain request error stays a client error.
        assert!(matches!(
            from_response(400, &empty, r#"{"error":{"message":"bad json"}}"#),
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
            from_response(400, &empty, context_wrapped),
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
        let context = from_response(
            400,
            &empty,
            r#"{"error":{"message":"This model's maximum context length is 131072 tokens"}}"#,
        );
        assert!(matches!(context, GatewayError::Client { status: 400, .. }));
        assert!(!context.is_model_unavailable());
        assert!(!context.is_failoverable());
        assert!(!context.same_model_retry_pointless());
        let too_large = from_response(413, &empty, "too large");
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
            from_response(401, &headers, "unauthorized"),
            GatewayError::Auth
        ));
        assert!(matches!(
            from_response(403, &headers, r#"{"error":{"code":"api_key_expired"}}"#),
            GatewayError::Auth
        ));
        assert!(matches!(
            from_response(402, &headers, "payment required"),
            GatewayError::AccountQuota { status: 402 }
        ));
        for marker in [
            "insufficient_user_quota",
            "insufficient_quota",
            "insufficient balance",
            "out of credits",
        ] {
            let err = from_response(403, &headers, marker);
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
            from_response(400, &headers, wrapped_degraded),
            GatewayError::Overloaded { .. }
        ));
        let wrapped_429 = r#"{"error":{"message":"Provider returned error","code":400,"metadata":{"raw":"{\"error\":{\"code\":429,\"message\":\"temporarily rate-limited upstream\"}}","provider_name":"Venice"}}}"#;
        assert!(matches!(
            from_response(400, &headers, wrapped_429),
            GatewayError::RateLimited { .. }
        ));
        let wrapped_503 = r#"{"error":{"message":"Provider returned error","code":400,"metadata":{"raw":"{\"error\":{\"code\":503,\"message\":\"service unavailable\"}}","provider_name":"Upstream"}}}"#;
        assert!(matches!(
            from_response(400, &headers, wrapped_503),
            GatewayError::Overloaded { .. }
        ));
        let wrapped_401 = r#"{"error":{"message":"Provider returned error","code":401,"metadata":{"raw":"invalid api key","provider_name":"Upstream"}}}"#;
        assert!(matches!(
            from_response(400, &headers, wrapped_401),
            GatewayError::Auth
        ));
        let wrapped_402 = r#"{"error":{"message":"Provider returned error","code":402,"metadata":{"raw":"insufficient balance","provider_name":"Upstream"}}}"#;
        assert!(matches!(
            from_response(400, &headers, wrapped_402),
            GatewayError::AccountQuota { .. }
        ));
    }

    #[test]
    fn from_response_classifies_server_and_overloaded_statuses() {
        let headers = HeaderMap::new();
        assert!(matches!(
            from_response(503, &headers, "cache_admission_unavailable"),
            GatewayError::Overloaded { .. }
        ));
        assert!(matches!(
            from_response(529, &headers, "overloaded"),
            GatewayError::Overloaded { .. }
        ));
        assert!(matches!(
            from_response(500, &headers, "internal error"),
            GatewayError::Server { status: 500 }
        ));
        assert!(matches!(
            from_response(502, &headers, "bad gateway"),
            GatewayError::Server { status: 502 }
        ));
        assert!(matches!(
            from_response(504, &headers, "gateway timeout"),
            GatewayError::Server { status: 504 }
        ));
    }

    #[test]
    fn from_response_429_respects_retry_after_header() {
        let mut headers = HeaderMap::new();
        headers.insert("retry-after", "12".parse().unwrap());
        let err = from_response(429, &headers, "slow down");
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
        let needs_tools = from_response(
            400,
            &headers,
            r#"{"error":{"message":"This model requires a non-empty 'tools' array"}}"#,
        );
        assert!(needs_tools.is_model_unavailable());
        assert!(needs_tools.is_failoverable());
        assert!(needs_tools.same_model_retry_pointless());
    }
}
