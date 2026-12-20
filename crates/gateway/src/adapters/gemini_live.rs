//! Google Gemini Live API (`BidiGenerateContent` over WebSocket) adapter.
//!
//! Connects to `wss://.../ws/google.ai.generativelanguage.{ver}.GenerativeService.BidiGenerateContent`
//! with the API key in the HTTP upgrade handshake header (`x-goog-api-key`),
//! sends the initial `setup` frame, awaits `setupComplete`, submits
//! `clientContent`, and streams `serverContent` / `toolCall` / `usageMetadata`
//! frames into canonical [`ModelEvent`]s.

use std::time::Duration;

use async_tungstenite::tungstenite::client::IntoClientRequest;
use async_tungstenite::tungstenite::http::header::{AUTHORIZATION, HeaderName, HeaderValue};
use async_tungstenite::tungstenite::{Error as WsError, Message as WsMessage};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;
use windagent_protocol::v3::{AuthKind, Protocol};
use zeroize::Zeroizing;

use crate::error::GatewayError;
use crate::providers::{Provider, is_secure_base_url};
use crate::types::{FinishReason, ModelEvent, ModelRequest};

use super::gemini_generate_content::{encode_contents, encode_tools, parse_usage};
use super::{Flow, provider_error};

#[allow(clippy::too_many_arguments)]
pub(crate) async fn stream(
    provider: &Provider,
    request: &ModelRequest,
    key: Zeroizing<String>,
    idle: Duration,
    cancel: &CancellationToken,
    emit: &mut (dyn FnMut(ModelEvent) + Send),
) -> Result<(), GatewayError> {
    if !is_secure_base_url(&provider.base_url) {
        return Err(GatewayError::Network(format!(
            "provider {} has an insecure base URL",
            provider.id
        )));
    }
    let ws_url = provider.gemini_live_ws_url();
    let mut ws_req = ws_url
        .into_client_request()
        .map_err(|error| GatewayError::Network(format!("invalid Gemini Live URL: {error}")))?;
    if !key.is_empty() {
        let headers = ws_req.headers_mut();
        match provider.auth_for(Protocol::GeminiLive) {
            AuthKind::XGoogApiKey => {
                let value = HeaderValue::from_str(key.as_str()).map_err(|_| GatewayError::Auth)?;
                headers.insert(HeaderName::from_static("x-goog-api-key"), value);
            }
            AuthKind::Bearer => {
                let value = HeaderValue::from_str(&format!("Bearer {}", key.as_str()))
                    .map_err(|_| GatewayError::Auth)?;
                headers.insert(AUTHORIZATION, value);
            }
            AuthKind::XApiKey => {
                let value = HeaderValue::from_str(key.as_str()).map_err(|_| GatewayError::Auth)?;
                headers.insert(HeaderName::from_static("x-api-key"), value);
            }
            AuthKind::None => {}
        }
    }
    drop(key);

    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let (mut socket, _response) = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(GatewayError::Cancelled),
        result = tokio::time::timeout(idle, async_tungstenite::tokio::connect_async(ws_req)) => match result {
            Err(_) => return Err(GatewayError::Timeout),
            Ok(Err(error)) => return Err(map_ws_error(error)),
            Ok(Ok(pair)) => pair,
        },
    };

    // Step 1: Send initial `setup` frame.
    let setup = setup_message(request);
    send_json(&mut socket, &setup, idle, cancel).await?;

    // Step 2: Await `setupComplete` before sending `clientContent`.
    let mut state = LiveState::default();
    loop {
        let Some(frame) = recv_json(&mut socket, idle, cancel).await? else {
            return Err(GatewayError::Network(
                "Gemini Live WebSocket closed before setupComplete".into(),
            ));
        };
        if let Some(error) = frame.get("error").filter(|error| !error.is_null()) {
            return Err(provider_error(error));
        }
        if frame.get("setupComplete").is_some() {
            break;
        }
    }

    emit(ModelEvent::Started {
        provider_request_id: None,
        model_actual: Some(request.model.model_id.as_str().to_string()),
    });
    state.started = true;

    // Step 3: Send `clientContent` with conversation turns and `turnComplete: true`.
    let client_content = client_content_message(request);
    send_json(&mut socket, &client_content, idle, cancel).await?;

    // Step 4: Stream `serverContent`, `toolCall`, and `usageMetadata` frames.
    while let Some(frame) = recv_json(&mut socket, idle, cancel).await? {
        if matches!(state.dispatch(&frame, &mut *emit)?, Flow::Done) {
            break;
        }
    }

    if !state.finish_emitted {
        emit(ModelEvent::Finish {
            reason: if state.saw_tool_calls {
                FinishReason::ToolCalls
            } else {
                FinishReason::Stop
            },
        });
    }
    let _ = tokio::time::timeout(Duration::from_secs(1), socket.close(None)).await;
    Ok(())
}

/// Builds the initial Gemini Live API `setup` JSON message.
#[doc(hidden)]
pub fn setup_message(request: &ModelRequest) -> Value {
    let raw_model = request.model.model_id.as_str().trim();
    let model = if raw_model.starts_with("models/") {
        raw_model.to_string()
    } else {
        format!("models/{raw_model}")
    };

    let mut generation = Map::new();
    generation.insert("responseModalities".into(), json!(["TEXT"]));
    if let Some(max_tokens) = request.max_output_tokens {
        generation.insert("maxOutputTokens".into(), json!(max_tokens));
    }
    if let Some(temperature) = request.temperature {
        generation.insert("temperature".into(), json!(temperature));
    }
    if !request.stop.is_empty() {
        generation.insert(
            "stopSequences".into(),
            json!(&request.stop[..request.stop.len().min(5)]),
        );
    }
    if request.reasoning_effort.is_some() {
        generation.insert("thinkingConfig".into(), json!({ "includeThoughts": true }));
    }

    let mut setup = Map::new();
    setup.insert("model".into(), json!(model));
    setup.insert("generationConfig".into(), Value::Object(generation));
    if !request.system.is_empty() {
        setup.insert(
            "systemInstruction".into(),
            json!({ "parts": [{ "text": request.system }] }),
        );
    }
    if !request.tools.is_empty() {
        setup.insert("tools".into(), encode_tools(&request.tools));
    }

    json!({ "setup": Value::Object(setup) })
}

/// Builds the Gemini Live API `clientContent` JSON message.
#[doc(hidden)]
pub fn client_content_message(request: &ModelRequest) -> Value {
    let turns = encode_contents(&request.messages);
    json!({
        "clientContent": {
            "turns": turns,
            "turnComplete": true,
        }
    })
}

async fn send_json<S>(
    socket: &mut S,
    payload: &Value,
    idle: Duration,
    cancel: &CancellationToken,
) -> Result<(), GatewayError>
where
    S: futures_util::Sink<WsMessage, Error = WsError> + Unpin,
{
    let text = serde_json::to_string(payload)
        .map_err(|error| GatewayError::Network(format!("cannot encode Live frame: {error}")))?;
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(GatewayError::Cancelled),
        result = tokio::time::timeout(idle, socket.send(WsMessage::Text(text.into()))) => match result {
            Err(_) => Err(GatewayError::Timeout),
            Ok(Err(error)) => Err(map_ws_error(error)),
            Ok(Ok(())) => Ok(()),
        },
    }
}

async fn recv_json<S>(
    socket: &mut S,
    idle: Duration,
    cancel: &CancellationToken,
) -> Result<Option<Value>, GatewayError>
where
    S: futures_util::Stream<Item = Result<WsMessage, WsError>>
        + futures_util::Sink<WsMessage, Error = WsError>
        + Unpin,
{
    loop {
        let next = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(GatewayError::Cancelled),
            result = tokio::time::timeout(idle, socket.next()) => match result {
                Err(_) => return Err(GatewayError::Timeout),
                Ok(None) => return Ok(None),
                Ok(Some(Err(error))) => return Err(map_ws_error(error)),
                Ok(Some(Ok(message))) => message,
            },
        };
        match next {
            WsMessage::Text(text) => {
                let value: Value = serde_json::from_str(text.as_str()).map_err(|error| {
                    GatewayError::Network(format!("invalid Gemini Live JSON frame: {error}"))
                })?;
                return Ok(Some(value));
            }
            WsMessage::Binary(bytes) => {
                let value: Value = serde_json::from_slice(&bytes).map_err(|error| {
                    GatewayError::Network(format!("invalid Gemini Live binary JSON frame: {error}"))
                })?;
                return Ok(Some(value));
            }
            WsMessage::Ping(payload) => {
                let _ = tokio::time::timeout(idle, socket.send(WsMessage::Pong(payload))).await;
            }
            WsMessage::Pong(_) | WsMessage::Frame(_) => {}
            WsMessage::Close(frame) => {
                if let Some(frame) = frame {
                    let code = u16::from(frame.code);
                    if code != 1000 && code != 1001 {
                        let reason = frame.reason.to_string();
                        return Err(map_close_error(code, &reason));
                    }
                }
                return Ok(None);
            }
        }
    }
}

fn map_ws_error(error: WsError) -> GatewayError {
    match error {
        WsError::Http(response) => {
            let status = response.status().as_u16();
            let body = response
                .body()
                .as_deref()
                .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
                .unwrap_or_default();
            let headers = reqwest::header::HeaderMap::new();
            GatewayError::from_response(status, &headers, &body)
        }
        other => GatewayError::Network(other.to_string()),
    }
}

fn map_close_error(code: u16, reason: &str) -> GatewayError {
    let lower = reason.to_ascii_lowercase();
    if lower.contains("api key")
        || lower.contains("unauthorized")
        || lower.contains("permission")
        || lower.contains("unauthenticated")
    {
        return GatewayError::Auth;
    }
    if code == 1008 {
        let (clean, _) = windagent_protocol::redaction::redact_secrets(reason);
        return GatewayError::Client {
            status: 400,
            body: clean,
        };
    }
    if code == 1011 || code == 1013 {
        return GatewayError::Server { status: 503 };
    }
    GatewayError::Network(format!("Gemini Live WebSocket closed ({code}): {reason}"))
}

#[doc(hidden)]
#[derive(Default)]
pub struct LiveState {
    started: bool,
    pub finish_emitted: bool,
    pub saw_tool_calls: bool,
    next_tool_index: u32,
}

impl LiveState {
    pub fn dispatch(
        &mut self,
        value: &Value,
        emit: &mut (dyn FnMut(ModelEvent) + Send),
    ) -> Result<Flow, GatewayError> {
        if let Some(error) = value.get("error").filter(|error| !error.is_null()) {
            return Err(provider_error(error));
        }

        if let Some(usage) = parse_usage(value.get("usageMetadata")) {
            emit(ModelEvent::Usage(usage));
        }

        if let Some(tool_call) = value.get("toolCall").and_then(Value::as_object)
            && let Some(calls) = tool_call.get("functionCalls").and_then(Value::as_array)
        {
            for call in calls {
                self.emit_function_call(call, emit);
            }
            if self.saw_tool_calls && !self.finish_emitted {
                emit(ModelEvent::Finish {
                    reason: FinishReason::ToolCalls,
                });
                self.finish_emitted = true;
                return Ok(Flow::Done);
            }
        }

        if let Some(server) = value.get("serverContent").and_then(Value::as_object) {
            if let Some(parts) = server
                .get("modelTurn")
                .and_then(|turn| turn.get("parts"))
                .and_then(Value::as_array)
            {
                for part in parts {
                    let is_thought = part.get("thought").and_then(Value::as_bool) == Some(true);
                    if let Some(text) = part.get("text").and_then(Value::as_str)
                        && !text.is_empty()
                    {
                        if is_thought {
                            let signature = part
                                .get("thoughtSignature")
                                .and_then(Value::as_str)
                                .map(str::to_string);
                            emit(ModelEvent::ReasoningDelta {
                                text: text.to_string(),
                                signature,
                            });
                        } else {
                            emit(ModelEvent::TextDelta(text.to_string()));
                        }
                    }
                    if let Some(call) = part.get("functionCall") {
                        self.emit_function_call(call, emit);
                    }
                }
            }

            let turn_complete = server
                .get("turnComplete")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let generation_complete = server
                .get("generationComplete")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if (turn_complete || generation_complete) && !self.finish_emitted {
                emit(ModelEvent::Finish {
                    reason: if self.saw_tool_calls {
                        FinishReason::ToolCalls
                    } else {
                        FinishReason::Stop
                    },
                });
                self.finish_emitted = true;
                return Ok(Flow::Done);
            }
        }

        Ok(Flow::Continue)
    }

    fn emit_function_call(&mut self, call: &Value, emit: &mut (dyn FnMut(ModelEvent) + Send)) {
        let Some(map) = call.as_object() else {
            return;
        };
        let name = map
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let args = map
            .get("args")
            .map(Value::to_string)
            .unwrap_or_else(|| "{}".to_string());
        let index = self.next_tool_index;
        self.next_tool_index = self.next_tool_index.saturating_add(1);
        let id = map
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("gemini-live-call-{index}"));
        self.saw_tool_calls = true;
        emit(ModelEvent::ToolCallStart { index, id, name });
        emit(ModelEvent::ToolCallArgsDelta { index, delta: args });
    }
}
