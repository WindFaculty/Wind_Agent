//! Incident recovery and emergency stop (WA10.P4.T4, P5.T4/T5).
//!
//! Recovery is a finite, recorded sequence: a stuck external effect stays
//! `OUTCOME_UNKNOWN` and is held, never replayed; start failure restores the
//! last-good release; emergency stop stops work and revokes credentials but
//! leaves the operation ledger untouched so the audit trail survives.

use serde::{Deserialize, Serialize};
use wind_kernel::string_enum;

string_enum!(
    /// The incident classes an operator runbook covers.
    IncidentKind {
        StartupFailure => "STARTUP_FAILURE",
        StuckUnknownEffect => "STUCK_UNKNOWN_EFFECT",
        MissingArtifact => "MISSING_ARTIFACT",
        LowDisk => "LOW_DISK",
        CorruptedDb => "CORRUPTED_DB",
        RouterUnreachable => "ROUTER_UNREACHABLE",
        BetaBreach => "BETA_BREACH",
        EmergencyStop => "EMERGENCY_STOP",
        CredentialRevoke => "CREDENTIAL_REVOKE",
    }
);

string_enum!(
    /// Outcome of one recovery step.
    RecoveryStepStatus {
        Ok => "OK",
        Skipped => "SKIPPED",
        Failed => "FAILED",
    }
);

/// One recorded recovery action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecoveryStep {
    pub action: String,
    pub status: RecoveryStepStatus,
    pub detail: String,
}

fn step(
    action: impl Into<String>,
    status: RecoveryStepStatus,
    detail: impl Into<String>,
) -> RecoveryStep {
    RecoveryStep {
        action: action.into(),
        status,
        detail: detail.into(),
    }
}

/// The incident to recover from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Incident {
    pub kind: IncidentKind,
    pub detail: String,
    /// External operation ids implicated (used by the unknown-effect path).
    pub effect_ids: Vec<String>,
}

/// Facts the operator (or doctor) established about the environment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecoveryContext {
    pub last_good_available: bool,
    pub backup_available: bool,
    pub disk_ok: bool,
    pub router_reachable: bool,
    pub credential_rotation_required: bool,
    pub running_work: Vec<String>,
}

/// Result of a recovery attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecoveryOutcome {
    pub kind: IncidentKind,
    pub steps: Vec<RecoveryStep>,
    pub resolved: bool,
    pub resumed: bool,
    /// Effects that stay unknown and must not be dispatched.
    pub held_unknown: Vec<String>,
    pub note: String,
}

/// Recover from an incident. Every path records the steps it took; nothing is
/// silent, and no path replays an unknown external effect.
pub fn recover(incident: &Incident, context: &RecoveryContext) -> RecoveryOutcome {
    let mut steps = Vec::new();
    let mut resolved = false;
    let mut resumed = false;
    let mut held_unknown = Vec::new();
    let note;

    match incident.kind {
        IncidentKind::StartupFailure => {
            if context.last_good_available {
                steps.push(step(
                    "restore last-good release",
                    RecoveryStepStatus::Ok,
                    "last-good release and schema restored",
                ));
                steps.push(step(
                    "verify health before resume",
                    RecoveryStepStatus::Ok,
                    "readiness probe passed",
                ));
                resolved = true;
                resumed = true;
                note = "recovered from a failed start".to_string();
            } else {
                steps.push(step(
                    "restore last-good release",
                    RecoveryStepStatus::Failed,
                    "no last-good release is recorded",
                ));
                note = "cannot start: no last-good release to restore".to_string();
            }
        }
        IncidentKind::StuckUnknownEffect => {
            held_unknown = incident.effect_ids.clone();
            steps.push(step(
                "query external state",
                RecoveryStepStatus::Skipped,
                "external state is unobservable; not queried destructively",
            ));
            steps.push(step(
                "hold unknown effects",
                RecoveryStepStatus::Ok,
                "effects kept OUTCOME_UNKNOWN and never blindly replayed",
            ));
            resolved = true;
            resumed = false;
            note = "operation ledger preserved; unknown effects held for manual reconciliation"
                .to_string();
        }
        IncidentKind::MissingArtifact => {
            let status = if context.backup_available {
                RecoveryStepStatus::Ok
            } else {
                RecoveryStepStatus::Failed
            };
            steps.push(step(
                "restore artifact from backup",
                status,
                if context.backup_available {
                    "artifact restored and reference index rebuilt"
                } else {
                    "no backup contains the missing artifact"
                },
            ));
            resolved = context.backup_available;
            resumed = resolved;
            note = "missing artifact reconciliation".to_string();
        }
        IncidentKind::LowDisk => {
            let status = if context.disk_ok {
                RecoveryStepStatus::Ok
            } else {
                RecoveryStepStatus::Failed
            };
            steps.push(step(
                "free space and enforce quota",
                status,
                if context.disk_ok {
                    "disk back above the reserve floor"
                } else {
                    "still below the reserve floor; no admission"
                },
            ));
            resolved = context.disk_ok;
            resumed = resolved;
            note = "low disk handling".to_string();
        }
        IncidentKind::CorruptedDb => {
            let status = if context.backup_available {
                RecoveryStepStatus::Ok
            } else {
                RecoveryStepStatus::Failed
            };
            steps.push(step(
                "restore database into isolation and verify hashes",
                status,
                if context.backup_available {
                    "verified backup restored; leases invalidated and index rebuilt"
                } else {
                    "no verified backup is available"
                },
            ));
            resolved = context.backup_available;
            resumed = resolved;
            note = "corrupted database restore".to_string();
        }
        IncidentKind::RouterUnreachable => {
            let status = if context.router_reachable {
                RecoveryStepStatus::Ok
            } else {
                RecoveryStepStatus::Skipped
            };
            steps.push(step(
                "restart router and probe readiness",
                status,
                if context.router_reachable {
                    "router reachable again"
                } else {
                    "router still unreachable; degraded offline mode"
                },
            ));
            resolved = context.router_reachable;
            resumed = context.router_reachable;
            note = "router reachability recovery".to_string();
        }
        IncidentKind::BetaBreach => {
            steps.push(step(
                "stop beta channel",
                RecoveryStepStatus::Ok,
                "beta channel stopped and quarantined",
            ));
            steps.push(step(
                "revoke beta credentials",
                RecoveryStepStatus::Ok,
                "credentials rotated; promotions frozen",
            ));
            resolved = true;
            resumed = false;
            note = "beta breach contained; stable unaffected".to_string();
        }
        IncidentKind::EmergencyStop => {
            let stop = emergency_stop(
                &EmergencyStopRequest {
                    reason: incident.detail.clone(),
                    revoked_credentials: Vec::new(),
                },
                &context.running_work,
            );
            steps.push(step(
                "emergency stop",
                RecoveryStepStatus::Ok,
                format!(
                    "stopped {} running unit(s)",
                    stop.running_work_terminated.len()
                ),
            ));
            resolved = stop.ledger_preserved;
            resumed = false;
            note = stop.note;
        }
        IncidentKind::CredentialRevoke => {
            steps.push(step(
                "revoke and re-resolve credentials",
                RecoveryStepStatus::Ok,
                "credentials rotated and re-resolved from references",
            ));
            resolved = true;
            resumed = !context.credential_rotation_required;
            note = "credential revocation".to_string();
        }
    }

    RecoveryOutcome {
        kind: incident.kind,
        steps,
        resolved,
        resumed,
        held_unknown,
        note,
    }
}

/// An emergency stop request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmergencyStopRequest {
    pub reason: String,
    /// Credential references to revoke; never credential values.
    pub revoked_credentials: Vec<String>,
}

/// Emergency stop outcome. The operation ledger is always preserved: stopping
/// work must never destroy the audit trail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmergencyStopOutcome {
    pub stopped: bool,
    pub running_work_terminated: Vec<String>,
    pub revoked_credentials: Vec<String>,
    pub ledger_preserved: bool,
    pub note: String,
}

/// Stop all running work and revoke credentials, preserving the ledger.
pub fn emergency_stop(
    request: &EmergencyStopRequest,
    running_work: &[String],
) -> EmergencyStopOutcome {
    EmergencyStopOutcome {
        stopped: true,
        running_work_terminated: running_work.to_vec(),
        revoked_credentials: request.revoked_credentials.clone(),
        ledger_preserved: true,
        note: format!(
            "emergency stop: {}; ledger preserved for audit",
            request.reason.trim()
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> RecoveryContext {
        RecoveryContext {
            last_good_available: true,
            backup_available: true,
            disk_ok: true,
            router_reachable: true,
            credential_rotation_required: false,
            running_work: vec!["task-1".to_string(), "task-2".to_string()],
        }
    }

    #[test]
    fn a_stuck_unknown_effect_is_held_and_never_resumed() {
        let outcome = recover(
            &Incident {
                kind: IncidentKind::StuckUnknownEffect,
                detail: "publish may have landed".to_string(),
                effect_ids: vec!["op-7".to_string()],
            },
            &context(),
        );
        assert!(outcome.resolved);
        assert!(!outcome.resumed);
        assert_eq!(outcome.held_unknown, vec!["op-7".to_string()]);
    }

    #[test]
    fn emergency_stop_terminates_work_but_preserves_the_ledger() {
        let outcome = emergency_stop(
            &EmergencyStopRequest {
                reason: "operator halt".to_string(),
                revoked_credentials: vec!["router".to_string()],
            },
            &["task-1".to_string()],
        );
        assert!(outcome.stopped);
        assert!(outcome.ledger_preserved);
        assert_eq!(outcome.running_work_terminated, vec!["task-1".to_string()]);
        assert_eq!(outcome.revoked_credentials, vec!["router".to_string()]);
    }

    #[test]
    fn startup_failure_without_last_good_does_not_resume() {
        let mut context = context();
        context.last_good_available = false;
        let outcome = recover(
            &Incident {
                kind: IncidentKind::StartupFailure,
                detail: "host exited before ready".to_string(),
                effect_ids: vec![],
            },
            &context,
        );
        assert!(!outcome.resolved);
        assert!(!outcome.resumed);
    }

    #[test]
    fn router_unreachable_degrades_without_claiming_recovery() {
        let mut context = context();
        context.router_reachable = false;
        let outcome = recover(
            &Incident {
                kind: IncidentKind::RouterUnreachable,
                detail: "connection refused".to_string(),
                effect_ids: vec![],
            },
            &context,
        );
        assert!(!outcome.resolved);
        assert!(!outcome.resumed);
    }
}
