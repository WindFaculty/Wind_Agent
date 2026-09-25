//! Typed SDK errors (WA05.P1 gate).
//!
//! Invalid manifests, schema mismatches and unsupported operations or
//! application versions fail explicitly *before* dispatch; the runtime never
//! guesses an API.

use thiserror::Error;

/// Version descriptor used by the handshake and negotiation errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionPair {
    pub expected: String,
    pub found: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum IntegrationError {
    #[error("invalid manifest for {integration}: {reason}")]
    InvalidManifest { integration: String, reason: String },

    #[error("schema mismatch for {tool}: {reason}")]
    SchemaMismatch { tool: String, reason: String },

    #[error("unsupported operation {operation:?} for {integration}")]
    UnsupportedOperation {
        integration: String,
        operation: String,
    },

    #[error(
        "unsupported application version {found:?} for {integration} (supported: {supported:?})"
    )]
    UnsupportedApplication {
        integration: String,
        supported: String,
        found: String,
    },

    #[error("protocol version mismatch for {integration}: expected {expected}, found {found}")]
    VersionMismatch {
        integration: String,
        expected: String,
        found: String,
    },

    #[error("handshake rejected for {integration}: {reason}")]
    HandshakeRejected { integration: String, reason: String },

    #[error("argument rejected for {tool}: {reason}")]
    InvalidArguments { tool: String, reason: String },

    #[error("duplicate catalog entry {qualified}")]
    DuplicateTool { qualified: String },

    #[error("tool {name}@{version} is not in the catalog")]
    UnknownTool { name: String, version: u32 },
}

impl IntegrationError {
    pub fn invalid_manifest(integration: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::InvalidManifest {
            integration: integration.into(),
            reason: reason.into(),
        }
    }

    pub fn schema_mismatch(tool: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::SchemaMismatch {
            tool: tool.into(),
            reason: reason.into(),
        }
    }

    pub fn invalid_arguments(tool: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::InvalidArguments {
            tool: tool.into(),
            reason: reason.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_typed_and_distinct() {
        let manifest = IntegrationError::invalid_manifest("browser", "missing name");
        let schema = IntegrationError::schema_mismatch("browser.navigate", "url required");
        assert_ne!(manifest, schema);
        assert!(manifest.to_string().contains("invalid manifest"));
        assert!(schema.to_string().contains("schema mismatch"));
    }
}
