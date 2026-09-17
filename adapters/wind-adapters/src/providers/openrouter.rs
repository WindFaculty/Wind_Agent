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
use std::time::Duration;
use tokio::runtime::Builder;
use wind_model::domain::{CancelToken, FinishReason, ModelStreamEvent, ProviderError, Usage};
use wind_model::ports::{AdapterRequest, ProviderPort, StreamSink};

const DEFAULT_ENDPOINT: &str = "https://openrouter.ai/api/v1";

/// OpenRouter transport adapter. One instance per provider instance id; the
/// credential is supplied per call and never stored.
#[derive(Debug, Clone)]
pub struct OpenRouterAdapter {
    pub(crate) provider_id: String,
    pub(crate) endpoint: String,
}

impl OpenRouterAdapter {
    pub fn new(provider_id: impl Into<String>, endpoint: Option<String>) -> Self {
        Self {
            provider_id: provider_id.into(),
            endpoint: endpoint
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_ENDPOINT.to_string()),
        }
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

        let endpoint = self.endpoint.clone();
        runtime.block_on(async move {
            let body = Self::build_body(request)?;
            let connect_timeout = Duration::from_millis(
                request
                    .timeouts
                    .connect_timeout_ms
                    .unwrap_or(DEFAULT_CONNECT_TIMEOUT_MS),
            );
            let client = reqwest::Client::builder()
                .connect_timeout(connect_timeout)
                .build()
                .map_err(|error| {
                    ProviderError::new(
                        wind_model::domain::ProviderErrorKind::ProviderInternal,
                        format!("cannot build HTTP client: {error}"),
                    )
                })?;
            let url = format!("{}/chat/completions", endpoint.trim_end_matches('/'));
            let response = client
                .post(&url)
                .header("Authorization", format!("Bearer {}", credential.expose()))
                .header("Content-Type", "application/json")
                .header("User-Agent", "windagent-g03/0.1")
                .json(&body)
                .send()
                .await
                .map_err(map_transport_error)?;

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
    }
}

pub(crate) async fn wait_for_cancel(cancel: &CancelToken) {
    while !cancel.is_cancelled() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
