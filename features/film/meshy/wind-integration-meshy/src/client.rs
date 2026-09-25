//! Meshy API v2 wire shapes: key handling, create body, response parsing and
//! HTTP status mapping.
//!
//! This module is deliberately free of any HTTP client so the live transport
//! (an adapter) and the fixtures share exactly one parser. The API key has no
//! `Serialize` implementation and a redacting `Debug`, so it cannot leak into
//! a manifest, a receipt or a log.

use std::fmt;

use serde_json::Value;

use crate::error::MeshyError;
use crate::request::{MeshyRequest, MESHY_API_VERSION, MESHY_MODEL_VERSION};
use crate::transport::{RemoteTaskState, TaskStatus};

/// Default Meshy API base.
pub const DEFAULT_MESHY_ENDPOINT: &str = "https://api.meshy.ai";

/// Environment variable that carries the Meshy key.
pub const MESHY_API_KEY_ENV: &str = "MESHY_API_KEY";

/// A Meshy API key. Never serialized; `Debug` is redacted.
#[derive(Clone, PartialEq, Eq)]
pub struct MeshyApiKey(String);

impl MeshyApiKey {
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    /// Load the key from `MESHY_API_KEY`, if present and non-empty.
    pub fn from_env() -> Option<Self> {
        std::env::var(MESHY_API_KEY_ENV)
            .ok()
            .filter(|value| !value.trim().is_empty())
            .map(Self)
    }

    /// Borrow the secret for an `Authorization` header. Callers must never log
    /// the result.
    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.trim().is_empty()
    }
}

impl fmt::Debug for MeshyApiKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("MeshyApiKey(***)")
    }
}

/// `POST /v2/text-to-3d` request body.
pub fn submit_body(request: &MeshyRequest) -> Value {
    serde_json::json!({
        "mode": request.mode.as_api_str(),
        "prompt": &request.prompt,
        "art_style": &request.art_style,
        "topology": &request.topology,
        "ai_model": &request.ai_model,
    })
}

/// Path for the create endpoint.
pub fn submit_path() -> String {
    format!("/{MESHY_API_VERSION}/text-to-3d")
}

/// Path for the status endpoint.
pub fn status_path(task_id: &str) -> String {
    format!("/{MESHY_API_VERSION}/text-to-3d/{task_id}")
}

/// Parse the create response (`{"result": "<task_id>"}` or `{"id": ...}`).
pub fn parse_submit_response(bytes: &[u8]) -> Result<String, MeshyError> {
    let value: Value =
        serde_json::from_slice(bytes).map_err(|error| MeshyError::InvalidResponse {
            message: format!("create response is not JSON: {error}"),
        })?;
    value
        .get("result")
        .or_else(|| value.get("id"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| MeshyError::InvalidResponse {
            message: "create response is missing result/task id".to_string(),
        })
}

/// Parse `GET /v2/text-to-3d/{task_id}`.
pub fn parse_task_status(bytes: &[u8]) -> Result<TaskStatus, MeshyError> {
    let value: Value =
        serde_json::from_slice(bytes).map_err(|error| MeshyError::InvalidResponse {
            message: format!("status response is not JSON: {error}"),
        })?;

    let task_id = value
        .get("id")
        .or_else(|| value.get("result"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let status = value
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("IN_PROGRESS");
    let state = match status.to_ascii_uppercase().as_str() {
        "SUCCEEDED" | "SUCCESS" | "COMPLETED" => RemoteTaskState::Succeeded,
        "FAILED" | "CANCELED" | "CANCELLED" | "EXPIRED" => RemoteTaskState::Failed,
        _ => RemoteTaskState::InProgress,
    };
    let progress = value
        .get("progress")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(100) as u8;
    let model_urls = value
        .get("model_urls")
        .map(collect_strings)
        .unwrap_or_default();
    let texture_urls = value
        .get("texture_urls")
        .map(collect_strings)
        .unwrap_or_default();
    let thumbnail_url = value
        .get("thumbnail_url")
        .and_then(Value::as_str)
        .map(str::to_string);
    let credits_charged = value
        .get("consumed_credits")
        .or_else(|| value.get("credits_charged"))
        .and_then(Value::as_u64)
        .map(|credits| credits as u32);
    let failure_reason = value
        .get("task_error")
        .and_then(|error| error.get("message"))
        .or_else(|| value.get("error"))
        .and_then(Value::as_str)
        .map(crate::manifest::redact_secrets);
    let model_version = value
        .get("ai_model")
        .and_then(Value::as_str)
        .unwrap_or(MESHY_MODEL_VERSION)
        .to_string();

    Ok(TaskStatus {
        task_id,
        state,
        progress,
        model_urls,
        texture_urls,
        thumbnail_url,
        credits_charged,
        model_version,
        api_version: MESHY_API_VERSION.to_string(),
        failure_reason,
    })
}

/// Map a non-success HTTP response to a typed error, extracting a redacted
/// provider message when one is present.
pub fn parse_http_error(status: u16, bytes: &[u8], retry_after: Option<u64>) -> MeshyError {
    let message = provider_message(bytes);
    MeshyError::from_http_status(status, message, retry_after)
}

fn provider_message(bytes: &[u8]) -> String {
    if let Ok(value) = serde_json::from_slice::<Value>(bytes) {
        for key in ["message", "error", "detail"] {
            if let Some(text) = value.get(key).and_then(Value::as_str) {
                return crate::manifest::redact_secrets(text);
            }
        }
    }
    let text = String::from_utf8_lossy(bytes);
    crate::manifest::redact_secrets(text.trim())
}

fn collect_strings(value: &Value) -> Vec<String> {
    match value {
        Value::String(text) => vec![text.clone()],
        Value::Array(items) => items.iter().flat_map(collect_strings).collect(),
        Value::Object(map) => map.values().flat_map(collect_strings).collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::AssetBrief;

    #[test]
    fn api_key_debug_never_reveals_secret() {
        let key = MeshyApiKey::new("msy_super_secret_value");
        assert_eq!(format!("{key:?}"), "MeshyApiKey(***)");
        assert!(!format!("{key:?}").contains("secret"));
    }

    #[test]
    fn parses_succeeded_status() {
        let body = serde_json::json!({
            "id": "task_1",
            "status": "SUCCEEDED",
            "progress": 100,
            "model_urls": {"glb": "https://cdn/m.glb"},
            "texture_urls": [{"base_color": "https://cdn/tex.png"}],
            "thumbnail_url": "https://cdn/t.png",
            "consumed_credits": 20,
            "ai_model": "meshy-4"
        });
        let status = parse_task_status(body.to_string().as_bytes()).unwrap();
        assert_eq!(status.state, RemoteTaskState::Succeeded);
        assert_eq!(status.model_urls, vec!["https://cdn/m.glb"]);
        assert_eq!(status.texture_urls, vec!["https://cdn/tex.png"]);
        assert_eq!(status.credits_charged, Some(20));
        assert_eq!(status.download_urls().len(), 3);
    }

    #[test]
    fn parses_submit_and_maps_errors() {
        let brief = AssetBrief::new("a cat", "realistic", "triangle");
        let body = submit_body(&brief.to_request());
        assert_eq!(body["ai_model"], "meshy-4");
        assert_eq!(
            parse_submit_response(br#"{"result":"task_x"}"#).unwrap(),
            "task_x"
        );
        assert!(matches!(
            parse_http_error(402, br#"{"message":"insufficient credits"}"#, None),
            MeshyError::InsufficientCredits
        ));
    }
}
