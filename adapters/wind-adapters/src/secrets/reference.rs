//! Secret references: configuration stores `secret://name` or `env://VAR`,
//! never a plaintext credential (G03-02 §5).

use crate::secrets::error::SecretError;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecretScheme {
    /// OS credential store entry.
    Secret,
    /// Environment variable (CI/smoke convenience; never durable storage).
    Env,
}

impl SecretScheme {
    pub const fn as_str(self) -> &'static str {
        match self {
            SecretScheme::Secret => "secret",
            SecretScheme::Env => "env",
        }
    }
}

/// A validated secret reference. Debug output shows only the reference, which
/// is by definition not secret material.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SecretRef {
    scheme: SecretScheme,
    name: String,
}

impl SecretRef {
    pub fn new(scheme: SecretScheme, name: impl Into<String>) -> Result<Self, SecretError> {
        let name = name.into();
        if name.is_empty() || name.len() > 128 {
            return Err(SecretError::InvalidReference(name));
        }
        if !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        {
            return Err(SecretError::InvalidReference(name));
        }
        Ok(Self { scheme, name })
    }

    /// Parse `secret://name`, `env://NAME` or a bare name (defaults to the OS
    /// credential store so existing configuration stays valid).
    pub fn parse(raw: &str) -> Result<Self, SecretError> {
        let raw = raw.trim();
        if let Some(name) = raw.strip_prefix("secret://") {
            return Self::new(SecretScheme::Secret, name);
        }
        if let Some(name) = raw.strip_prefix("env://") {
            return Self::new(SecretScheme::Env, name);
        }
        if raw.contains("://") {
            return Err(SecretError::InvalidReference(raw.to_string()));
        }
        Self::new(SecretScheme::Secret, raw)
    }

    pub fn scheme(&self) -> SecretScheme {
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

impl fmt::Display for SecretRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.as_string())
    }
}

impl std::str::FromStr for SecretRef {
    type Err = SecretError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_schemes_and_bare_names() {
        let reference = SecretRef::parse("secret://openrouter-main").unwrap();
        assert_eq!(reference.scheme(), SecretScheme::Secret);
        assert_eq!(reference.name(), "openrouter-main");

        let env = SecretRef::parse("env://OPENROUTER_API_KEY").unwrap();
        assert_eq!(env.scheme(), SecretScheme::Env);
        assert_eq!(env.as_string(), "env://OPENROUTER_API_KEY");

        let bare = SecretRef::parse("openrouter").unwrap();
        assert_eq!(bare.scheme(), SecretScheme::Secret);
    }

    #[test]
    fn rejects_invalid_references() {
        assert!(SecretRef::parse("").is_err());
        assert!(SecretRef::parse("ftp://x").is_err());
        assert!(SecretRef::parse("secret://bad name").is_err());
    }
}
