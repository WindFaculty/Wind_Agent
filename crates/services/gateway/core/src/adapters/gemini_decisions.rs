//! Google Gemini Decisions API (`POST /v1beta/decisions`) adapter.
//!
//! Decisions models (`gemini-decision-1`, `gemini-decision-2`, ...) are
//! primarily called through [`crate::decision::HttpDecisionClient`] for
//! Auto Model routing and Browser decision steps. When invoked directly via
//! `ModelGateway::stream`, this adapter accepts a structured Decisions JSON
//! payload (`{"input": "...", "questions": {...}}`, or `"state"` alias) and
//! returns the pretty-printed JSON answer object.

use std::time::Duration;

use reqwest::Client;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;
use windagent_gateway_api::Protocol;
use zeroize::Zeroizing;

use crate::error::{GatewayError, from_reqwest};
use crate::providers::Provider;
use crate::types::{FinishReason, ModelEvent, ModelRequest, Part, Role};

use super::send;

const UNSTRUCTURED_PROMPT_VI: &str = "Model Gemini Decisions chỉ nhận yêu cầu phân loại/chấm điểm dạng JSON có trường \"questions\" (ví dụ {\"input\": \"...\", \"questions\": {...}}), hoặc chọn làm bộ phân loại trong mục Tự động chọn model / Trình duyệt.";

#[allow(clippy::too_many_arguments)]
pub(crate) async fn stream(
    client: &Client,
    provider: &Provider,
    request: &ModelRequest,
    key: Zeroizing<String>,
    opencode_session: Option<&str>,
    idle: Duration,
    cancel: &CancellationToken,
    emit: &mut (dyn FnMut(ModelEvent) + Send),
) -> Result<(), GatewayError> {
    let body = build_decisions_body(request)?;
    let url = provider.gemini_decisions_url();
    let builder = provider.apply_inference_headers(
        client.post(url).json(&body),
        Protocol::GeminiDecisions,
        key.as_str(),
        opencode_session,
    );
    drop(key);

    let response = send(builder, tokio::time::Instant::now() + idle, idle, cancel).await?;
    let raw = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(GatewayError::Cancelled),
        result = tokio::time::timeout(idle, response.text()) => match result {
            Err(_) => return Err(GatewayError::Timeout),
            Ok(Err(error)) => return Err(from_reqwest(&error)),
            Ok(Ok(text)) => text,
        },
    };
    let parsed: Value = serde_json::from_str(&raw).map_err(|error| {
        GatewayError::Network(format!(
            "invalid Gemini Decisions response payload: {error}"
        ))
    })?;
    let formatted = serde_json::to_string_pretty(&parsed).unwrap_or(raw);

    emit(ModelEvent::Started {
        provider_request_id: None,
        model_actual: Some(request.model.model_id.as_str().to_string()),
    });
    emit(ModelEvent::TextDelta(formatted));
    emit(ModelEvent::Finish {
        reason: FinishReason::Stop,
    });
    Ok(())
}

/// Parses a structured Decisions JSON payload from the latest user message.
#[doc(hidden)]
pub fn build_decisions_body(request: &ModelRequest) -> Result<Value, GatewayError> {
    let prompt = request
        .messages
        .iter()
        .rev()
        .find(|message| message.role == Role::User)
        .map(|message| {
            message
                .parts
                .iter()
                .filter_map(|part| match part {
                    Part::Text(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();

    let Ok(Value::Object(mut map)) = serde_json::from_str::<Value>(prompt.trim()) else {
        return Err(GatewayError::Client {
            status: 400,
            body: UNSTRUCTURED_PROMPT_VI.to_string(),
        });
    };

    if !map.get("questions").is_some_and(Value::is_object) {
        return Err(GatewayError::Client {
            status: 400,
            body: UNSTRUCTURED_PROMPT_VI.to_string(),
        });
    }

    if !map.contains_key("input")
        && let Some(state) = map.remove("state")
    {
        map.insert("input".into(), state);
    }
    if !map.contains_key("input") {
        let mut fallback = Map::new();
        fallback.insert("text".into(), json!(request.system));
        map.insert("input".into(), Value::Object(fallback));
    }
    map.insert("model".into(), json!(request.model.model_id.as_str()));
    Ok(Value::Object(map))
}
