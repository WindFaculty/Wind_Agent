//! The identity of a tool's input schema: an approval holds for one schema.

use serde_json::Value;
use windagent_text::sha256_hex;

/// Lowercase hex SHA-256 over canonical JSON (sorted keys, exact string values)
/// for MCP tool input schemas (DES-G5-107, SEC-G5-004).
#[must_use]
pub fn canonical_schema_hash(schema: &Value) -> String {
    let mut canonical = String::new();
    write_exact_canonical_json(schema, &mut canonical);
    sha256_hex(canonical.as_bytes())
}

fn write_exact_canonical_json(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => out.push_str(&number.to_string()),
        Value::String(text) => match serde_json::to_string(text) {
            Ok(encoded) => out.push_str(&encoded),
            Err(_) => out.push_str("\"\""),
        },
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_exact_canonical_json(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                match serde_json::to_string(key) {
                    Ok(encoded) => out.push_str(&encoded),
                    Err(_) => out.push_str("\"\""),
                }
                out.push(':');
                if let Some(item) = map.get(key) {
                    write_exact_canonical_json(item, out);
                }
            }
            out.push('}');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn canonical_schema_hash_ignores_key_order_and_detects_schema_changes() {
        let s1 = json!({
            "type": "object",
            "properties": { "b": { "type": "number" }, "a": { "type": "string" } },
            "required": ["a"]
        });
        let s2 = json!({
            "required": ["a"],
            "properties": { "a": { "type": "string" }, "b": { "type": "number" } },
            "type": "object"
        });
        let s3 = json!({
            "type": "object",
            "properties": { "a": { "type": "string" }, "b": { "type": "integer" } },
            "required": ["a"]
        });
        let h1 = canonical_schema_hash(&s1);
        let h2 = canonical_schema_hash(&s2);
        let h3 = canonical_schema_hash(&s3);
        assert_eq!(h1.len(), 64);
        assert_eq!(h1, h2);
        assert_ne!(h1, h3);
    }
}
