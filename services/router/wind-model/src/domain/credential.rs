//! Credential vocabulary for the model capability (P05).
//!
//! Configuration stores a [`CredentialReference`] (`secret://name` or
//! `env://VAR`), never a plaintext credential. Resolution is a port
//! ([`crate::ports::CredentialResolver`]) owned by the composition root; the
//! credential store implementation lives in an adapter.

use serde::Serialize;
use std::fmt;
use thiserror::Error;

/// Credential backend scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CredentialScheme {
    /// OS credential store entry.
    Secret,
    /// Environment variable (CI/smoke convenience; never durable storage).
    Env,
}

impl CredentialScheme {
    pub const fn as_str(self) -> &'static str {
        match self {
            CredentialScheme::Secret => "secret",
            CredentialScheme::Env => "env",
        }
    }
}

/// A validated credential reference. Debug output shows only the reference,
/// which is by definition not secret material.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CredentialReference {
    scheme: CredentialScheme,
    name: String,
}

impl CredentialReference {
    pub fn new(scheme: CredentialScheme, name: impl Into<String>) -> Result<Self, CredentialError> {
        let name = name.into();
        if name.is_empty() || name.len() > 128 {
            return Err(CredentialError::InvalidReference(name));
        }
        if !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        {
            return Err(CredentialError::InvalidReference(name));
        }
        Ok(Self { scheme, name })
    }

    /// Parse `secret://name`, `env://NAME` or a bare name (defaults to the OS
    /// credential store so existing configuration stays valid).
    pub fn parse(raw: &str) -> Result<Self, CredentialError> {
        let raw = raw.trim();
        if let Some(name) = raw.strip_prefix("secret://") {
            return Self::new(CredentialScheme::Secret, name);
        }
        if let Some(name) = raw.strip_prefix("env://") {
            return Self::new(CredentialScheme::Env, name);
        }
        if raw.contains("://") {
            return Err(CredentialError::InvalidReference(raw.to_string()));
        }
        Self::new(CredentialScheme::Secret, raw)
    }

    pub fn scheme(&self) -> CredentialScheme {
        self.scheme
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Canonical textual form persisted in configuration.
    pub fn as_string(&self) -> String {
        format!("{}://{}", self.scheme.as_str(), self.name)
    }
}

impl fmt::Display for CredentialReference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.as_string())
    }
}

impl std::str::FromStr for CredentialReference {
    type Err = CredentialError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

/// Credential store failures. Messages never contain credential material.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum CredentialError {
    #[error("credential reference {0:?} is not valid")]
    InvalidReference(String),
    #[error("credential {0} was not found in the credential store")]
    NotFound(String),
    #[error("credential backend failure: {0}")]
    Backend(String),
    #[error("credential backend is not supported on this platform: {0}")]
    Unsupported(String),
}

impl CredentialError {
    pub fn backend(error: impl fmt::Display) -> Self {
        CredentialError::Backend(error.to_string())
    }
}

/// A short-lived credential value. Drop overwrites the buffer; Debug, Display
/// and serde always render the redaction marker.
pub struct CredentialMaterial {
    value: String,
}

impl CredentialMaterial {
    pub fn new(value: impl Into<String>) -> Self {
        Self {
            value: value.into(),
        }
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

impl Drop for CredentialMaterial {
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

impl Clone for CredentialMaterial {
    fn clone(&self) -> Self {
        CredentialMaterial::new(self.value.clone())
    }
}

impl PartialEq for CredentialMaterial {
    fn eq(&self, other: &Self) -> bool {
        self.value == other.value
    }
}

impl Eq for CredentialMaterial {}

impl fmt::Debug for CredentialMaterial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl fmt::Display for CredentialMaterial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl Serialize for CredentialMaterial {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str("[REDACTED]")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_schemes_and_bare_names() {
        let reference = CredentialReference::parse("secret://openrouter-main").unwrap();
        assert_eq!(reference.scheme(), CredentialScheme::Secret);
        assert_eq!(reference.name(), "openrouter-main");

        let env = CredentialReference::parse("env://OPENROUTER_API_KEY").unwrap();
        assert_eq!(env.scheme(), CredentialScheme::Env);
        assert_eq!(env.as_string(), "env://OPENROUTER_API_KEY");

        let bare = CredentialReference::parse("openrouter").unwrap();
        assert_eq!(bare.scheme(), CredentialScheme::Secret);
    }

    #[test]
    fn rejects_invalid_references() {
        assert!(CredentialReference::parse("").is_err());
        assert!(CredentialReference::parse("ftp://x").is_err());
        assert!(CredentialReference::parse("secret://bad name").is_err());
    }

    #[test]
    fn material_renders_redacted() {
        let material = CredentialMaterial::new("sk-test-secret-123");
        assert_eq!(format!("{material:?}"), "[REDACTED]");
        assert_eq!(format!("{material}"), "[REDACTED]");
        assert_eq!(serde_json::to_string(&material).unwrap(), "\"[REDACTED]\"");
        assert!(!material.is_empty());
    }
}
