//! Supervisor bootstrap, integrity and safe diagnostics (WA10.P2.T4, P5.T4).
//!
//! Bootstrap verifies the artifacts it is about to run *before* it starts, so a
//! tampered or unsigned package is refused at the door. `doctor` output is
//! redacted here: a support bundle may describe paths and status codes but must
//! never leak a credential value.

use serde::{Deserialize, Serialize};
use wind_kernel::string_enum;

use crate::health::{HealthSnapshot, HealthState};

string_enum!(
    /// Outcome of one diagnostic line.
    DiagnosticStatus {
        Ok => "OK",
        Warn => "WARN",
        Fail => "FAIL",
    }
);

/// A named digest the release manifest pins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactDigest {
    pub name: String,
    pub digest: String,
}

impl ArtifactDigest {
    pub fn new(name: impl Into<String>, digest: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            digest: digest.into(),
        }
    }
}

/// One artifact comparison.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactCheck {
    pub name: String,
    pub expected: String,
    pub actual: String,
    pub matches: bool,
}

/// Integrity verdict over every pinned artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IntegrityReport {
    pub checks: Vec<ArtifactCheck>,
    pub tampered: Vec<String>,
    pub missing: Vec<String>,
    pub verified: bool,
}

/// Compare the manifest digests with the digests observed on disk. An empty
/// digest never verifies, and an artifact with no observed digest is `missing`.
pub fn verify_artifacts(expected: &[ArtifactDigest], actual: &[ArtifactDigest]) -> IntegrityReport {
    let mut checks = Vec::new();
    let mut tampered = Vec::new();
    let mut missing = Vec::new();
    for pin in expected {
        let observed = actual.iter().find(|entry| entry.name == pin.name);
        match observed {
            None => {
                missing.push(pin.name.clone());
                checks.push(ArtifactCheck {
                    name: pin.name.clone(),
                    expected: pin.digest.clone(),
                    actual: String::new(),
                    matches: false,
                });
            }
            Some(entry) => {
                let matches = !pin.digest.trim().is_empty() && pin.digest == entry.digest;
                if !matches {
                    tampered.push(pin.name.clone());
                }
                checks.push(ArtifactCheck {
                    name: pin.name.clone(),
                    expected: pin.digest.clone(),
                    actual: entry.digest.clone(),
                    matches,
                });
            }
        }
    }
    IntegrityReport {
        verified: !expected.is_empty() && tampered.is_empty() && missing.is_empty(),
        checks,
        tampered,
        missing,
    }
}

/// One redacted diagnostic line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosticEntry {
    pub name: String,
    pub status: DiagnosticStatus,
    pub detail: String,
}

/// A support bundle safe to attach to an incident.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosticReport {
    pub entries: Vec<DiagnosticEntry>,
    pub redactions: u32,
}

fn secret_like_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "secret",
        "token",
        "password",
        "passwd",
        "api_key",
        "apikey",
        "credential",
        "private_key",
        "bearer",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn secret_like_value(value: &str) -> bool {
    if value.contains("sk-") || value.contains("Bearer ") || value.contains("token=") {
        return true;
    }
    // A long run of hex/base64-ish characters is treated as key material.
    let long_run = value
        .split(|character: char| !character.is_ascii_alphanumeric())
        .any(|token| token.len() >= 32);
    long_run
}

/// Replace a credential value with `[REDACTED]`; safe values pass through.
pub fn sanitize_detail(name: &str, value: &str) -> String {
    if secret_like_name(name) || secret_like_value(value) {
        "[REDACTED]".to_string()
    } else {
        value.to_string()
    }
}

/// Build a redacted support report from raw `(name, status, detail)` tuples.
pub fn safe_diagnostics(entries: &[(String, DiagnosticStatus, String)]) -> DiagnosticReport {
    let mut redactions = 0;
    let mut report = Vec::new();
    for (name, status, detail) in entries {
        let safe = sanitize_detail(name, detail);
        if safe != *detail {
            redactions += 1;
        }
        report.push(DiagnosticEntry {
            name: name.clone(),
            status: *status,
            detail: safe,
        });
    }
    DiagnosticReport {
        entries: report,
        redactions,
    }
}

string_enum!(
    /// Why bootstrap refused to start.
    BootstrapRejection {
        IntegrityFailed => "INTEGRITY_FAILED",
        SignatureMissing => "SIGNATURE_MISSING",
        Unhealthy => "UNHEALTHY",
        NoArtifacts => "NO_ARTIFACTS",
    }
);

/// Bootstrap input: integrity, signing and a health snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BootstrapRequest {
    pub integrity: IntegrityReport,
    pub signature_required: bool,
    pub signature_present: bool,
    pub health: HealthSnapshot,
    pub max_restarts: u32,
}

/// Bootstrap outcome; `Started` carries the restart ceiling.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum BootstrapOutcome {
    Started {
        restart_ceiling: u32,
    },
    Rejected {
        code: BootstrapRejection,
        reason: String,
    },
}

impl BootstrapOutcome {
    pub fn is_started(&self) -> bool {
        matches!(self, BootstrapOutcome::Started { .. })
    }
}

/// Verify integrity/signature/health and decide whether to start.
pub fn bootstrap(request: &BootstrapRequest) -> BootstrapOutcome {
    if request.integrity.checks.is_empty() {
        return BootstrapOutcome::Rejected {
            code: BootstrapRejection::NoArtifacts,
            reason: "no artifacts were pinned in the release manifest".to_string(),
        };
    }
    if !request.integrity.verified {
        let mut reason = String::new();
        if !request.integrity.tampered.is_empty() {
            reason.push_str(&format!(
                "tampered artifacts: {}",
                request.integrity.tampered.join(", ")
            ));
        }
        if !request.integrity.missing.is_empty() {
            if !reason.is_empty() {
                reason.push_str("; ");
            }
            reason.push_str(&format!(
                "missing artifacts: {}",
                request.integrity.missing.join(", ")
            ));
        }
        return BootstrapOutcome::Rejected {
            code: BootstrapRejection::IntegrityFailed,
            reason,
        };
    }
    if request.signature_required && !request.signature_present {
        return BootstrapOutcome::Rejected {
            code: BootstrapRejection::SignatureMissing,
            reason: "the release mandates a signature but none is present".to_string(),
        };
    }
    if request.health.state == HealthState::Unhealthy {
        return BootstrapOutcome::Rejected {
            code: BootstrapRejection::Unhealthy,
            reason: format!("health is UNHEALTHY: {}", request.health.reasons.join("; ")),
        };
    }
    BootstrapOutcome::Started {
        restart_ceiling: request.max_restarts,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::health::{HealthProbe, ProbeKind};

    fn healthy() -> HealthSnapshot {
        crate::health::evaluate(&[HealthProbe::healthy("host", ProbeKind::Liveness)])
    }

    fn integrity(actual: &str) -> IntegrityReport {
        verify_artifacts(
            &[ArtifactDigest::new("wind-host.exe", "sha256:good")],
            &[ArtifactDigest::new("wind-host.exe", actual)],
        )
    }

    #[test]
    fn a_tampered_artifact_is_refused_before_start() {
        let outcome = bootstrap(&BootstrapRequest {
            integrity: integrity("sha256:tampered"),
            signature_required: false,
            signature_present: false,
            health: healthy(),
            max_restarts: 3,
        });
        assert!(!outcome.is_started());
        assert!(matches!(
            outcome,
            BootstrapOutcome::Rejected {
                code: BootstrapRejection::IntegrityFailed,
                ..
            }
        ));
    }

    #[test]
    fn a_verified_artifact_starts_with_the_restart_ceiling() {
        let outcome = bootstrap(&BootstrapRequest {
            integrity: integrity("sha256:good"),
            signature_required: true,
            signature_present: true,
            health: healthy(),
            max_restarts: 5,
        });
        assert_eq!(outcome, BootstrapOutcome::Started { restart_ceiling: 5 });
    }

    #[test]
    fn a_missing_signature_blocks_a_signed_release() {
        let outcome = bootstrap(&BootstrapRequest {
            integrity: integrity("sha256:good"),
            signature_required: true,
            signature_present: false,
            health: healthy(),
            max_restarts: 1,
        });
        assert!(matches!(
            outcome,
            BootstrapOutcome::Rejected {
                code: BootstrapRejection::SignatureMissing,
                ..
            }
        ));
    }

    #[test]
    fn diagnostics_never_leak_a_credential_value() {
        let report = safe_diagnostics(&[
            (
                "router.credential".to_string(),
                DiagnosticStatus::Ok,
                "sk-live-abcdef".to_string(),
            ),
            (
                "storage.path".to_string(),
                DiagnosticStatus::Ok,
                "C:/WindAgent/.wind".to_string(),
            ),
        ]);
        assert_eq!(report.redactions, 1);
        assert_eq!(report.entries[0].detail, "[REDACTED]");
        assert_eq!(report.entries[1].detail, "C:/WindAgent/.wind");
    }
}
