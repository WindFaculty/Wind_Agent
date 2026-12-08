use std::time::Duration;

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::error::ChatError;
use crate::sse::SseParser;

#[derive(Debug, Clone, Serialize)]
pub struct ChatRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

impl ChatMessage {
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".into(),
            content: content.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ChatEvent {
    TextDelta(String),
    ToolCallDelta {
        index: u32,
        id: Option<String>,
        name: Option<String>,
        arguments_delta: String,
    },
    Usage(Usage),
    Finish {
        reason: String,
    },
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
pub struct Usage {
    #[serde(default)]
    pub prompt_tokens: u64,
    #[serde(default)]
    pub completion_tokens: u64,
    #[serde(default)]
    pub total_tokens: u64,
}

/// Minimal OpenAI-compatible Chat Completions client. No retry logic at all,
/// so a request is never retried after the first byte (or before it).
pub struct ChatClient {
    http: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
    idle_timeout: Duration,
}

impl ChatClient {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            http: reqwest::Client::new(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key: None,
            idle_timeout: Duration::from_secs(60),
        }
    }

    pub fn with_api_key(mut self, key: impl Into<String>) -> Self {
        self.api_key = Some(key.into());
        self
    }

    /// Maximum silence while waiting for the response or the next chunk.
    pub fn with_idle_timeout(mut self, timeout: Duration) -> Self {
        self.idle_timeout = timeout;
        self
    }

    pub async fn stream<F>(
        &self,
        request: &ChatRequest,
        cancel: CancellationToken,
        mut on_event: F,
    ) -> Result<(), ChatError>
    where
        F: FnMut(ChatEvent) + Send,
    {
        let url = format!("{}/chat/completions", self.base_url);
        let body = serde_json::json!({
            "model": request.model,
            "messages": request.messages,
            "stream": true,
        });
        let mut builder = self.http.post(&url).json(&body);
        if let Some(key) = &self.api_key {
            builder = builder.bearer_auth(key);
        }

        let response = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(ChatError::Cancelled),
            result = tokio::time::timeout(self.idle_timeout, builder.send()) => match result {
                Ok(Ok(response)) => response,
                Ok(Err(e)) => return Err(ChatError::Transport(e)),
                Err(_) => return Err(ChatError::Timeout),
            },
        };

        let status = response.status();
        if !status.is_success() {
            let headers = response.headers().clone();
            let body = tokio::time::timeout(self.idle_timeout, response.text())
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
            return Err(ChatError::from_response(status.as_u16(), &headers, &body));
        }

        let mut chunks = response.bytes_stream();
        let mut parser = SseParser::new();
        let mut events = Vec::new();
        loop {
            let chunk = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(ChatError::Cancelled),
                result = tokio::time::timeout(self.idle_timeout, chunks.next()) => match result {
                    Err(_) => return Err(ChatError::Timeout),
                    Ok(None) => break,
                    Ok(Some(Err(e))) => return Err(ChatError::Transport(e)),
                    Ok(Some(Ok(bytes))) => bytes,
                },
            };
            parser.feed(&chunk, &mut events)?;
            for data in events.drain(..) {
                if dispatch(&data, &mut on_event)? {
                    return Ok(());
                }
            }
        }
        // Be lenient with providers that close the stream without `[DONE]`.
        parser.finish(&mut events)?;
        for data in events.drain(..) {
            if dispatch(&data, &mut on_event)? {
                return Ok(());
            }
        }
        Ok(())
    }
}

/// Returns `true` when the event was `[DONE]`.
fn dispatch<F: FnMut(ChatEvent)>(data: &str, on_event: &mut F) -> Result<bool, ChatError> {
    if data.trim() == "[DONE]" {
        return Ok(true);
    }
    let value: serde_json::Value = serde_json::from_str(data)
        .map_err(|e| ChatError::Protocol(format!("invalid JSON chunk: {e}")))?;

    if let Some(choices) = value.get("choices").and_then(|c| c.as_array()) {
        for choice in choices {
            let delta = choice.get("delta");
            if let Some(content) = delta
                .and_then(|d| d.get("content"))
                .and_then(|c| c.as_str())
                && !content.is_empty()
            {
                on_event(ChatEvent::TextDelta(content.to_string()));
            }
            if let Some(tool_calls) = delta
                .and_then(|d| d.get("tool_calls"))
                .and_then(|t| t.as_array())
            {
                for call in tool_calls {
                    let function = call.get("function");
                    on_event(ChatEvent::ToolCallDelta {
                        index: call.get("index").and_then(|i| i.as_u64()).unwrap_or(0) as u32,
                        id: call.get("id").and_then(|i| i.as_str()).map(str::to_string),
                        name: function
                            .and_then(|f| f.get("name"))
                            .and_then(|n| n.as_str())
                            .map(str::to_string),
                        arguments_delta: function
                            .and_then(|f| f.get("arguments"))
                            .and_then(|a| a.as_str())
                            .unwrap_or_default()
                            .to_string(),
                    });
                }
            }
            if let Some(reason) = choice.get("finish_reason").and_then(|r| r.as_str()) {
                on_event(ChatEvent::Finish {
                    reason: reason.to_string(),
                });
            }
        }
    }

    if let Some(usage) = value.get("usage").filter(|u| !u.is_null()) {
        let usage: Usage = serde_json::from_value(usage.clone())
            .map_err(|e| ChatError::Protocol(format!("invalid usage: {e}")))?;
        on_event(ChatEvent::Usage(usage));
    }
    Ok(false)
}
