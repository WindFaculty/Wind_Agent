//! Provider failure normalization (OpenAI-compatible families: OpenRouter,
//! KiraAI, DeepSeek direct, future compatible providers).
//!
//! HTTP status alone is not enough (P34): a provider can answer `401` with a
//! body that says "temporarily unavailable", and a rate limit can arrive under
//! a non-429 status. The normalizer combines, deterministically:
//!
//! 1. HTTP status (structural)
//! 2. structured provider error code
//! 3. narrow body-message markers (one canonical phrase per failure family)
//! 4. transport-level failure kind
//!
//! Rules are ordered and conservative: when nothing matches, the structural
//! status mapping wins; an unrecognized `401` stays an authentication failure
//! (never silently retried as transient), and an unrecognized message stays
//! [`ProviderErrorKind::Unknown`].

use wind_model::domain::{ProviderError, ProviderErrorKind};

/// Largest accepted `Retry-After` hint (one hour). The health policy applies
/// its own (smaller) ceiling; this only guards nonsense values.
pub(crate) const MAX_RETRY_AFTER_MS: u64 = 3_600_000;

const RATE_LIMIT_MARKERS: &[&str] = &[
    "rate limit",
    "rate_limit",
    "rate-limit",
    "too many requests",
    "requests per minute",
    "request per minute",
    "yêu cầu/phút",
    "yeu cau/phut",
    "giới hạn cuộc gọi",
    "gioi han cuoc goi",
    "cuộc gọi tối đa",
    "cuoc goi toi da",
    "rpm limit",
    "limit exceeded per minute",
];

const TRANSIENT_MARKERS: &[&str] = &[
    "temporarily unavailable",
    "temporarily_unavailable",
    "stream failed",
    "service unavailable",
    "server is busy",
    "try again later",
    "please retry",
    "upstream error",
    "connection error",
    // OpenRouter wraps an upstream provider failure in a 400 with this exact
    // message ("Provider returned error"); it is not a Wind-payload problem,
    // so it must stay retryable/switchable instead of terminal (P37).
    "provider returned error",
    "provider error",
];

const OVERLOADED_MARKERS: &[&str] = &[
    "overloaded",
    "at capacity",
    "capacity exceeded",
    "server overloaded",
];

const AUTH_MARKERS: &[&str] = &[
    "invalid api key",
    "incorrect api key",
    "invalid_api_key",
    "api key not valid",
    "missing api key",
    "expired api key",
    "unauthorized",
    "authentication failed",
    "authentication_error",
    "invalid token",
];

const MODEL_NOT_FOUND_MARKERS: &[&str] = &[
    "model not found",
    "model_not_found",
    "unknown model",
    "no such model",
    "model does not exist",
    "model_not_exist",
    // "The model `x/y` does not exist" breaks the model/verb adjacency.
    "does not exist",
];

const MODEL_UNAVAILABLE_MARKERS: &[&str] = &[
    "model is unavailable",
    "model unavailable",
    "model_unavailable",
    "no available channel",
    "no available provider",
    "no available upstream",
];

const CONTEXT_MARKERS: &[&str] = &[
    "context_length_exceeded",
    "context length",
    "maximum context",
    "context window",
    "prompt is too long",
    "too many tokens",
];

const CONTENT_FILTER_MARKERS: &[&str] = &[
    "content_filter",
    "content filter",
    "content policy",
    "safety system",
    "flagged by",
    "moderation",
];

fn matches_any(haystack: &str, markers: &[&str]) -> bool {
    markers.iter().any(|marker| haystack.contains(marker))
}

/// Normalize one HTTP failure response.
///
/// `message` is the sanitized provider message (already redacted/truncated by
/// the caller); `provider_code` is the structured code when the body carried
/// one; `retry_after_ms` is the parsed `Retry-After` header when valid.
pub(crate) fn normalize_http_failure(
    status: u16,
    provider_code: Option<&str>,
    retry_after_ms: Option<u64>,
    message: Option<&str>,
) -> ProviderError {
    let code = provider_code.map(str::to_ascii_lowercase);
    let message_lower = message.unwrap_or_default().to_lowercase();
    let kind = classify(status, code.as_deref(), &message_lower);
    let mut error = ProviderError::new(
        kind,
        message
            .map(str::to_string)
            .unwrap_or_else(|| format!("provider returned HTTP {status}")),
    )
    .with_status(status);
    if let Some(code) = provider_code {
        error = error.with_provider_code(code);
    }
    if let Some(retry_after) = retry_after_ms {
        error = error.with_retry_after_ms(retry_after);
    }
    error
}

/// Normalize one mid-stream error payload (`{"error":{...}}` in SSE).
pub(crate) fn normalize_stream_failure(
    provider_code: Option<&str>,
    message: &str,
) -> ProviderError {
    let code = provider_code.map(str::to_ascii_lowercase);
    let message_lower = message.to_lowercase();
    let kind = classify(0, code.as_deref(), &message_lower);
    let kind = if kind == ProviderErrorKind::Unknown {
        // A stream error with no recognizable semantics is a provider-side
        // internal failure, not a request error.
        ProviderErrorKind::ProviderInternal
    } else {
        kind
    };
    let mut error = ProviderError::new(kind, message.to_string());
    if let Some(code) = provider_code {
        error = error.with_provider_code(code);
    }
    error
}

fn classify(status: u16, code: Option<&str>, message: &str) -> ProviderErrorKind {
    // 1. Structured provider code is the strongest signal.
    if let Some(kind) = code.and_then(classify_code) {
        return kind;
    }

    // 2. Rate limits are checked first: providers return them under 401/400/500
    //    as well as 429 (KiraAI free pool).
    if status == 429 || matches_any(message, RATE_LIMIT_MARKERS) {
        return ProviderErrorKind::RateLimit;
    }

    let has_auth = matches_any(message, AUTH_MARKERS);
    let has_transient = matches_any(message, TRANSIENT_MARKERS);
    let has_overloaded = matches_any(message, OVERLOADED_MARKERS);

    // 3. A real credential failure always wins over transient wording: never
    //    turn an ambiguous 401 into an endlessly retried transient failure.
    if has_auth {
        return match status {
            403 => ProviderErrorKind::Permission,
            _ => ProviderErrorKind::Authentication,
        };
    }
    if status == 403 && !has_transient {
        return ProviderErrorKind::Permission;
    }

    // 4. Semantic overload/unavailability: the P34 "HTTP 401 + temporarily
    //    unavailable" case.
    if has_overloaded || status == 529 {
        return ProviderErrorKind::Overloaded;
    }
    if has_transient {
        return ProviderErrorKind::ServiceUnavailable;
    }

    // 5. Request/model-scoped markers.
    if matches_any(message, CONTENT_FILTER_MARKERS) {
        return ProviderErrorKind::ContentFiltered;
    }
    if matches_any(message, CONTEXT_MARKERS) {
        return ProviderErrorKind::ContextOverflow;
    }
    if matches_any(message, MODEL_NOT_FOUND_MARKERS) {
        return ProviderErrorKind::ModelNotFound;
    }
    if matches_any(message, MODEL_UNAVAILABLE_MARKERS) {
        return ProviderErrorKind::ModelUnavailable;
    }

    // 6. Structural status mapping (conservative defaults). Mid-stream errors
    //    often carry the HTTP status as a numeric provider code instead of a
    //    real HTTP response.
    let effective_status = if status == 0 {
        code.and_then(|code| code.parse::<u16>().ok())
            .filter(|status| *status >= 400)
            .unwrap_or(0)
    } else {
        status
    };
    ProviderError::from_http_status(effective_status, None).kind
}

fn classify_code(code: &str) -> Option<ProviderErrorKind> {
    let kind = match code {
        "context_length_exceeded" | "context_exceeded" | "context_overflow" => {
            ProviderErrorKind::ContextOverflow
        }
        "rate_limit_exceeded" | "rate_limited" | "rate_limit" | "too_many_requests" => {
            ProviderErrorKind::RateLimit
        }
        "model_not_found" | "model_does_not_exist" | "unknown_model" => {
            ProviderErrorKind::ModelNotFound
        }
        "model_unavailable" | "no_available_channel" | "no_available_provider" => {
            ProviderErrorKind::ModelUnavailable
        }
        "content_filter" | "content_policy_violation" => ProviderErrorKind::ContentFiltered,
        "invalid_api_key" | "authentication_error" | "invalid_token" => {
            ProviderErrorKind::Authentication
        }
        "permission_denied" | "insufficient_permissions" => ProviderErrorKind::Permission,
        "overloaded" | "server_overloaded" => ProviderErrorKind::Overloaded,
        "service_unavailable" | "temporarily_unavailable" | "upstream_error" => {
            ProviderErrorKind::ServiceUnavailable
        }
        // The upstream wrapper failure OpenRouter reports with HTTP 400.
        "provider_error" | "provider_returned_error" => ProviderErrorKind::ServiceUnavailable,
        "timeout" | "gateway_timeout" => ProviderErrorKind::Timeout,
        _ => return None,
    };
    Some(kind)
}

/// Parse a `Retry-After` header value (delta-seconds form). The HTTP-date form
/// is not accepted: it would need a synchronized clock and is never worth the
/// risk of a bogus long cooldown.
pub(crate) fn parse_retry_after(seconds: Option<&str>) -> Option<u64> {
    let raw = seconds?.trim();
    let parsed: f64 = raw.parse().ok()?;
    if !parsed.is_finite() || parsed < 0.0 {
        return None;
    }
    let millis = (parsed * 1000.0) as u64;
    Some(millis.min(MAX_RETRY_AFTER_MS))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(status: u16, message: &str) -> ProviderErrorKind {
        normalize_http_failure(status, None, None, Some(message)).kind
    }

    #[test]
    fn kira_rate_limit_vietnamese_message_is_rate_limited() {
        let error = normalize_http_failure(
            401,
            None,
            Some(30_000),
            Some("Bạn đã đạt giới hạn cuộc gọi tối đa (18 yêu cầu/phút)"),
        );
        assert_eq!(error.kind, ProviderErrorKind::RateLimit);
        assert_eq!(error.http_status, Some(401));
        assert_eq!(error.retry_after_ms, Some(30_000));
        assert!(!error.message_safe.is_empty());
    }

    #[test]
    fn unaccented_rate_limit_marker_is_recognized() {
        let error = normalize_http_failure(
            500,
            None,
            None,
            Some("Ban da dat gioi han cuoc goi toi da (18 yeu cau/phut)"),
        );
        assert_eq!(error.kind, ProviderErrorKind::RateLimit);
    }

    #[test]
    fn kira_401_temporary_outage_is_not_authentication() {
        let error = normalize_http_failure(
            401,
            None,
            None,
            Some("AI service stream failed: temporarily unavailable"),
        );
        assert_eq!(error.kind, ProviderErrorKind::ServiceUnavailable);
        assert!(error.retryable, "a temporary outage is retryable");
        assert!(error.retry_directive().other_provider);
    }

    #[test]
    fn real_401_credential_failure_stays_authentication() {
        for message in [
            "Invalid API key provided",
            "Unauthorized",
            "Authentication failed: missing api key",
            "",
        ] {
            let error = normalize_http_failure(401, None, None, Some(message));
            assert_eq!(
                error.kind,
                ProviderErrorKind::Authentication,
                "message {message:?} must classify as authentication"
            );
            assert!(!error.retryable);
            assert!(!error.retry_directive().allows_switch());
        }
    }

    #[test]
    fn ambiguous_401_with_auth_and_transient_wording_prefers_auth() {
        let error = normalize_http_failure(
            401,
            None,
            None,
            Some("invalid api key (upstream temporarily unavailable)"),
        );
        assert_eq!(error.kind, ProviderErrorKind::Authentication);
    }

    #[test]
    fn openrouter_status_matrix() {
        assert_eq!(kind(429, ""), ProviderErrorKind::RateLimit);
        assert_eq!(kind(500, ""), ProviderErrorKind::ProviderInternal);
        assert_eq!(kind(502, ""), ProviderErrorKind::ProviderInternal);
        assert_eq!(kind(503, ""), ProviderErrorKind::ServiceUnavailable);
        assert_eq!(kind(504, ""), ProviderErrorKind::Timeout);
        assert_eq!(kind(529, ""), ProviderErrorKind::Overloaded);
        assert_eq!(kind(403, ""), ProviderErrorKind::Permission);
        assert_eq!(kind(400, ""), ProviderErrorKind::InvalidRequest);
        assert_eq!(kind(404, ""), ProviderErrorKind::Unknown);
    }

    #[test]
    fn provider_codes_are_authoritative() {
        let error = normalize_http_failure(
            400,
            Some("context_length_exceeded"),
            None,
            Some("This model's maximum context length is 8192 tokens"),
        );
        assert_eq!(error.kind, ProviderErrorKind::ContextOverflow);
        assert_eq!(
            error.provider_code.as_deref(),
            Some("context_length_exceeded")
        );

        let missing = normalize_http_failure(
            404,
            Some("model_not_found"),
            None,
            Some("no endpoints found"),
        );
        assert_eq!(missing.kind, ProviderErrorKind::ModelNotFound);

        let limited =
            normalize_http_failure(400, Some("rate_limit_exceeded"), None, Some("some wording"));
        assert_eq!(limited.kind, ProviderErrorKind::RateLimit);
    }

    #[test]
    fn model_and_content_markers_are_classified() {
        assert_eq!(
            kind(400, "The model `foo/bar` does not exist"),
            ProviderErrorKind::ModelNotFound
        );
        assert_eq!(
            kind(503, "No available channel for model xyz"),
            ProviderErrorKind::ModelUnavailable
        );
        assert_eq!(
            kind(400, "prompt is too long for this model"),
            ProviderErrorKind::ContextOverflow
        );
        assert_eq!(
            kind(400, "Your request was rejected by our content policy"),
            ProviderErrorKind::ContentFiltered
        );
    }

    #[test]
    fn unknown_wording_falls_back_to_status_defaults() {
        assert_eq!(
            kind(401, "something unexpected"),
            ProviderErrorKind::Authentication
        );
        assert_eq!(
            kind(500, "something unexpected"),
            ProviderErrorKind::ProviderInternal
        );
        assert_eq!(kind(418, "teapot"), ProviderErrorKind::Unknown);
    }

    #[test]
    fn upstream_wrapper_400_is_transient_not_a_request_error() {
        // OpenRouter reports an upstream provider failure as HTTP 400 with
        // "Provider returned error"; classifying it InvalidRequest made the
        // gateway terminal instead of switching routes (P37).
        let error = normalize_http_failure(400, Some("400"), None, Some("Provider returned error"));
        assert_eq!(error.kind, ProviderErrorKind::ServiceUnavailable);
        assert!(error.retryable);
        assert!(
            error.retry_directive().allows_switch(),
            "an upstream wrapper failure must allow route switching"
        );

        let coded = normalize_http_failure(400, Some("provider_error"), None, Some("some wording"));
        assert_eq!(coded.kind, ProviderErrorKind::ServiceUnavailable);

        // A genuine Wind-payload 400 stays terminal.
        let payload = normalize_http_failure(
            400,
            None,
            None,
            Some("Invalid value for 'tools': expected an object"),
        );
        assert_eq!(payload.kind, ProviderErrorKind::InvalidRequest);
        assert!(!payload.retryable);
    }

    #[test]
    fn stream_errors_normalize_without_a_status() {
        let transient = normalize_stream_failure(
            Some("502"),
            "AI service stream failed: temporarily unavailable",
        );
        assert_eq!(transient.kind, ProviderErrorKind::ServiceUnavailable);

        let unknown = normalize_stream_failure(None, "something odd happened");
        assert_eq!(unknown.kind, ProviderErrorKind::ProviderInternal);

        let limited = normalize_stream_failure(None, "rate limit exceeded");
        assert_eq!(limited.kind, ProviderErrorKind::RateLimit);

        let numeric_status = normalize_stream_failure(Some("502"), "upstream connection dropped");
        assert_eq!(numeric_status.kind, ProviderErrorKind::ProviderInternal);

        let numeric_unavailable = normalize_stream_failure(Some("503"), "please retry");
        assert_eq!(
            numeric_unavailable.kind,
            ProviderErrorKind::ServiceUnavailable
        );
    }

    #[test]
    fn retry_after_parsing_is_bounded() {
        assert_eq!(parse_retry_after(Some("30")), Some(30_000));
        assert_eq!(parse_retry_after(Some(" 1.5 ")), Some(1_500));
        assert_eq!(parse_retry_after(Some("-3")), None);
        assert_eq!(parse_retry_after(Some("not-a-number")), None);
        assert_eq!(parse_retry_after(None), None);
        assert_eq!(
            parse_retry_after(Some("99999999")),
            Some(MAX_RETRY_AFTER_MS),
            "absurd hints are clipped"
        );
    }
}
