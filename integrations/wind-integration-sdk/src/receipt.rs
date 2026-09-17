//! Operation receipt contract (WA05.P1.T3).
//!
//! A receipt is the durable proof of one attempt: operation/attempt identity,
//! adapter version, the external operation id, revision markers, effect status,
//! artifacts, observation time, terminal status and *safe* diagnostics (never
//! secrets, cookies or raw page text).

use serde::{Deserialize, Serialize};

use wind_kernel::Timestamp;

wind_kernel::string_enum!(
    /// Terminal status of one integration operation attempt.
    ReceiptStatus {
        Succeeded => "SUCCEEDED",
        Failed => "FAILED",
        Denied => "DENIED",
        Cancelled => "CANCELLED",
        OutcomeUnknown => "OUTCOME_UNKNOWN",
        ReconcileRequired => "RECONCILE_REQUIRED",
    }
);

wind_kernel::string_enum!(
    /// Whether an external effect was observed.
    EffectStatus {
        NoEffect => "NO_EFFECT",
        Committed => "COMMITTED",
        Reverted => "REVERTED",
        Unknown => "UNKNOWN",
    }
);

/// A reference to an artifact produced by the operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactRef {
    pub artifact_id: String,
    pub kind: String,
    #[serde(default)]
    pub media_type: Option<String>,
    #[serde(default)]
    pub hash: Option<String>,
}

impl ArtifactRef {
    pub fn new(artifact_id: impl Into<String>, kind: impl Into<String>) -> Self {
        Self {
            artifact_id: artifact_id.into(),
            kind: kind.into(),
            media_type: None,
            hash: None,
        }
    }
}

/// Diagnostics that are safe to persist and log.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SafeDiagnostics {
    pub summary: String,
    #[serde(default)]
    pub redacted: bool,
    #[serde(default)]
    pub codes: Vec<String>,
}

impl SafeDiagnostics {
    pub fn new(summary: impl Into<String>) -> Self {
        Self {
            summary: summary.into(),
            redacted: false,
            codes: Vec::new(),
        }
    }

    pub fn redacted(mut self) -> Self {
        self.redacted = true;
        self
    }
}

/// Durable receipt of one operation attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub operation_id: String,
    pub attempt_id: String,
    pub adapter_version: String,
    #[serde(default)]
    pub external_operation_id: Option<String>,
    #[serde(default)]
    pub revisions: Vec<String>,
    pub effect_status: EffectStatus,
    #[serde(default)]
    pub artifacts: Vec<ArtifactRef>,
    pub observed_at: Timestamp,
    pub status: ReceiptStatus,
    #[serde(default)]
    pub diagnostics: SafeDiagnostics,
}

impl Receipt {
    /// Whether the operation reached a terminal, non-reconcilable state.
    pub fn is_terminal(&self) -> bool {
        matches!(
            self.status,
            ReceiptStatus::Succeeded
                | ReceiptStatus::Failed
                | ReceiptStatus::Denied
                | ReceiptStatus::Cancelled
        )
    }

    /// A receipt whose effect may already be committed but is unverified.
    pub fn needs_reconcile(&self) -> bool {
        matches!(
            self.status,
            ReceiptStatus::OutcomeUnknown | ReceiptStatus::ReconcileRequired
        ) || self.effect_status == EffectStatus::Unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn receipt() -> Receipt {
        Receipt {
            operation_id: "op_1".to_string(),
            attempt_id: "att_1".to_string(),
            adapter_version: "1.0.0".to_string(),
            external_operation_id: Some("ext_1".to_string()),
            revisions: vec!["r1".to_string()],
            effect_status: EffectStatus::Committed,
            artifacts: vec![ArtifactRef::new("art_1", "file")],
            observed_at: Timestamp::parse("2026-09-18T00:00:00Z").unwrap(),
            status: ReceiptStatus::Succeeded,
            diagnostics: SafeDiagnostics::new("ok"),
        }
    }

    #[test]
    fn a_successful_receipt_is_terminal_and_settled() {
        let receipt = receipt();
        assert!(receipt.is_terminal());
        assert!(!receipt.needs_reconcile());
    }

    #[test]
    fn unknown_effect_requires_reconcile() {
        let mut unknown = receipt();
        unknown.status = ReceiptStatus::OutcomeUnknown;
        unknown.effect_status = EffectStatus::Unknown;
        assert!(unknown.needs_reconcile());
        assert!(!unknown.is_terminal());
    }

    #[test]
    fn receipt_serializes_deterministically() {
        let json = serde_json::to_string(&receipt()).unwrap();
        assert!(json.contains("2026-09-18T00:00:00Z"));
        assert!(json.contains("\"status\":\"SUCCEEDED\""));
        let roundtrip: Receipt = serde_json::from_str(&json).unwrap();
        assert_eq!(roundtrip, receipt());
    }
}
