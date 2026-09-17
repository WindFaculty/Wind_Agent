//! Minimal, deterministic JSON-schema validation for tool arguments (P06:
//! moved from the tool runtime; registry semantics belong to capabilities/execution).
//!
//! Only the keywords used by builtin tool descriptors are supported; anything
//! unknown is ignored rather than silently accepted, because descriptors are
//! Rust-owned constants validated by contract tests.

use serde_json::Value;

/// Validate `value` against `schema`. Returns a human-readable reason on the
/// first violation. Unknown schema keywords are ignored on purpose; schemas
/// are compile-time constants in this crate.
pub fn validate(schema: &Value, value: &Value) -> Result<(), String> {
    validate_at(schema, value, "$")
}

fn validate_at(schema: &Value, value: &Value, path: &str) -> Result<(), String> {
    let Some(object) = schema.as_object() else {
        return Ok(());
    };
    if let Some(expected) = object.get("type").and_then(Value::as_str) {
        if !type_matches(expected, value) {
            return Err(format!(
                "{path}: expected {expected}, found {found}",
                found = type_name(value)
            ));
        }
    }
    if let Some(allowed) = object.get("enum").and_then(Value::as_array) {
        if !allowed.iter().any(|candidate| candidate == value) {
            return Err(format!("{path}: value is not in the allowed enum"));
        }
    }
    if let Some(min) = object.get("minimum").and_then(Value::as_f64) {
        if value.as_f64().map(|number| number < min).unwrap_or(true) {
            return Err(format!("{path}: must be >= {min}"));
        }
    }
    if let Some(max) = object.get("maximum").and_then(Value::as_f64) {
        if value.as_f64().map(|number| number > max).unwrap_or(true) {
            return Err(format!("{path}: must be <= {max}"));
        }
    }
    if let Some(text) = value.as_str() {
        if let Some(min) = object.get("minLength").and_then(Value::as_u64) {
            if (text.chars().count() as u64) < min {
                return Err(format!("{path}: length must be >= {min}"));
            }
        }
        if let Some(max) = object.get("maxLength").and_then(Value::as_u64) {
            if (text.chars().count() as u64) > max {
                return Err(format!("{path}: length must be <= {max}"));
            }
        }
    }
    match value {
        Value::Object(map) => {
            if let Some(required) = object.get("required").and_then(Value::as_array) {
                for key in required.iter().filter_map(Value::as_str) {
                    if !map.contains_key(key) {
                        return Err(format!("{path}: missing required field {key:?}"));
                    }
                }
            }
            let properties = object.get("properties").and_then(Value::as_object);
            let additional = object.get("additionalProperties");
            for (key, child) in map {
                if let Some(schema) = properties.and_then(|props| props.get(key)) {
                    validate_at(schema, child, &format!("{path}.{key}"))?;
                    continue;
                }
                match additional {
                    Some(Value::Bool(false)) => {
                        return Err(format!("{path}: additional field {key:?} is not allowed"));
                    }
                    Some(schema @ Value::Object(_)) => {
                        validate_at(schema, child, &format!("{path}.{key}"))?;
                    }
                    _ => {}
                }
            }
            Ok(())
        }
        Value::Array(items) => {
            if let Some(min) = object.get("minItems").and_then(Value::as_u64) {
                if (items.len() as u64) < min {
                    return Err(format!("{path}: needs at least {min} items"));
                }
            }
            if let Some(max) = object.get("maxItems").and_then(Value::as_u64) {
                if (items.len() as u64) > max {
                    return Err(format!("{path}: allows at most {max} items"));
                }
            }
            if let Some(item_schema) = object.get("items") {
                for (index, item) in items.iter().enumerate() {
                    validate_at(item_schema, item, &format!("{path}[{index}]"))?;
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn type_matches(expected: &str, value: &Value) -> bool {
    match expected {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        _ => true,
    }
}

fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(number) => {
            if number.is_i64() || number.is_u64() {
                "integer"
            } else {
                "number"
            }
        }
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "minLength": 1},
                "start_line": {"type": "integer", "minimum": 1},
                "options": {
                    "type": "object",
                    "properties": {"case_insensitive": {"type": "boolean"}},
                    "additionalProperties": false
                }
            },
            "required": ["path"],
            "additionalProperties": false
        })
    }

    #[test]
    fn accepts_valid_arguments() {
        assert!(validate(&schema(), &json!({"path": "a.rs"})).is_ok());
        assert!(validate(
            &schema(),
            &json!({"path": "a.rs", "start_line": 3, "options": {"case_insensitive": true}})
        )
        .is_ok());
    }

    #[test]
    fn rejects_missing_required_and_additional_fields() {
        assert!(validate(&schema(), &json!({})).is_err());
        assert!(validate(&schema(), &json!({"path": "a.rs", "extra": 1})).is_err());
        assert!(validate(
            &schema(),
            &json!({"path": "a.rs", "options": {"unknown": 1}})
        )
        .is_err());
    }

    #[test]
    fn rejects_wrong_types_and_bounds() {
        assert!(validate(&schema(), &json!({"path": 1})).is_err());
        assert!(validate(&schema(), &json!({"path": "a.rs", "start_line": 0})).is_err());
        assert!(validate(&schema(), &json!({"path": ""})).is_err());
    }
}
