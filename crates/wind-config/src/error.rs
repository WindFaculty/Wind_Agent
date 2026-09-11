//! Configuration errors carry location: file, field, reason, expected and
//! actual value (G01-04 §12.3). They are produced before any runtime starts.

use std::fmt;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigErrorKind {
    Io,
    Parse,
    UnsupportedVersion,
    Validation,
    SecretDetected,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    pub kind: ConfigErrorKind,
    pub file: Option<PathBuf>,
    pub field: Option<String>,
    pub reason: String,
    pub expected: Option<String>,
    pub actual: Option<String>,
}

impl ConfigError {
    pub fn validation(field: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            kind: ConfigErrorKind::Validation,
            file: None,
            field: Some(field.into()),
            reason: reason.into(),
            expected: None,
            actual: None,
        }
    }

    pub fn parse(file: Option<PathBuf>, reason: impl Into<String>) -> Self {
        Self {
            kind: ConfigErrorKind::Parse,
            file,
            field: None,
            reason: reason.into(),
            expected: None,
            actual: None,
        }
    }

    pub fn io(file: PathBuf, reason: impl Into<String>) -> Self {
        Self {
            kind: ConfigErrorKind::Io,
            file: Some(file),
            field: None,
            reason: reason.into(),
            expected: None,
            actual: None,
        }
    }

    pub fn unsupported_version(found: u32, supported: u32) -> Self {
        Self {
            kind: ConfigErrorKind::UnsupportedVersion,
            file: None,
            field: Some("config_version".to_string()),
            reason: "unsupported configuration version".to_string(),
            expected: Some(format!("= {supported}")),
            actual: Some(found.to_string()),
        }
    }

    pub fn secret_detected(field: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            kind: ConfigErrorKind::SecretDetected,
            file: None,
            field: Some(field.into()),
            reason: reason.into(),
            expected: Some("no secret material in configuration files".to_string()),
            actual: None,
        }
    }

    pub fn with_location(mut self, file: impl Into<PathBuf>, field: impl Into<String>) -> Self {
        self.file = Some(file.into());
        self.field = Some(field.into());
        self
    }

    pub fn with_file(mut self, file: impl Into<PathBuf>) -> Self {
        self.file = Some(file.into());
        self
    }

    pub fn with_expected(mut self, expected: impl Into<String>) -> Self {
        self.expected = Some(expected.into());
        self
    }

    pub fn with_actual(mut self, actual: impl Into<String>) -> Self {
        self.actual = Some(actual.into());
        self
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let file = self
            .file
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "<defaults>".to_string());
        let field = self.field.as_deref().unwrap_or("<config>");
        write!(f, "{file}: {field}: {}", self.reason)?;
        if let Some(expected) = &self.expected {
            write!(f, "; expected: {expected}")?;
        }
        if let Some(actual) = &self.actual {
            write!(f, "; actual: {actual}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ConfigError {}

impl From<toml::de::Error> for ConfigError {
    fn from(value: toml::de::Error) -> Self {
        ConfigError::parse(None, value.to_string())
    }
}
