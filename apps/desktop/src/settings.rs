//! Settings: model profile, budget, privacy, channel and secret hand-off
//! (WA03.P4.T3).
//!
//! Secrets are never stored by the shell or the renderer. [`SecretInput`] has
//! no `Clone`/`Serialize`, redacts its `Debug` output and zeroes its buffer on
//! drop; the only way to move a secret is to hand it to a [`SecretSink`] (the
//! OS credential store in production).

use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrivacyMode {
    LocalOnly,
    ProviderAllowed,
}

impl PrivacyMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            PrivacyMode::LocalOnly => "local_only",
            PrivacyMode::ProviderAllowed => "provider_allowed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingsModel {
    /// Model profile / selected model; `None` keeps the host selection.
    pub model_profile: Option<String>,
    /// Explicit budget in USD. Never inferred from an old account.
    pub budget_usd: Option<f64>,
    pub privacy_mode: PrivacyMode,
    /// Control channel name the desktop connects to.
    pub channel: String,
}

impl Default for SettingsModel {
    fn default() -> Self {
        Self {
            model_profile: None,
            budget_usd: None,
            privacy_mode: PrivacyMode::LocalOnly,
            channel: "default".to_string(),
        }
    }
}

impl SettingsModel {
    pub fn validate(&self) -> Result<(), SettingsError> {
        if self.channel.trim().is_empty() {
            return Err(SettingsError::BlankChannel);
        }
        if let Some(profile) = &self.model_profile {
            if profile.trim().is_empty() {
                return Err(SettingsError::BlankModelProfile);
            }
        }
        if let Some(budget) = self.budget_usd {
            if !budget.is_finite() || budget < 0.0 {
                return Err(SettingsError::InvalidBudget(budget));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum SettingsError {
    #[error("channel must not be blank")]
    BlankChannel,
    #[error("model profile must not be blank when set")]
    BlankModelProfile,
    #[error("budget must be a finite, non-negative number (got {0})")]
    InvalidBudget(f64),
}

/// A secret in transit. Deliberately not `Clone`/`Serialize` and redacted in
/// `Debug`; zeroed on drop.
pub struct SecretInput {
    value: String,
}

impl SecretInput {
    pub fn new(value: impl Into<String>) -> Self {
        Self {
            value: value.into(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.value.is_empty()
    }

    /// Consume the input and return the secret to the sink.
    pub fn into_secret(mut self) -> String {
        std::mem::take(&mut self.value)
    }
}

impl fmt::Debug for SecretInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretInput(<redacted>)")
    }
}

impl Drop for SecretInput {
    fn drop(&mut self) {
        // Best-effort zeroization of the owned buffer.
        unsafe {
            for byte in self.value.as_bytes_mut() {
                *byte = 0;
            }
        }
    }
}

/// Where a secret actually lands (OS credential store, keyring, ...).
pub trait SecretSink {
    fn store(&mut self, name: &str, secret: SecretInput) -> Result<(), String>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_validation_is_explicit() {
        assert_eq!(
            SettingsModel {
                channel: "  ".to_string(),
                ..SettingsModel::default()
            }
            .validate(),
            Err(SettingsError::BlankChannel)
        );
        assert_eq!(
            SettingsModel {
                budget_usd: Some(-1.0),
                ..SettingsModel::default()
            }
            .validate(),
            Err(SettingsError::InvalidBudget(-1.0))
        );
        assert!(SettingsModel {
            model_profile: Some("openrouter/glm".to_string()),
            budget_usd: Some(5.0),
            privacy_mode: PrivacyMode::ProviderAllowed,
            channel: "default".to_string(),
        }
        .validate()
        .is_ok());
    }

    #[test]
    fn secret_debug_is_redacted_and_value_survives_until_handoff() {
        let secret = SecretInput::new("sk-super-secret");
        let rendered = format!("{secret:?}");
        assert!(!rendered.contains("sk-super-secret"));
        assert!(rendered.contains("redacted"));
        assert_eq!(secret.into_secret(), "sk-super-secret");
    }
}
