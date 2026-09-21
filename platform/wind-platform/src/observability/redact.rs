//! Secret redaction (G01-05 §14.3, LOG-003/004/005).
//!
//! Two complementary mechanisms:
//!
//! * typed sensitive values ([`Secret`]) that render as `[REDACTED]` in any
//!   `Debug`/`Display` output, and register their raw value for detection;
//! * a text/JSON scrubber ([`redact_text`], [`redact_value`]) used by the
//!   logging writer and diagnostics export. Registered secrets are matched in
//!   both raw and JSON-escaped form.
//!
//! Redaction happens at the logging boundary, not in the UI.

use serde_json::Value;
use std::collections::BTreeSet;
use std::fmt;
use std::sync::{OnceLock, RwLock};

pub const REDACTED: &str = "[REDACTED]";

const SENSITIVE_KEY_PATTERNS: &[&str] = &[
    "api_key",
    "apikey",
    "client_secret",
    "secret",
    "password",
    "passwd",
    "token",
    "authorization",
    "credential",
    "private_key",
    "access_key",
    "refresh_token",
];

const SECRET_VALUE_PREFIXES: &[&str] = &[
    "sk-",
    "sk_",
    "gsk_",
    "ghp_",
    "github_pat_",
    "xoxb-",
    "xoxp-",
    "AKIA",
    "Bearer ",
];

fn registry() -> &'static RwLock<BTreeSet<String>> {
    static REGISTRY: OnceLock<RwLock<BTreeSet<String>>> = OnceLock::new();
    REGISTRY.get_or_init(|| RwLock::new(BTreeSet::new()))
}

/// Register a secret value so every log/diagnostic path can scrub it.
pub fn register_secret(value: &str) {
    if value.is_empty() {
        return;
    }
    if let Ok(mut secrets) = registry().write() {
        secrets.insert(value.to_string());
    }
}

/// Snapshot of registered secrets (used by tests and diagnostics hygiene).
pub fn registered_secret_count() -> usize {
    registry().read().map(|s| s.len()).unwrap_or(0)
}

/// Remove all registered secrets. Intended for tests; never call at runtime.
pub fn clear_registered_secrets() {
    if let Ok(mut secrets) = registry().write() {
        secrets.clear();
    }
}

/// A typed sensitive value. Never prints its content.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret<T>(T);

impl<T> Secret<T> {
    /// Wrap a value. Strings are registered for scrubber-based detection.
    pub fn new(value: T) -> Self {
        Self(value)
    }

    pub fn expose(&self) -> &T {
        &self.0
    }

    pub fn into_inner(self) -> T {
        self.0
    }
}

impl Secret<String> {
    pub fn from_sensitive(value: impl Into<String>) -> Self {
        let value = value.into();
        register_secret(&value);
        Self(value)
    }
}

impl<T> fmt::Debug for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

impl<T> fmt::Display for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

pub fn is_sensitive_key(key: &str) -> bool {
    let normalized = key
        .trim_matches('"')
        .to_ascii_lowercase()
        .replace(['-', ' '], "_");
    SENSITIVE_KEY_PATTERNS
        .iter()
        .any(|pattern| normalized == *pattern || normalized.ends_with(&format!("_{pattern}")))
}

fn is_secret_value_token(token: &str) -> bool {
    SECRET_VALUE_PREFIXES
        .iter()
        .any(|prefix| token.starts_with(prefix))
}

fn is_value_delimiter(byte: u8) -> bool {
    matches!(
        byte,
        b' ' | b'\t' | b'\n' | b'\r' | b',' | b'}' | b']' | b')' | b'\'' | b'"'
    )
}

/// Structural delimiters used when a sensitive keyword introduces a value:
/// spaces are consumed so multi-word header values (`Bearer x.y.z`) are fully
/// redacted.
fn is_structural_delimiter(byte: u8) -> bool {
    matches!(
        byte,
        b'\n' | b'\r' | b',' | b'}' | b']' | b')' | b'\'' | b'"'
    )
}

/// Scrub every registered secret and every credential-looking token.
pub fn redact_text(input: &str) -> String {
    let mut output = input.to_string();

    if let Ok(secrets) = registry().read() {
        for secret in secrets.iter() {
            if secret.is_empty() {
                continue;
            }
            while let Some(index) = output.find(secret.as_str()) {
                output.replace_range(index..index + secret.len(), REDACTED);
            }
            let escaped = serde_json::to_string(secret).unwrap_or_default();
            let escaped = escaped.trim_matches('"');
            if escaped != secret {
                while let Some(index) = output.find(escaped) {
                    output.replace_range(index..index + escaped.len(), REDACTED);
                }
            }
        }
    }

    // Keyword = value / keyword":"value patterns.
    let bytes = output.clone().into_bytes();
    let mut result = String::with_capacity(output.len());
    let mut index = 0;
    while index < bytes.len() {
        if let Some(key_len) = sensitive_key_at(&bytes, index) {
            let key = &output[index..index + key_len];
            result.push_str(key);
            index += key_len;
            // Skip whitespace and separators up to the value start.
            let mut probe = index;
            while probe < bytes.len() && (bytes[probe] as char).is_ascii_whitespace() {
                result.push(bytes[probe] as char);
                probe += 1;
            }
            // A sensitive keyword followed by `://` is a credential reference
            // scheme (e.g. `secret://openrouter`), not a `key: value` pair.
            let is_scheme_reference = probe < bytes.len()
                && bytes[probe] == b':'
                && probe + 2 < bytes.len()
                && bytes[probe + 1] == b'/'
                && bytes[probe + 2] == b'/';
            if probe < bytes.len()
                && (bytes[probe] == b'=' || (bytes[probe] == b':' && !is_scheme_reference))
            {
                result.push(bytes[probe] as char);
                probe += 1;
                while probe < bytes.len() && bytes[probe] == b' ' {
                    result.push(' ');
                    probe += 1;
                }
                // Swallow the whole quoted string or bare token.
                if probe < bytes.len() && bytes[probe] == b'"' {
                    result.push('"');
                    probe += 1;
                    while probe < bytes.len() && bytes[probe] != b'"' {
                        probe += 1;
                    }
                } else {
                    while probe < bytes.len() && !is_structural_delimiter(bytes[probe]) {
                        probe += 1;
                    }
                }
                result.push_str(REDACTED);
                index = probe;
                continue;
            }
            continue;
        }

        if is_secret_value_token(&output[index..]) {
            // Consume credential-looking token.
            let mut end = index;
            while end < bytes.len() && !is_value_delimiter(bytes[end]) {
                end += 1;
            }
            result.push_str(REDACTED);
            index = end;
            continue;
        }

        let ch = output[index..].chars().next().unwrap();
        result.push(ch);
        index += ch.len_utf8();
    }
    result
}

fn sensitive_key_at(bytes: &[u8], index: usize) -> Option<usize> {
    for pattern in SENSITIVE_KEY_PATTERNS {
        if bytes.len() >= index + pattern.len() {
            let candidate = &bytes[index..index + pattern.len()];
            if candidate.eq_ignore_ascii_case(pattern.as_bytes()) {
                return Some(pattern.len());
            }
        }
    }
    None
}

/// Recursively redact a JSON value by key name and by value shape.
pub fn redact_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (key, child) in map {
                if is_sensitive_key(key) {
                    out.insert(key.clone(), Value::String(REDACTED.to_string()));
                } else {
                    out.insert(key.clone(), redact_value(child));
                }
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(redact_value).collect()),
        Value::String(text) => Value::String(redact_text(text)),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registered_secret_is_scrubbed_everywhere() {
        clear_registered_secrets();
        register_secret("sk-test-secret-value");
        let text = "error: call failed with key sk-test-secret-value at api";
        let out = redact_text(text);
        assert!(!out.contains("sk-test-secret-value"));
        assert!(out.contains(REDACTED));
        clear_registered_secrets();
    }

    #[test]
    fn typed_secret_renders_redacted() {
        let secret = Secret::from_sensitive("sk-test-secret-value");
        assert_eq!(format!("{secret:?}"), REDACTED);
        assert_eq!(format!("{secret}"), REDACTED);
        assert_eq!(secret.expose(), "sk-test-secret-value");
        clear_registered_secrets();
    }

    #[test]
    fn scheme_references_are_preserved() {
        clear_registered_secrets();
        let text = "resolving secret://openrouter and env://OPENROUTER_API_KEY";
        let out = redact_text(text);
        assert!(out.contains("secret://openrouter"), "got: {out}");
        assert!(out.contains("env://OPENROUTER_API_KEY"), "got: {out}");
        assert!(!out.contains(REDACTED));

        // A real credential assignment is still redacted.
        let assigned = redact_text("api_key=sk-test-secret-value");
        assert!(!assigned.contains("sk-test-secret-value"));
        assert!(assigned.contains(REDACTED));
        clear_registered_secrets();
    }

    #[test]
    fn json_nested_error_details_are_redacted() {
        let value = serde_json::json!({
            "message": "wrapped failure",
            "authorization": "Bearer abc.def.ghi",
            "nested": { "api_key": "sk-test-secret-value" }
        });
        let redacted = redact_value(&value);
        let raw = serde_json::to_string(&redacted).unwrap();
        assert!(!raw.contains("sk-test-secret-value"));
        assert!(!raw.contains("abc.def.ghi"));
        assert!(raw.contains(REDACTED));
    }
}
