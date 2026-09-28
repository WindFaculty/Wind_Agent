//! OpenRouter payload and error parsing (split from `openrouter.rs` at P05).
//!
//! Reasoning fields are preserved exactly once (G04 invariant I16): the plain
//! `reasoning` string wins, `reasoning_content` is the Chinese-compatible
//! alias, and `reasoning_details` is only the fallback shape.

use crate::providers::adapter::malformed;
use crate::providers::normalize::{normalize_http_failure, normalize_stream_failure};
use serde_json::Value;
use wind_model::domain::{FinishReason, ModelStreamEvent, ProviderError, ProviderErrorKind, Usage};
use wind_model::ports::{SinkOutcome, StreamSink};

pub(crate) const DEFAULT_CONNECT_TIMEOUT_MS: u64 = 15_000;
pub(crate) const DEFAULT_FIRST_TOKEN_TIMEOUT_MS: u64 = 30_000;
pub(crate) const DEFAULT_IDLE_TIMEOUT_MS: u64 = 60_000;
pub(crate) const DEFAULT_OVERALL_TIMEOUT_MS: u64 = 300_000;
const MAX_ERROR_BODY_BYTES: usize = 8 * 1024;

pub(crate) fn process_payload(
    payload: &str,
    finish: &mut Option<FinishReason>,
    usage: &mut Usage,
    provider_request_id: &mut Option<String>,
    saw_token: &mut bool,
    saw_activity: &mut bool,
    sink: &mut dyn StreamSink,
) -> Result<(), ProviderError> {
    let value: Value = serde_json::from_str(payload)
        .map_err(|error| malformed(format!("invalid SSE JSON: {error}")))?;

    if let Some(error) = value.get("error").filter(|value| !value.is_null()) {
        let code = error
            .get("code")
            .map(render_scalar)
            .filter(|value| !value.is_empty());
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .map(sanitize_message)
            .unwrap_or_else(|| "provider reported an error".to_string());
        return Err(normalize_stream_failure(code.as_deref(), &message));
    }

    if let Some(raw) = value.get("id").and_then(Value::as_str) {
        if provider_request_id.is_none() {
            *provider_request_id = Some(raw.to_string());
        }
    }

    if let Some(raw_usage) = value.get("usage").filter(|value| !value.is_null()) {
        *usage = map_usage(raw_usage);
        sink.emit(ModelStreamEvent::UsageUpdate {
            usage: usage.clone(),
        })?;
    }

    let Some(choice) = value
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
    else {
        return Ok(());
    };

    if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
        *finish = Some(FinishReason::parse(reason));
        if matches!(*finish, Some(FinishReason::Unknown(_))) {
            // Unknown finish reasons are preserved verbatim, never coerced.
        }
    }

    let Some(delta) = choice.get("delta") else {
        return Ok(());
    };

    if let Some(content) = delta.get("content").and_then(Value::as_str) {
        if !content.is_empty() {
            *saw_token = true;
            *saw_activity = true;
            if sink.emit(ModelStreamEvent::TextDelta {
                text: content.to_string(),
            })? == SinkOutcome::Stop
            {
                return Err(ProviderError::cancelled());
            }
        }
    }
    // Reasoning is provider-specific: OpenRouter/OpenAI-compatible endpoints
    // use `reasoning` (and duplicate it in `reasoning_details`), several
    // Chinese-compatible endpoints use `reasoning_content`. Prefer the plain
    // string field and only fall back to the structured shape so reasoning is
    // never dropped and never double-counted (G04 invariant I16).
    let reasoning_text = delta
        .get("reasoning")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            delta
                .get("reasoning_content")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .or_else(|| {
            delta
                .get("reasoning_details")
                .and_then(Value::as_array)
                .map(|details| {
                    details
                        .iter()
                        .filter_map(|item| item.get("text").and_then(Value::as_str))
                        .collect::<String>()
                })
                .filter(|text| !text.is_empty())
        });
    if let Some(reasoning) = reasoning_text {
        if !reasoning.is_empty() {
            *saw_activity = true;
            sink.emit(ModelStreamEvent::ReasoningDelta { text: reasoning })?;
        }
    }
    if let Some(tool_calls) = delta.get("tool_calls").and_then(Value::as_array) {
        for call in tool_calls {
            let index = call.get("index").and_then(Value::as_u64).unwrap_or(0) as u32;
            if let Some(id) = call.get("id").and_then(Value::as_str) {
                if !id.is_empty() {
                    *saw_activity = true;
                    sink.emit(ModelStreamEvent::ToolCallStarted {
                        index,
                        provider_call_id: Some(id.to_string()),
                        tool_name: None,
                    })?;
                }
            }
            if let Some(function) = call.get("function") {
                if let Some(name) = function.get("name").and_then(Value::as_str) {
                    if !name.is_empty() {
                        *saw_token = true;
                        *saw_activity = true;
                        sink.emit(ModelStreamEvent::ToolCallStarted {
                            index,
                            provider_call_id: None,
                            tool_name: Some(name.to_string()),
                        })?;
                    }
                }
                if let Some(arguments) = function.get("arguments").and_then(Value::as_str) {
                    if !arguments.is_empty() {
                        *saw_token = true;
                        *saw_activity = true;
                        sink.emit(ModelStreamEvent::ToolCallArgumentsDelta {
                            index,
                            arguments_delta: arguments.to_string(),
                        })?;
                    }
                }
            }
        }
    }
    Ok(())
}

fn render_scalar(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

pub(crate) fn sanitize_message(message: &str) -> String {
    let redacted = wind_platform::observability::redact_text(message);
    let mut truncated: String = redacted.chars().take(200).collect();
    if redacted.chars().count() > 200 {
        truncated.push('…');
    }
    truncated
}

/// Provider messages that name no cause.
///
/// Kept lowercase because `GENERIC_PROVIDER_MESSAGES` is compared against the
/// output of [`sanitize_message`], which preserves the provider's casing — the
/// comparisons are case-insensitive via [`is_generic_provider_message`].
const GENERIC_PROVIDER_MESSAGES: &[&str] = &[
    "provider returned error",
    "internal error",
    "error",
    "unknown error",
];

/// True when a provider message says nothing an operator can act on, so a
/// better-worded one from elsewhere in the body should win.
fn is_generic_provider_message(message: &str) -> bool {
    let lowered = message.to_lowercase();
    GENERIC_PROVIDER_MESSAGES
        .iter()
        .any(|generic| lowered == *generic)
}

/// Map the OpenRouter usage shape into canonical usage.
pub fn map_usage(raw: &Value) -> Usage {
    let details = |key: &str| raw.get(key);
    Usage {
        input_tokens: raw.get("prompt_tokens").and_then(Value::as_u64),
        output_tokens: raw.get("completion_tokens").and_then(Value::as_u64),
        cache_read_tokens: details("prompt_tokens_details")
            .and_then(|value| value.get("cached_tokens"))
            .and_then(Value::as_u64),
        cache_write_tokens: None,
        reasoning_tokens: details("completion_tokens_details")
            .and_then(|value| value.get("reasoning_tokens"))
            .and_then(Value::as_u64),
        total_tokens: raw.get("total_tokens").and_then(Value::as_u64),
        cost_usd: raw.get("cost").and_then(Value::as_f64),
        cost_source: raw
            .get("cost")
            .and_then(Value::as_f64)
            .map(|_| "openrouter-usage".to_string()),
    }
}

pub(crate) fn map_transport_error(error: reqwest::Error) -> ProviderError {
    let message = sanitize_message(&error.to_string());
    if error.is_timeout() {
        ProviderError::new(ProviderErrorKind::Timeout, message)
    } else if error.is_connect() || error.is_request() {
        ProviderError::new(ProviderErrorKind::Connection, message)
    } else {
        ProviderError::new(ProviderErrorKind::ProviderInternal, message)
    }
}

/// Map an HTTP error response into the canonical taxonomy. `retry_after_ms` is
/// the parsed `Retry-After` header; the body is inspected for a structured code
/// and a sanitized message, then delegated to the semantic normalizer.
pub(crate) fn map_http_error(
    status: u16,
    body: &[u8],
    retry_after_ms: Option<u64>,
) -> ProviderError {
    let excerpt: String =
        String::from_utf8_lossy(&body[..body.len().min(MAX_ERROR_BODY_BYTES)]).to_string();
    let parsed: Value = serde_json::from_str(&excerpt).unwrap_or(Value::Null);
    let provider_code = parsed
        .get("error")
        .and_then(|error| error.get("code"))
        .map(render_scalar)
        .filter(|value| !value.is_empty());
    let message = parsed
        .get("error")
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
        .map(sanitize_message)
        .filter(|value| !value.is_empty());
    // OpenRouter puts the actionable text in `error.metadata.raw` and leaves
    // `error.message` as the constant "Provider returned error". A live 429 read
    // "Provider returned error" while the body three fields over said
    // "<model> is temporarily rate-limited upstream. Please retry shortly, or
    // add your own key…" — the one sentence that tells an operator whether to
    // wait, switch model, or change billing. It is provider-controlled free
    // text, so it goes through the same sanitizer and length cap as
    // `error.message` rather than being trusted.
    let detail = parsed
        .get("error")
        .and_then(|error| error.get("metadata"))
        .and_then(|metadata| metadata.get("raw"))
        .and_then(Value::as_str)
        .map(sanitize_message)
        .filter(|value| !value.is_empty() && !is_generic_provider_message(value));
    let message = message
        .filter(|value| !is_generic_provider_message(value))
        .or(detail);
    normalize_http_failure(
        status,
        provider_code.as_deref(),
        retry_after_ms,
        message.as_deref(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::openrouter::OpenRouterAdapter;
    use serde_json::json;
    use wind_model::domain::CancelToken;
    use wind_model::ports::{AdapterRequest, ProviderPort};

    #[test]
    fn usage_maps_reasoning_and_cache() {
        let raw = json!({
            "prompt_tokens": 10,
            "completion_tokens": 20,
            "total_tokens": 30,
            "prompt_tokens_details": {"cached_tokens": 4},
            "completion_tokens_details": {"reasoning_tokens": 7},
            "cost": 0.0001
        });
        let usage = map_usage(&raw);
        assert_eq!(usage.input_tokens, Some(10));
        assert_eq!(usage.output_tokens, Some(20));
        assert_eq!(usage.reasoning_tokens, Some(7));
        assert_eq!(usage.cache_read_tokens, Some(4));
        assert_eq!(usage.total_tokens, Some(30));
        assert_eq!(usage.cost_usd, Some(0.0001));
    }

    #[test]
    fn http_errors_map_to_canonical_kinds() {
        assert_eq!(
            map_http_error(401, b"{}", None).kind,
            ProviderErrorKind::Authentication
        );
        assert_eq!(
            map_http_error(429, b"{\"error\":{\"code\":\"rate_limited\"}}", None).kind,
            ProviderErrorKind::RateLimit
        );
        let overflow = map_http_error(
            400,
            b"{\"error\":{\"code\":\"context_length_exceeded\",\"message\":\"context length exceeded\"}}",
            None,
        );
        assert_eq!(overflow.kind, ProviderErrorKind::ContextOverflow);
        assert_eq!(
            map_http_error(503, b"{}", None).kind,
            ProviderErrorKind::ServiceUnavailable
        );
    }

    #[test]
    fn an_actionable_detail_replaces_a_contentless_provider_message() {
        // The exact shape a live OpenRouter 429 returned during the fault run:
        // `message` names no cause, `metadata.raw` says the model is throttled
        // upstream and to retry shortly. Kept on one line — a raw string does
        // not process a backslash line-continuation, so a wrapped copy would be
        // invalid JSON and this test would silently assert the fallback path.
        let body = br#"{"error":{"message":"Provider returned error","code":429,"metadata":{"raw":"vendor/model:free is temporarily rate-limited upstream. Please retry shortly, or add your own key to accumulate your rate limits."}}}"#;
        let error = map_http_error(429, body, None);
        assert_eq!(error.kind, ProviderErrorKind::RateLimit);
        assert!(
            error.message_safe.contains("rate-limited upstream"),
            "the actionable text must survive: {:?}",
            error.message_safe
        );
        assert!(
            !error.message_safe.contains("Provider returned error"),
            "the contentless message must be replaced, not prefixed: {:?}",
            error.message_safe
        );
    }

    #[test]
    fn a_specific_provider_message_still_wins_over_the_detail() {
        let body = br#"{"error":{"message":"context length exceeded","code":400,"metadata":{"raw":"some other upstream detail"}}}"#;
        let error = map_http_error(400, body, None);
        assert_eq!(error.message_safe, "context length exceeded");
    }

    #[test]
    fn a_detail_is_still_redacted_before_it_is_reported() {
        let body = br#"{"error":{"message":"Provider returned error","code":429,"metadata":{"raw":"upstream said: sk-or-v1-abcdef0123456789abcdef0123456789"}}}"#;
        let error = map_http_error(429, body, None);
        assert!(
            !error.message_safe.contains("sk-or-v1-abcdef0123456789"),
            "provider-controlled free text must go through the redactor: {:?}",
            error.message_safe
        );
    }

    #[test]
    fn kira_semantic_errors_normalize_before_the_router() {
        let body = br#"{"error":{"message":"AI service stream failed: temporarily unavailable"}}"#;
        let error = map_http_error(401, body, Some(12_000));
        assert_eq!(error.kind, ProviderErrorKind::ServiceUnavailable);
        assert_eq!(error.http_status, Some(401));
        assert_eq!(error.retry_after_ms, Some(12_000));

        let limited = map_http_error(
            200,
            "{\"error\":{\"message\":\"Bạn đã đạt giới hạn cuộc gọi tối đa (18 yêu cầu/phút)\"}}"
                .as_bytes(),
            None,
        );
        assert_eq!(limited.kind, ProviderErrorKind::RateLimit);
    }

    #[test]
    fn adapter_without_credential_fails_before_network() {
        struct NullSink;
        impl StreamSink for NullSink {
            fn emit(&mut self, _event: ModelStreamEvent) -> Result<SinkOutcome, ProviderError> {
                Ok(SinkOutcome::Continue)
            }
        }
        let adapter = OpenRouterAdapter::new("openrouter-main", None);
        let error = adapter
            .stream(&request(), None, &mut NullSink, &CancelToken::new())
            .unwrap_err();
        assert_eq!(error.kind, ProviderErrorKind::Authentication);
    }

    #[derive(Default)]
    struct CollectSink {
        events: Vec<ModelStreamEvent>,
    }

    impl StreamSink for CollectSink {
        fn emit(&mut self, event: ModelStreamEvent) -> Result<SinkOutcome, ProviderError> {
            self.events.push(event);
            Ok(SinkOutcome::Continue)
        }
    }

    fn request() -> AdapterRequest {
        AdapterRequest {
            request_id: "mreq_1".to_string(),
            provider_instance_id: wind_model::domain::ProviderInstanceId::new("openrouter-main"),
            endpoint: None,
            protocol: wind_model::catalog::ProviderProtocol::OpenRouter,
            model_id: "openrouter/openai/gpt-4o-mini".to_string(),
            provider_model_id: "openai/gpt-4o-mini".to_string(),
            messages: Vec::new(),
            tools: Vec::new(),
            structured_output: None,
            generation: Default::default(),
            provider_options: None,
            timeouts: Default::default(),
            attempt: 1,
        }
    }

    fn parse_delta(delta: Value) -> (Vec<ModelStreamEvent>, bool, bool) {
        let payload = json!({
            "id": "gen_test",
            "choices": [{"index": 0, "delta": delta, "finish_reason": null}]
        })
        .to_string();
        let mut sink = CollectSink::default();
        let mut finish = None;
        let mut usage = Usage::default();
        let mut provider_request_id = None;
        let mut saw_token = false;
        let mut saw_activity = false;
        process_payload(
            &payload,
            &mut finish,
            &mut usage,
            &mut provider_request_id,
            &mut saw_token,
            &mut saw_activity,
            &mut sink,
        )
        .expect("payload parses");
        (sink.events, saw_token, saw_activity)
    }

    fn reasoning_text(events: &[ModelStreamEvent]) -> String {
        events
            .iter()
            .filter_map(|event| match event {
                ModelStreamEvent::ReasoningDelta { text } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn reasoning_content_alias_is_forwarded_and_counts_as_activity() {
        let (events, saw_token, saw_activity) = parse_delta(
            json!({"role": "assistant", "content": "", "reasoning_content": "thinking..."}),
        );
        assert_eq!(reasoning_text(&events), "thinking...");
        assert!(!saw_token, "hidden reasoning is not user-visible output");
        assert!(saw_activity, "reasoning proves the stream is alive");
    }

    #[test]
    fn reasoning_is_not_duplicated_when_details_repeat_it() {
        // OpenRouter sends both `reasoning` and `reasoning_details` with the
        // same text; the canonical stream must carry it exactly once.
        let (events, _, _) = parse_delta(json!({
            "role": "assistant",
            "content": "",
            "reasoning": "step 1",
            "reasoning_details": [{"type": "reasoning.text", "text": "step 1"}]
        }));
        assert_eq!(reasoning_text(&events), "step 1");
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, ModelStreamEvent::ReasoningDelta { .. }))
                .count(),
            1
        );
    }

    #[test]
    fn reasoning_details_is_the_fallback_shape() {
        let (events, _, saw_activity) = parse_delta(json!({
            "role": "assistant",
            "content": "",
            "reasoning_details": [
                {"type": "reasoning.text", "text": "part A"},
                {"type": "reasoning.text", "text": " + B"}
            ]
        }));
        assert_eq!(reasoning_text(&events), "part A + B");
        assert!(saw_activity);
    }

    #[test]
    fn empty_completion_has_no_events_and_no_activity() {
        let (events, saw_token, saw_activity) =
            parse_delta(json!({"role": "assistant", "content": ""}));
        assert!(events.is_empty());
        assert!(!saw_token);
        assert!(!saw_activity);
    }
}
