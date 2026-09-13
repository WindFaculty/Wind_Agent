//! Capability model (G03-01 §15).
//!
//! `UNKNOWN` is expressed by absence of a declaration, never by assuming
//! support. Moved from `wind-contracts::model` at P05.

use super::error::{ProviderError, ProviderErrorKind};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Capability names a model may declare.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ModelCapability {
    Text,
    Vision,
    Tools,
    StructuredOutput,
    Streaming,
}

impl ModelCapability {
    pub const ALL: [ModelCapability; 5] = [
        ModelCapability::Text,
        ModelCapability::Vision,
        ModelCapability::Tools,
        ModelCapability::StructuredOutput,
        ModelCapability::Streaming,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            ModelCapability::Text => "TEXT",
            ModelCapability::Vision => "VISION",
            ModelCapability::Tools => "TOOLS",
            ModelCapability::StructuredOutput => "STRUCTURED_OUTPUT",
            ModelCapability::Streaming => "STREAMING",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|cap| cap.as_str() == value)
    }
}

impl std::fmt::Display for ModelCapability {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Tri-state capability declaration. Absence resolves to
/// [`CapabilitySupport::Unknown`], which the gate treats as unsupported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CapabilitySupport {
    Supported,
    Unsupported,
    Unknown,
}

/// Explicit capability map. Ordering is stable (`BTreeMap`), so serialization
/// and diagnostics are deterministic.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ModelCapabilitySet(BTreeMap<ModelCapability, CapabilitySupport>);

impl ModelCapabilitySet {
    pub fn new() -> Self {
        Self(BTreeMap::new())
    }

    pub fn with(mut self, capability: ModelCapability, support: CapabilitySupport) -> Self {
        self.0.insert(capability, support);
        self
    }

    /// Declare a capability as verified supported.
    pub fn supported(mut self, capability: ModelCapability) -> Self {
        self.0.insert(capability, CapabilitySupport::Supported);
        self
    }

    pub fn support(&self, capability: ModelCapability) -> CapabilitySupport {
        self.0
            .get(&capability)
            .copied()
            .unwrap_or(CapabilitySupport::Unknown)
    }

    pub fn is_supported(&self, capability: ModelCapability) -> bool {
        self.support(capability) == CapabilitySupport::Supported
    }

    /// Capability gate (G03-01 §16). Unknown and unsupported both reject before
    /// any network call.
    pub fn require(&self, capabilities: &[ModelCapability]) -> Result<(), ProviderError> {
        for capability in capabilities {
            match self.support(*capability) {
                CapabilitySupport::Supported => {}
                CapabilitySupport::Unsupported => {
                    return Err(ProviderError::new(
                        ProviderErrorKind::CapabilityUnsupported,
                        format!("model does not support required capability {capability}"),
                    ))
                }
                CapabilitySupport::Unknown => {
                    return Err(ProviderError::new(
                        ProviderErrorKind::CapabilityUnsupported,
                        format!(
                            "model capability {capability} is unverified; an unknown capability is not supported"
                        ),
                    ))
                }
            }
        }
        Ok(())
    }

    pub fn iter(&self) -> impl Iterator<Item = (&ModelCapability, &CapabilitySupport)> {
        self.0.iter()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}
