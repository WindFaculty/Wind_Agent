//! Call validation semantics: canonicalize proposed arguments once, then
//! validate them against the resolved descriptor's input schema.

use serde_json::{Map, Value};

use crate::domain::{ToolArgumentError, ToolDefinition};
use crate::registry::schema;

/// Arguments must be a JSON object; null is normalized to `{}` once.
pub fn canonicalize_arguments(arguments: &Value) -> Result<Value, ToolArgumentError> {
    match arguments {
        Value::Null => Ok(Value::Object(Map::new())),
        Value::Object(_) => Ok(arguments.clone()),
        _ => Err(ToolArgumentError::NotAnObject),
    }
}

/// Validate canonical arguments against the descriptor input schema. Returns
/// the human-readable first violation, which callers surface as
/// `SchemaInvalid`.
pub fn validate_arguments(
    definition: &ToolDefinition,
    canonical_arguments: &Value,
) -> Result<(), String> {
    schema::validate(&definition.input_schema, canonical_arguments)
}
