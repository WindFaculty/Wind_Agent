//! OpenRouter request-body mapping (split from `openrouter.rs` at P05).
//!
//! The body builder is provider-specific; the canonical request was already
//! schema validated by the model core.

use crate::providers::openrouter::OpenRouterAdapter;
use serde_json::{json, Map, Value};
use wind_model::domain::ProviderError;
use wind_model::ports::AdapterRequest;

impl OpenRouterAdapter {
    /// Build the provider request body. Provider options were already schema
    /// validated; they are merged as top-level OpenRouter fields.
    pub fn build_body(request: &AdapterRequest) -> Result<Value, ProviderError> {
        let mut body = Map::new();
        body.insert(
            "model".to_string(),
            Value::String(request.provider_model_id.clone()),
        );
        body.insert("stream".to_string(), Value::Bool(true));
        body.insert("stream_options".to_string(), json!({"include_usage": true}));
        // Ask OpenRouter for cost accounting alongside token usage; the final
        // SSE chunk then carries `usage.cost`, which maps to `Usage.cost_usd`.
        body.insert("usage".to_string(), json!({"include": true}));
        body.insert(
            "messages".to_string(),
            Value::Array(map_messages(&request.messages)),
        );

        if !request.tools.is_empty() {
            body.insert(
                "tools".to_string(),
                Value::Array(
                    request
                        .tools
                        .iter()
                        .map(|tool| {
                            json!({
                                "type": "function",
                                "function": {
                                    "name": tool.name,
                                    "description": tool.description,
                                    "parameters": tool.parameters,
                                }
                            })
                        })
                        .collect(),
                ),
            );
            body.insert("tool_choice".to_string(), Value::String("auto".to_string()));
        }

        if let Some(spec) = &request.structured_output {
            let name = spec
                .name
                .clone()
                .unwrap_or_else(|| "structured_output".to_string());
            body.insert(
                "response_format".to_string(),
                json!({
                    "type": "json_schema",
                    "json_schema": {
                        "name": name,
                        "schema": spec.schema,
                        "strict": spec.strict,
                    }
                }),
            );
        }

        let generation = &request.generation;
        if let Some(temperature) = generation.temperature {
            body.insert("temperature".to_string(), json!(temperature));
        }
        if let Some(top_p) = generation.top_p {
            body.insert("top_p".to_string(), json!(top_p));
        }
        if let Some(max_tokens) = generation.max_output_tokens {
            body.insert("max_tokens".to_string(), json!(max_tokens));
        }
        if !generation.stop.is_empty() {
            body.insert("stop".to_string(), json!(generation.stop));
        }
        if let Some(seed) = generation.seed {
            body.insert("seed".to_string(), json!(seed));
        }
        if let Some(effort) = &generation.reasoning_effort {
            body.insert("reasoning".to_string(), json!({"effort": effort}));
        }

        if let Some(options) = &request.provider_options {
            options.validate()?;
            for (key, value) in &options.values {
                body.insert(key.clone(), value.clone());
            }
        }

        Ok(Value::Object(body))
    }
}

/// Map a canonical request into OpenAI-compatible wire messages.
pub(crate) fn map_messages(messages: &[wind_model::domain::ChatMessage]) -> Vec<Value> {
    use wind_model::domain::{ChatRole, ContentBlock};
    messages
        .iter()
        .flat_map(|message| {
            let role = match message.role {
                ChatRole::System => "system",
                ChatRole::User => "user",
                ChatRole::Assistant => "assistant",
                ChatRole::Tool => "tool",
            };
            if message.role == ChatRole::Tool {
                return map_tool_message(message, role);
            }
            let mut text = String::new();
            let mut tool_calls = Vec::new();
            for block in &message.blocks {
                match block {
                    ContentBlock::Text { text: value } => text.push_str(value),
                    ContentBlock::Reasoning { .. } => {}
                    ContentBlock::ToolCall {
                        provider_call_id,
                        tool_name,
                        arguments,
                    } => {
                        let id = provider_call_id
                            .clone()
                            .unwrap_or_else(|| format!("call_{tool_name}"));
                        tool_calls.push(json!({
                            "id": id,
                            "type": "function",
                            "function": {
                                "name": tool_name,
                                "arguments": serde_json::to_string(arguments)
                                    .unwrap_or_else(|_| "{}".to_string()),
                            }
                        }));
                    }
                    ContentBlock::ToolResult { .. } => {}
                }
            }
            let mut object = Map::new();
            object.insert("role".to_string(), Value::String(role.to_string()));
            if tool_calls.is_empty() {
                object.insert("content".to_string(), Value::String(text));
            } else {
                if text.is_empty() {
                    object.insert("content".to_string(), Value::Null);
                } else {
                    object.insert("content".to_string(), Value::String(text));
                }
                object.insert("tool_calls".to_string(), Value::Array(tool_calls));
            }
            vec![Value::Object(object)]
        })
        .collect()
}

/// OpenAI-compatible providers require one `tool` message per tool call with
/// the matching `tool_call_id`; a text-only tool message (legacy transcript)
/// is still emitted without it so old data is not silently dropped.
fn map_tool_message(message: &wind_model::domain::ChatMessage, role: &str) -> Vec<Value> {
    use wind_model::domain::ContentBlock;
    let mut out = Vec::new();
    let mut legacy_text = String::new();
    for block in &message.blocks {
        match block {
            ContentBlock::ToolResult {
                tool_call_id,
                content,
            } => out.push(json!({
                "role": role,
                "tool_call_id": tool_call_id,
                "content": content,
            })),
            ContentBlock::Text { text } => legacy_text.push_str(text),
            ContentBlock::Reasoning { .. } => {}
            ContentBlock::ToolCall { .. } => {}
        }
    }
    if !legacy_text.is_empty() {
        out.push(json!({"role": role, "content": legacy_text}));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use wind_model::domain::{ChatMessage, ChatRole, ContentBlock};

    fn request() -> AdapterRequest {
        AdapterRequest {
            request_id: "mreq_1".to_string(),
            provider_instance_id: wind_model::domain::ProviderInstanceId::new("openrouter-main"),
            endpoint: None,
            protocol: wind_model::catalog::ProviderProtocol::OpenRouter,
            model_id: "openrouter/openai/gpt-4o-mini".to_string(),
            provider_model_id: "openai/gpt-4o-mini".to_string(),
            messages: vec![ChatMessage {
                role: ChatRole::User,
                blocks: vec![ContentBlock::Text {
                    text: "hello".to_string(),
                }],
            }],
            tools: Vec::new(),
            structured_output: None,
            generation: Default::default(),
            provider_options: None,
            timeouts: Default::default(),
            attempt: 1,
        }
    }

    #[test]
    fn body_contains_pinned_model_and_streaming_usage() {
        let body = OpenRouterAdapter::build_body(&request()).unwrap();
        assert_eq!(body["model"], "openai/gpt-4o-mini");
        assert_eq!(body["stream"], true);
        assert_eq!(body["stream_options"]["include_usage"], true);
        assert_eq!(body["usage"]["include"], true);
        assert_eq!(body["messages"][0]["role"], "user");
    }

    #[test]
    fn unknown_provider_option_is_rejected_in_body_builder() {
        let mut request = request();
        let mut options = wind_model::domain::ProviderOptions::new("openrouter");
        options
            .values
            .insert("magic_flag".to_string(), Value::Bool(true));
        request.provider_options = Some(options);
        assert!(OpenRouterAdapter::build_body(&request).is_err());
    }

    #[test]
    fn tool_result_messages_carry_the_provider_call_id() {
        let messages = vec![
            ChatMessage {
                role: ChatRole::Assistant,
                blocks: vec![ContentBlock::ToolCall {
                    provider_call_id: Some("call_abc".to_string()),
                    tool_name: "read_file".to_string(),
                    arguments: json!({"path": "a.txt"}),
                }],
            },
            ChatMessage {
                role: ChatRole::Tool,
                blocks: vec![ContentBlock::ToolResult {
                    tool_call_id: "call_abc".to_string(),
                    content: "{\"ok\":true}".to_string(),
                }],
            },
        ];
        let mapped = map_messages(&messages);
        assert_eq!(mapped.len(), 2);
        assert_eq!(mapped[0]["tool_calls"][0]["id"], "call_abc");
        assert_eq!(mapped[1]["role"], "tool");
        assert_eq!(mapped[1]["tool_call_id"], "call_abc");
        assert_eq!(mapped[1]["content"], "{\"ok\":true}");
    }
}
