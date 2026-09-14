//! Pure validation helpers for provider references.

use crate::configuration::error::ConfigError;

pub(super) fn require(value: Option<String>, field: &str) -> Result<String, ConfigError> {
    match value {
        Some(value) if !value.trim().is_empty() => Ok(value),
        _ => Err(ConfigError::validation(
            field,
            "is required and must not be empty",
        )),
    }
}

pub(super) fn validate_secret_ref(reference: &str, field: &str) -> Result<(), ConfigError> {
    if reference.starts_with("secret://") || reference.starts_with("env://") {
        let name = reference
            .split_once("://")
            .map(|(_, name)| name)
            .unwrap_or_default();
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        {
            return Err(ConfigError::validation(
                field,
                "invalid secret reference name",
            ));
        }
        return Ok(());
    }
    if reference.starts_with("sk-") || reference.starts_with("Bearer ") || reference.len() > 64 {
        return Err(ConfigError::secret_detected(
            field,
            "credential reference looks like a plaintext secret",
        ));
    }
    // Bare names default to the OS credential store.
    if reference
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Ok(());
    }
    Err(ConfigError::validation(
        field,
        "invalid credential reference",
    ))
}
