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

        // Buffered completions do not accept SSE-specific usage options.
        if body.get("stream") == Some(&Value::Bool(false)) {
            body.remove("stream_options");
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
                                "arguments": wire_arguments(arguments),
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

/// `function.arguments` must be a string holding a JSON **object**.
///
/// A provider can hand back arguments that are themselves a JSON string - the
/// object encoded a second time. `validate_arguments` in the stream assembler
/// correctly marks such a call `ToolCallStatus::Invalid`, and it is never
/// executed, but it stays in history: serializing that `Value::String` directly
/// nests it once more and the provider rejects every later request with "tool
/// arguments must be a stringified JSON object". The refusal is permanent for
/// the turn, so one malformed call costs the run all of its remaining calls.
///
/// This only makes the replay legal. The call keeps its invalid status and is
/// still never run; a value that is not an object either way serializes to `{}`
/// for the same reason.
fn wire_arguments(arguments: &Value) -> String {
    match arguments {
        Value::String(raw) => match serde_json::from_str::<Value>(raw) {
            Ok(inner) if inner.is_object() => raw.clone(),
            _ => "{}".to_string(),
        },
        other if other.is_object() => serde_json::to_string(other).unwrap_or_default(),
        _ => "{}".to_string(),
    }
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

    /// A provider that returns arguments already stringified hands the adapter a
    /// `Value::String` holding the object. Re-encoding it verbatim would nest the
    /// JSON twice and the provider refuses the whole turn, so the inner object
    /// text is what goes on the wire.
    #[test]
    fn stringified_tool_arguments_are_unwrapped_to_the_object_text() {
        let messages = vec![ChatMessage {
            role: ChatRole::Assistant,
            blocks: vec![ContentBlock::ToolCall {
                provider_call_id: Some("call_x".to_string()),
                tool_name: "exec".to_string(),
                arguments: Value::String(r#"{"args":["ls"]}"#.to_string()),
            }],
        }];
        let mapped = map_messages(&messages);
        let arguments = &mapped[0]["tool_calls"][0]["function"]["arguments"];
        assert_eq!(arguments, r#"{"args":["ls"]}"#);
        assert!(
            serde_json::from_str::<Value>(arguments.as_str().unwrap())
                .unwrap()
                .is_object(),
            "the wire value must be a stringified JSON object"
        );
    }

    /// A string that is not an object text cannot be repaired, and replaying it
    /// would reproduce the rejection. The call stays in history as a zero-argument
    /// call so the rest of the turn survives.
    #[test]
    fn tool_arguments_that_are_not_an_object_serialize_as_empty() {
        for arguments in [
            Value::String("not json at all".to_string()),
            Value::String("[1,2,3]".to_string()),
            json!(42),
            Value::Null,
        ] {
            assert_eq!(wire_arguments(&arguments), "{}", "{arguments:?}");
        }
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
