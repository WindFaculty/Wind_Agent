//! OpenRouter adapter — the G03 MVP live provider (ADR-014, SP-06).
//!
//! Implements the OpenAI-compatible `/chat/completions` streaming protocol:
//! SSE with comment lines, tool-call fragments accumulated by index, usage in
//! the final chunk when `stream_options.include_usage` is set, reasoning
//! deltas kept out of content, and prompt cancellation driven by
//! [`CancelToken`].
//!
//! P05 split: request-body mapping lives in [`crate::providers::openrouter_body`] and
//! payload/error parsing in [`crate::providers::openrouter_parse`].

use crate::providers::normalize::parse_retry_after;
use crate::providers::openrouter_parse::{
    map_http_error, map_transport_error, process_payload, DEFAULT_CONNECT_TIMEOUT_MS,
    DEFAULT_FIRST_TOKEN_TIMEOUT_MS, DEFAULT_IDLE_TIMEOUT_MS, DEFAULT_OVERALL_TIMEOUT_MS,
};
use crate::providers::sse::{SseBuffer, SseEvent};
use std::sync::Arc;
use std::time::Duration;
use tokio::runtime::Builder;
use wind_model::domain::{
    CancelToken, FinishReason, ModelStreamEvent, ProviderError, ProviderErrorKind, Usage,
};
use wind_model::ports::{AdapterRequest, ProviderPort, StreamSink};

const DEFAULT_ENDPOINT: &str = "https://openrouter.ai/api/v1";

/// OpenRouter transport adapter. One instance per provider instance id; the
/// credential is supplied per call and never stored.
#[derive(Clone)]
pub struct OpenRouterAdapter {
    pub(crate) provider_id: String,
    pub(crate) endpoint: String,
    broker: Option<Arc<wind_security::CapabilityBroker>>,
}

/// Downgrade a provider error to "not retryable" unless the domain already
/// vouches for the kind, or the provider demonstrably answered.
///
/// The two questions are separate, and conflating them is what used to make
/// every server-side failure terminal in production:
///
/// * **Did the provider answer?** An `http_status` means it replied with a
///   complete rejection before any completion stream began. A 500/502/503/504
///   is an answer, not a lost response, so the domain's own verdict
///   (`default_retryable`) stands and the router may try another credential.
/// * **Did we get an answer at all?** Without a status the request never came
///   back — a refused connection, a stalled socket, a stream torn down
///   mid-flight. Whether the provider ran the model is unknown, and
///   `docs/architecture/router-contract.md` is explicit that such a result is
///   ambiguous and must not be retried blindly. That stays fail-closed.
fn fail_closed(mut error: ProviderError) -> ProviderError {
    let answered = error.http_status.is_some();
    if !answered
        && !matches!(
            error.kind,
            ProviderErrorKind::RateLimit
                | ProviderErrorKind::Quota
                | ProviderErrorKind::Authentication
                | ProviderErrorKind::Permission
                | ProviderErrorKind::InvalidRequest
                | ProviderErrorKind::ContextOverflow
                | ProviderErrorKind::ContentFiltered
                | ProviderErrorKind::ModelAccessDenied
                | ProviderErrorKind::Cancelled
        )
    {
        error.retryable = false;
    }
    error
}

impl OpenRouterAdapter {
    pub fn new(provider_id: impl Into<String>, endpoint: Option<String>) -> Self {
        Self {
            provider_id: provider_id.into(),
            endpoint: endpoint
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_ENDPOINT.to_string()),
            broker: None,
        }
    }

    pub fn with_broker(mut self, broker: Arc<wind_security::CapabilityBroker>) -> Self {
        self.broker = Some(broker);
        self
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }
}

impl ProviderPort for OpenRouterAdapter {
    fn provider_id(&self) -> &str {
        &self.provider_id
    }

    fn protocol(&self) -> wind_model::catalog::ProviderProtocol {
        wind_model::catalog::ProviderProtocol::OpenRouter
    }

    fn stream(
        &self,
        request: &AdapterRequest,
        credential: Option<&wind_model::domain::CredentialMaterial>,
        sink: &mut dyn StreamSink,
        cancel: &CancelToken,
    ) -> Result<(), ProviderError> {
        use wind_model::domain::ProviderErrorKind;
        let Some(credential) = credential else {
            return Err(ProviderError::new(
                ProviderErrorKind::Authentication,
                "provider credential is not configured",
            ));
        };
        if credential.is_empty() {
            return Err(ProviderError::new(
                ProviderErrorKind::Authentication,
                "provider credential is empty",
            ));
        }

        let broker = self.broker.as_ref().ok_or_else(|| {
            ProviderError::new(
                ProviderErrorKind::ModelAccessDenied,
                "provider network broker is not configured",
            )
        })?;
        let endpoint = request
            .endpoint
            .clone()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| self.endpoint.clone());
        let (capability_request, decision) =
            match broker.network().policy().validate_endpoint(&endpoint) {
                Ok(host) => {
                    let request = wind_security::CapabilityRequest::new(
                        format!("provider:{}", self.provider_id),
                        wind_security::Capability::NetworkProviderRequest,
                        host.clone(),
                        serde_json::json!({
                            "request_id": &request.request_id,
                            "provider_instance_id": &request.provider_instance_id,
                            "endpoint": &endpoint,
                            "attempt": request.attempt,
                        }),
                    )
                    .with_task(request.request_id.clone());
                    let decision = broker.evaluate(&request);
                    (request, decision)
                }
                Err(error) => {
                    let request = wind_security::CapabilityRequest::new(
                        format!("provider:{}", self.provider_id),
                        wind_security::Capability::NetworkProviderRequest,
                        endpoint.clone(),
                        serde_json::json!({
                            "request_id": &request.request_id,
                            "provider_instance_id": &request.provider_instance_id,
                            "endpoint": &endpoint,
                            "attempt": request.attempt,
                        }),
                    )
                    .with_task(request.request_id.clone());
                    let decision = wind_security::CapabilityDecision::deny(
                        wind_security::Capability::NetworkProviderRequest,
                        endpoint.clone(),
                        "deny.network.endpoint",
                        error,
                        wind_security::RiskLevel::High,
                    );
                    (request, decision)
                }
            };
        if !decision.is_allow() {
            let _ = broker.record_external(
                &capability_request,
                "network.provider_request",
                "DENIED",
                &decision,
            );
            return Err(ProviderError::new(
                ProviderErrorKind::ModelAccessDenied,
                decision.reason,
            ));
        }
        broker
            .record_external(
                &capability_request,
                "network.provider_request",
                "AUTHORIZED",
                &decision,
            )
            .map_err(|error| {
                ProviderError::new(
                    ProviderErrorKind::ModelAccessDenied,
                    format!("provider audit authorization failed: {error}"),
                )
            })?;

        sink.emit(ModelStreamEvent::Started {
            request_id: request.request_id.clone(),
            provider: self.provider_id.clone(),
            model_id: request.model_id.clone(),
            attempt: request.attempt,
            at: wind_model::domain::Timestamp::now_utc(),
        })?;

        let runtime = Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| {
                ProviderError::new(
                    wind_model::domain::ProviderErrorKind::ProviderInternal,
                    format!("cannot start provider transport runtime: {error}"),
                )
            })?;

        let broker = Arc::clone(broker);
        let result = runtime
            .block_on(async move {
                let body = Self::build_body(request)?;
                let connect_timeout = Duration::from_millis(
                    request
                        .timeouts
                        .connect_timeout_ms
                        .unwrap_or(DEFAULT_CONNECT_TIMEOUT_MS),
                );
                let client = reqwest::Client::builder()
                    .connect_timeout(connect_timeout)
                    .timeout(Duration::from_millis(
                        request
                            .timeouts
                            .overall_timeout_ms
                            .unwrap_or(DEFAULT_OVERALL_TIMEOUT_MS),
                    ))
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .map_err(|error| {
                        ProviderError::new(
                            wind_model::domain::ProviderErrorKind::ProviderInternal,
                            format!("cannot build HTTP client: {error}"),
                        )
                    })?;
                let url = format!("{}/chat/completions", endpoint.trim_end_matches('/'));
                let send = client
                    .post(&url)
                    .header("Authorization", format!("Bearer {}", credential.expose()))
                    .header("Content-Type", "application/json")
                    .header("User-Agent", "windagent-g03/0.1")
                    .json(&body)
                    .send();
                let response = tokio::select! {
                    _ = wait_for_cancel(cancel) => return Err(ProviderError::cancelled()),
                    result = send => result.map_err(map_transport_error)?,
                };

                let status = response.status();
                if !status.is_success() {
                    // Prefer the provider's bounded retry hint when it sent one.
                    let retry_after = parse_retry_after(
                        response
                            .headers()
                            .get(reqwest::header::RETRY_AFTER)
                            .and_then(|value| value.to_str().ok()),
                    );
                    let bytes = response.bytes().await.unwrap_or_default();
                    return Err(map_http_error(status.as_u16(), &bytes, retry_after));
                }

                // Some compatible providers also return JSON despite asking for
                // SSE. Parse the actual response rather than silently dropping it.
                let buffered = body.get("stream").and_then(serde_json::Value::as_bool)
                    == Some(false)
                    && !response
                        .headers()
                        .get(reqwest::header::CONTENT_TYPE)
                        .and_then(|value| value.to_str().ok())
                        .is_some_and(|value| value.starts_with("text/event-stream"));
                let json_response = response
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|value| value.to_str().ok())
                    .is_some_and(|value| value.starts_with("application/json"));
                if buffered || json_response {
                    return crate::providers::openrouter_buffered::consume(response, sink, cancel)
                        .await;
                }

                let overall = Duration::from_millis(
                    request
                        .timeouts
                        .overall_timeout_ms
                        .unwrap_or(DEFAULT_OVERALL_TIMEOUT_MS),
                );
                let deadline = tokio::time::Instant::now() + overall;
                let first_token_timeout = Duration::from_millis(
                    request
                        .timeouts
                        .first_token_timeout_ms
                        .unwrap_or(DEFAULT_FIRST_TOKEN_TIMEOUT_MS),
                );
                let idle_timeout = Duration::from_millis(
                    request
                        .timeouts
                        .idle_timeout_ms
                        .unwrap_or(DEFAULT_IDLE_TIMEOUT_MS),
                );

                let mut response = response;
                let mut buffer = SseBuffer::new();
                let mut finish: Option<FinishReason> = None;
                let mut usage = Usage::default();
                let mut provider_request_id: Option<String> = None;
                let mut saw_token = false;
                // Any delta (text, reasoning or tool-call fragment) proves the
                // stream is alive. The first-token timeout must not fire while the
                // model is streaming hidden reasoning.
                let mut saw_activity = false;
                let mut done = false;
                let mut saw_any = false;

                loop {
                    if cancel.is_cancelled() {
                        return Err(ProviderError::cancelled());
                    }
                    let now = tokio::time::Instant::now();
                    if now >= deadline {
                        return Err(ProviderError::new(
                            wind_model::domain::ProviderErrorKind::Timeout,
                            "overall model request timeout expired",
                        ));
                    }
                    let wait = if saw_activity {
                        idle_timeout
                    } else {
                        first_token_timeout
                    };
                    let chunk = tokio::select! {
                        _ = wait_for_cancel(cancel) => {
                            return Err(ProviderError::cancelled());
                        }
                        result = tokio::time::timeout(wait, response.chunk()) => result,
                    };

                    let bytes = match chunk {
                        Err(_) => {
                            let kind = if saw_activity {
                                "idle stream timeout"
                            } else {
                                "first-token timeout"
                            };
                            return Err(ProviderError::new(
                                wind_model::domain::ProviderErrorKind::Timeout,
                                kind,
                            ));
                        }
                        Ok(Err(error)) => return Err(map_transport_error(error)),
                        Ok(Ok(None)) => break,
                        Ok(Ok(Some(bytes))) => bytes,
                    };
                    saw_any = true;
                    buffer.push(&String::from_utf8_lossy(&bytes));
                    for event in buffer.drain() {
                        match event {
                            SseEvent::Data(payload) => {
                                process_payload(
                                    &payload,
                                    &mut finish,
                                    &mut usage,
                                    &mut provider_request_id,
                                    &mut saw_token,
                                    &mut saw_activity,
                                    sink,
                                )?;
                            }
                            SseEvent::Done => {
                                done = true;
                            }
                        }
                    }
                    if done {
                        break;
                    }
                }

                // Flush a trailing unterminated line before deciding on EOF.
                for event in buffer.finish() {
                    match event {
                        SseEvent::Data(payload) => process_payload(
                            &payload,
                            &mut finish,
                            &mut usage,
                            &mut provider_request_id,
                            &mut saw_token,
                            &mut saw_activity,
                            sink,
                        )?,
                        SseEvent::Done => done = true,
                    }
                }

                if !done && finish.is_none() {
                    if !saw_any {
                        return Err(ProviderError::new(
                            wind_model::domain::ProviderErrorKind::Connection,
                            "provider returned an empty stream body",
                        ));
                    }
                    return Err(ProviderError::new(
                        wind_model::domain::ProviderErrorKind::StreamInterrupted,
                        "provider stream ended before a completion marker",
                    ));
                }

                let finish = finish
                    .unwrap_or_else(|| FinishReason::Unknown("missing_finish_reason".to_string()));
                sink.emit(ModelStreamEvent::Completed {
                    finish_reason: finish,
                    usage: usage.reconciled(),
                    provider_request_id,
                })?;
                Ok(())
            })
            .map_err(fail_closed);
        let audit_result = if result.is_ok() {
            "SUCCEEDED"
        } else {
            "FAILED"
        };
        if let Err(error) = broker.record_external(
            &capability_request,
            "network.provider_request",
            audit_result,
            &decision,
        ) {
            let mut provider_error = ProviderError::new(
                ProviderErrorKind::ProviderInternal,
                format!("provider audit completion failed: {error}"),
            );
            provider_error.retryable = false;
            return Err(provider_error);
        }
        result
    }
}

pub(crate) async fn wait_for_cancel(cancel: &CancelToken) {
    while !cancel.is_cancelled() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wind_model::catalog::ProviderProtocol;
    use wind_model::domain::{
        CancelToken, ChatMessage, ChatRole, ContentBlock, CredentialMaterial, GenerationOptions,
        ProviderErrorKind, ProviderInstanceId, RequestTimeouts,
    };
    use wind_model::ports::{AdapterRequest, ProviderPort, SinkOutcome, StreamSink};

    struct Sink;

    impl StreamSink for Sink {
        fn emit(&mut self, _event: ModelStreamEvent) -> Result<SinkOutcome, ProviderError> {
            Ok(SinkOutcome::Continue)
        }
    }

    fn request() -> AdapterRequest {
        AdapterRequest {
            request_id: "req-1".to_string(),
            provider_instance_id: ProviderInstanceId::new("openrouter-main"),
            endpoint: Some("https://openrouter.ai/api/v1".to_string()),
            protocol: ProviderProtocol::OpenRouter,
            model_id: "model".to_string(),
            provider_model_id: "model".to_string(),
            messages: vec![ChatMessage {
                role: ChatRole::User,
                blocks: vec![ContentBlock::Text {
                    text: "hello".to_string(),
                }],
            }],
            tools: Vec::new(),
            structured_output: None,
            generation: GenerationOptions::default(),
            provider_options: None,
            timeouts: RequestTimeouts::default(),
            attempt: 1,
        }
    }

    #[test]
    fn ambiguous_transport_error_is_not_retryable_but_rate_limit_is() {
        let transport = ProviderError::new(ProviderErrorKind::Connection, "connection lost");
        assert!(!fail_closed(transport).retryable);
        let rate_limit = ProviderError::new(ProviderErrorKind::RateLimit, "rate limited");
        assert!(fail_closed(rate_limit).retryable);
    }

    #[test]
    fn live_transport_fails_closed_without_a_broker() {
        let adapter = OpenRouterAdapter::new("openrouter-main", None);
        let error = adapter
            .stream(
                &request(),
                Some(&CredentialMaterial::new("test-key")),
                &mut Sink,
                &CancelToken::new(),
            )
            .expect_err("missing broker must deny the request");
        assert_eq!(error.kind, ProviderErrorKind::ModelAccessDenied);
    }

    #[test]
    fn denied_provider_endpoint_is_audited_before_transport() {
        let root = tempfile::tempdir().unwrap();
        let broker = std::sync::Arc::new(wind_security::CapabilityBroker::permissive(root.path()));
        let adapter = OpenRouterAdapter::new("openrouter-main", None).with_broker(broker.clone());
        let mut denied = request();
        denied.endpoint = Some("https://evil.example/api/v1".to_string());
        let error = adapter
            .stream(
                &denied,
                Some(&CredentialMaterial::new("test-key")),
                &mut Sink,
                &CancelToken::new(),
            )
            .expect_err("denied endpoint must not reach transport");
        assert_eq!(error.kind, ProviderErrorKind::ModelAccessDenied);
        assert!(broker.audit_snapshot().iter().any(|entry| entry.capability
            == "network.provider_request"
            && entry.result == "DENIED"));
    }

    #[test]
    fn test_openrouter_endpoint_url_parsing_catches_userinfo_forgery() {
        let policy = wind_security::NetworkPolicy::default_providers();

        // Standard allowed HTTPS endpoint
        assert_eq!(
            policy
                .validate_endpoint("https://openrouter.ai/api/v1")
                .unwrap(),
            "openrouter.ai"
        );

        // Forged URL with userinfo attacking naive split is caught
        let forged_res = policy.validate_endpoint("https://openrouter.ai:443@evil.example/api/v1");
        assert!(forged_res.is_err());
        assert!(forged_res.unwrap_err().contains("evil.example"));

        // Cleartext HTTP endpoint is rejected to protect credentials
        let cleartext_res = policy.validate_endpoint("http://openrouter.ai/api/v1");
        assert!(cleartext_res.is_err());
        assert!(cleartext_res.unwrap_err().contains("must use HTTPS"));
    }
}
