// Portions adapted from archgw hermesllm (Apache-2.0), commit 72d42fc.
//! Codex freeform (`apply_patch`) custom-tool bridge (DES-G4-021).
//!
//! Chat Completions has no custom-tool shape, so a custom tool degrades to a
//! function with one required string `input`. A replayed custom call wraps its
//! raw text in `{"input": ...}`; the Responses encoder unwraps it again.

use serde_json::{Map, Value, json};

use crate::types::{ImageSource, ToolSpec};

/// JSON Schema handed to an upstream that only understands function tools.
#[must_use]
pub fn custom_parameters(format: Option<&Value>) -> Value {
    let mut schema = json!({
        "type": "object",
        "properties": {"input": {"type": "string"}},
        "required": ["input"],
        "additionalProperties": true,
    });
    if let Some(format) = format
        && let Some(object) = schema.as_object_mut()
    {
        object.insert("x-custom-format".to_string(), format.clone());
    }
    schema
}

/// Chat Completions function tool for a custom tool.
#[must_use]
pub fn custom_tool_as_function(tool: &ToolSpec, format: Option<Value>) -> Value {
    json!({
        "type": "function",
        "function": {
            "name": tool.name,
            "description": tool.description,
            "parameters": custom_parameters(format.as_ref()),
            "strict": false,
        },
    })
}

/// Wraps freeform text in the function-arguments envelope.
#[must_use]
pub fn wrap_custom_input(input: &str) -> String {
    json!({ "input": input }).to_string()
}

/// Extracts the raw text from a custom tool call's function arguments.
#[must_use]
pub fn unwrap_custom_arguments(arguments: &str) -> Option<String> {
    let value: Value = serde_json::from_str(arguments).ok()?;
    value
        .get("input")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// Chat/Responses image URL for a canonical image source.
#[must_use]
pub fn image_url(media_type: &str, source: &ImageSource) -> String {
    match source {
        ImageSource::Base64(data) => format!("data:{media_type};base64,{data}"),
        ImageSource::Url(url) => url.clone(),
    }
}

/// Splits a `data:` URL back into media type and base64 payload.
#[must_use]
pub fn parse_data_url(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    let media_type = meta.split(';').next().unwrap_or("image/png").to_string();
    if !meta.ends_with(";base64") {
        return None;
    }
    Some((media_type, data.to_string()))
}

/// Serialises a tool call's input object as compact function arguments.
#[must_use]
pub fn arguments_json(input: &Value) -> String {
    match input {
        Value::Null => "{}".to_string(),
        other => {
            let map: Map<String, Value> = match other {
                Value::Object(map) => map.clone(),
                _ => Map::new(),
            };
            Value::Object(map).to_string()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_input_round_trips_through_the_function_envelope() {
        let raw = "*** Begin Patch\n*** End Patch";
        let arguments = wrap_custom_input(raw);
        assert_eq!(unwrap_custom_arguments(&arguments).as_deref(), Some(raw));
    }

    #[test]
    fn data_urls_parse_and_plain_urls_do_not() {
        assert_eq!(
            parse_data_url("data:image/png;base64,AQID"),
            Some(("image/png".to_string(), "AQID".to_string()))
        );
        assert_eq!(parse_data_url("https://example.test/a.png"), None);
    }
}
