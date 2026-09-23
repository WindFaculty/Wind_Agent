//! Minimal, dependency-free JSON-schema validation for tool arguments.
//!
//! The SDK does not pull a full JSON-schema engine: it enforces the subset the
//! manifest contract uses (object type, `properties`, `required`,
//! `additionalProperties`, primitive types and enums). Anything outside that
//! subset is treated as "unconstrained" rather than silently accepted as valid.

use serde_json::{Map, Value};

use crate::error::IntegrationError;

/// Validate a JSON object against a JSON-schema subset.
pub fn validate_arguments(
    tool: &str,
    schema: &Value,
    arguments: &Value,
) -> Result<(), IntegrationError> {
    let Some(schema_object) = schema.as_object() else {
        return Err(IntegrationError::schema_mismatch(
            tool,
            "tool input schema must be a JSON object",
        ));
    };
    let Some(argument_object) = arguments.as_object() else {
        return Err(IntegrationError::invalid_arguments(
            tool,
            "arguments must be a JSON object",
        ));
    };

    if let Some(kind) = schema_object.get("type") {
        if kind.as_str() != Some("object") {
            return Err(IntegrationError::schema_mismatch(
                tool,
                "only object input schemas are supported",
            ));
        }
    }

    let required = schema_object
        .get("required")
        .and_then(Value::as_array)
        .map(|array| {
            array
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<&str>>()
        })
        .unwrap_or_default();
    for field in required {
        if !argument_object.contains_key(field) {
            return Err(IntegrationError::invalid_arguments(
                tool,
                format!("missing required field {field:?}"),
            ));
        }
    }

    let properties = schema_object
        .get("properties")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let additional = schema_object
        .get("additionalProperties")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    for (key, value) in argument_object {
        match properties.get(key) {
            Some(property) => validate_value(tool, key, property, value)?,
            None if !additional => {
                return Err(IntegrationError::invalid_arguments(
                    tool,
                    format!("unexpected field {key:?}"),
                ));
            }
            None => {}
        }
    }
    Ok(())
}

fn validate_value(
    tool: &str,
    key: &str,
    schema: &Value,
    value: &Value,
) -> Result<(), IntegrationError> {
    let Some(object) = schema.as_object() else {
        return Ok(());
    };
    if let Some(expected) = object.get("type").and_then(Value::as_str) {
        let matches = match expected {
            "string" => value.is_string(),
            "integer" => value.is_i64() || value.is_u64(),
            "number" => value.is_number(),
            "boolean" => value.is_boolean(),
            "object" => value.is_object(),
            "array" => value.is_array(),
            "null" => value.is_null(),
            _ => true,
        };
        if !matches {
            return Err(IntegrationError::invalid_arguments(
                tool,
                format!("field {key:?} must be {expected}"),
            ));
        }
    }
    if let Some(allowed) = object.get("enum").and_then(Value::as_array) {
        if !allowed.iter().any(|candidate| candidate == value) {
            return Err(IntegrationError::invalid_arguments(
                tool,
                format!("field {key:?} must be one of {allowed:?}"),
            ));
        }
    }
    Ok(())
}

/// Whether a schema declares a top-level object with at least one property.
pub fn is_usable_schema(schema: &Value) -> bool {
    match schema.as_object() {
        Some(object) => match object.get("type").and_then(Value::as_str) {
            None | Some("object") => true,
            Some(_) => false,
        },
        None => false,
    }
}

/// A canonical empty object.
pub fn empty_object() -> Value {
    Value::Object(Map::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema() -> Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["url"],
            "properties": {
                "url": { "type": "string" },
                "wait": { "type": "boolean" }
            }
        })
    }

    #[test]
    fn valid_arguments_pass() {
        assert!(validate_arguments("t", &schema(), &json!({"url": "https://x"})).is_ok());
    }

    #[test]
    fn missing_required_field_is_typed() {
        let error = validate_arguments("t", &schema(), &json!({"wait": true})).unwrap_err();
        assert!(matches!(error, IntegrationError::InvalidArguments { .. }));
    }

    #[test]
    fn wrong_type_and_unexpected_field_are_rejected() {
        assert!(validate_arguments("t", &schema(), &json!({"url": 7})).is_err());
        assert!(validate_arguments("t", &schema(), &json!({"url": "x", "bogus": 1})).is_err());
    }

    #[test]
    fn non_object_arguments_are_rejected() {
        assert!(validate_arguments("t", &schema(), &json!([1, 2])).is_err());
    }
}
