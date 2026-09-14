//! Resolved secret value. Drop overwrites the buffer; Debug/Display always
//! render `[REDACTED]`, and every value is registered with the observability
//! redactor so accidental log paths are scrubbed too.

use serde::Serialize;
use std::fmt;
use wind_platform::observability::REDACTED;

/// A short-lived credential value.
pub struct SecretValue {
    value: String,
}

impl SecretValue {
    pub fn new(value: impl Into<String>) -> Self {
        let value = value.into();
        wind_platform::observability::register_secret(&value);
        Self { value }
    }

    pub fn expose(&self) -> &str {
        &self.value
    }

    pub fn is_empty(&self) -> bool {
        self.value.is_empty()
    }

    pub fn len(&self) -> usize {
        self.value.len()
    }
}

impl Drop for SecretValue {
    fn drop(&mut self) {
        // Best-effort zeroization: the String buffer is ours alone.
        unsafe {
            let bytes = self.value.as_bytes_mut();
            for byte in bytes.iter_mut() {
                *byte = 0;
            }
        }
    }
}

impl Clone for SecretValue {
    fn clone(&self) -> Self {
        SecretValue::new(self.value.clone())
    }
}

impl PartialEq for SecretValue {
    fn eq(&self, other: &Self) -> bool {
        self.value == other.value
    }
}

impl Eq for SecretValue {}

impl fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

impl fmt::Display for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

impl Serialize for SecretValue {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(REDACTED)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_renders_redacted_and_registers_for_scrubbing() {
        wind_platform::observability::clear_registered_secrets();
        let value = SecretValue::new("sk-test-secret-123");
        assert_eq!(format!("{value:?}"), REDACTED);
        assert_eq!(format!("{value}"), REDACTED);
        assert_eq!(serde_json::to_string(&value).unwrap(), "\"[REDACTED]\"");
        assert!(
            !wind_platform::observability::redact_text("key=sk-test-secret-123")
                .contains("sk-test")
        );
        wind_platform::observability::clear_registered_secrets();
    }
}
