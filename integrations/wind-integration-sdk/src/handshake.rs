//! Integration handshake and version negotiation (WA05.P1.T2).
//!
//! A handshake is exchanged once per integration instance. It carries the
//! integration/protocol/application versions, the instance identity, the
//! operations and permissions the integration supports, its resource model and
//! its health. An unsupported operation or application version fails explicitly
//! before any dispatch.

use serde::{Deserialize, Serialize};

use crate::error::IntegrationError;

/// Protocol version this SDK speaks.
pub const PROTOCOL_VERSION: u32 = 1;

/// Typed error returned by handshake negotiation.
///
/// Negotiation failures reuse the SDK's typed [`IntegrationError`] vocabulary:
/// `VersionMismatch` for a protocol mismatch, `UnsupportedApplication` for an
/// application-version mismatch, `UnsupportedOperation` for a capability the
/// integration does not advertise, `HandshakeRejected` for an unhealthy
/// integration and `InvalidManifest` for a malformed identity. This alias names
/// that contract at the handshake boundary so callers and tests can match the
/// variants directly.
pub type HandshakeError = IntegrationError;

wind_kernel::string_enum!(
    /// Integration health as reported by the integration itself.
    Health {
        Healthy => "HEALTHY",
        Degraded => "DEGRADED",
        Unavailable => "UNAVAILABLE",
    }
);

/// What one integration advertises at handshake time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IntegrationHandshake {
    pub integration_id: String,
    pub integration_version: String,
    pub protocol_version: u32,
    /// Version of the external application (browser build, desktop app).
    #[serde(default)]
    pub application_version: Option<String>,
    /// Runtime-assigned instance identity (never self-chosen by the plugin).
    pub instance_id: String,
    #[serde(default)]
    pub supported_operations: Vec<String>,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub resource_model: Vec<String>,
    pub health: Health,
}

/// What the runtime requires from an integration before dispatch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HandshakeRequirements {
    pub protocol_version: u32,
    pub min_integration_version: Option<String>,
    pub required_operations: Vec<String>,
    pub application_version: Option<String>,
    pub allow_degraded: bool,
}

impl HandshakeRequirements {
    pub fn new(protocol_version: u32) -> Self {
        Self {
            protocol_version,
            ..Self::default()
        }
    }

    pub fn requiring_operations(mut self, operations: &[&str]) -> Self {
        self.required_operations = operations.iter().map(|op| op.to_string()).collect();
        self
    }

    pub fn with_application_version(mut self, version: impl Into<String>) -> Self {
        self.application_version = Some(version.into());
        self
    }
}

impl IntegrationHandshake {
    pub fn supports_operation(&self, operation: &str) -> bool {
        self.supported_operations
            .iter()
            .any(|entry| entry == operation)
    }

    pub fn allows(&self, permission: &str) -> bool {
        self.permissions.iter().any(|entry| entry == permission)
    }

    /// Reject an incompatible integration before any dispatch.
    pub fn negotiate(&self, requirements: &HandshakeRequirements) -> Result<(), IntegrationError> {
        if self.integration_id.trim().is_empty() {
            return Err(IntegrationError::invalid_manifest(
                "<handshake>",
                "integration_id must not be empty",
            ));
        }
        if self.instance_id.trim().is_empty() {
            return Err(IntegrationError::invalid_manifest(
                "<handshake>",
                "instance_id must be assigned by the trusted runtime",
            ));
        }
        if self.protocol_version != requirements.protocol_version {
            return Err(IntegrationError::VersionMismatch {
                integration: self.integration_id.clone(),
                expected: requirements.protocol_version.to_string(),
                found: self.protocol_version.to_string(),
            });
        }
        if self.health == Health::Unavailable {
            return Err(IntegrationError::HandshakeRejected {
                integration: self.integration_id.clone(),
                reason: "integration reports UNAVAILABLE".to_string(),
            });
        }
        if self.health == Health::Degraded && !requirements.allow_degraded {
            return Err(IntegrationError::HandshakeRejected {
                integration: self.integration_id.clone(),
                reason: "integration is DEGRADED and degraded mode is not allowed".to_string(),
            });
        }
        if let (Some(required), Some(actual)) = (
            &requirements.application_version,
            &self.application_version,
        ) {
            if required != actual {
                return Err(IntegrationError::UnsupportedApplication {
                    integration: self.integration_id.clone(),
                    supported: required.clone(),
                    found: actual.clone(),
                });
            }
        }
        for operation in &requirements.required_operations {
            if !self.supports_operation(operation) {
                return Err(IntegrationError::UnsupportedOperation {
                    integration: self.integration_id.clone(),
                    operation: operation.clone(),
                });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handshake() -> IntegrationHandshake {
        IntegrationHandshake {
            integration_id: "browser".to_string(),
            integration_version: "1.0.0".to_string(),
            protocol_version: PROTOCOL_VERSION,
            application_version: Some("fixture-1".to_string()),
            instance_id: "ins_1".to_string(),
            supported_operations: vec!["browser.navigate".to_string()],
            permissions: vec!["browser.read".to_string()],
            resource_model: vec!["browser_context".to_string()],
            health: Health::Healthy,
        }
    }

    #[test]
    fn a_compatible_handshake_negotiates() {
        let requirements = HandshakeRequirements::new(PROTOCOL_VERSION)
            .requiring_operations(&["browser.navigate"])
            .with_application_version("fixture-1");
        assert!(handshake().negotiate(&requirements).is_ok());
    }

    #[test]
    fn an_unsupported_operation_is_typed() {
        let requirements =
            HandshakeRequirements::new(PROTOCOL_VERSION).requiring_operations(&["browser.submit"]);
        assert!(matches!(
            handshake().negotiate(&requirements),
            Err(IntegrationError::UnsupportedOperation { .. })
        ));
    }

    #[test]
    fn version_mismatch_and_app_mismatch_are_typed() {
        let protocol = HandshakeRequirements::new(99);
        assert!(matches!(
            handshake().negotiate(&protocol),
            Err(IntegrationError::VersionMismatch { .. })
        ));
        let app = HandshakeRequirements::new(PROTOCOL_VERSION)
            .with_application_version("fixture-2");
        assert!(matches!(
            handshake().negotiate(&app),
            Err(IntegrationError::UnsupportedApplication { .. })
        ));
    }

    #[test]
    fn unavailable_and_unexpected_degraded_are_rejected() {
        let mut unavailable = handshake();
        unavailable.health = Health::Unavailable;
        assert!(unavailable
            .negotiate(&HandshakeRequirements::new(PROTOCOL_VERSION))
            .is_err());

        let mut degraded = handshake();
        degraded.health = Health::Degraded;
        assert!(degraded
            .negotiate(&HandshakeRequirements::new(PROTOCOL_VERSION))
            .is_err());
        let tolerant = HandshakeRequirements {
            allow_degraded: true,
            ..HandshakeRequirements::new(PROTOCOL_VERSION)
        };
        assert!(degraded.negotiate(&tolerant).is_ok());
    }

    #[test]
    fn a_missing_instance_identity_is_rejected() {
        let mut bad = handshake();
        bad.instance_id = String::new();
        assert!(bad
            .negotiate(&HandshakeRequirements::new(PROTOCOL_VERSION))
            .is_err());
    }
}
