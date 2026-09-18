//! Upgrade preconditions, draining and atomic activation (WA10.P3.T1–T4).
//!
//! The supervisor validates an update *before* it touches a live release:
//! manifest/digest, free disk, a proven backup, schema compatibility and the
//! signature policy. Running work is either drained or kept on its pinned
//! release; it is never hot-patched, and a crash at any boundary recovers to a
//! consistent release/schema pair.

use serde::{Deserialize, Serialize};
use wind_kernel::string_enum;

use crate::releases::{ReleaseManifest, ReleaseRegistry};
use crate::rollback::{attempt_activation, ActivationPhase};

string_enum!(
    /// Why an upgrade was refused before mutation.
    UpdateRejection {
        ManifestInvalid => "MANIFEST_INVALID",
        MissingBackup => "MISSING_BACKUP",
        InsufficientDisk => "INSUFFICIENT_DISK",
        DigestMismatch => "DIGEST_MISMATCH",
        SchemaIncompatible => "SCHEMA_INCOMPATIBLE",
        SignatureMissing => "SIGNATURE_MISSING",
        DrainIncomplete => "DRAIN_INCOMPLETE",
    }
);

/// Everything validated before an upgrade may start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdatePreconditions {
    pub manifest_release_id: String,
    pub current_release_digest: String,
    pub target_release_digest: String,
    pub expected_artifact_digest: String,
    pub free_bytes: u64,
    pub required_bytes: u64,
    pub backup_present: bool,
    pub current_schema: u64,
    pub target_schema: u64,
    pub schema_compatible: bool,
    pub signature_required: bool,
    pub signature_present: bool,
    pub drain_complete: bool,
}

/// The precondition verdict; a rejection always carries the first cause.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateCheck {
    pub ok: bool,
    pub rejection: Option<UpdateRejection>,
    pub reason: String,
}

fn reject(code: UpdateRejection, reason: impl Into<String>) -> UpdateCheck {
    UpdateCheck {
        ok: false,
        rejection: Some(code),
        reason: reason.into(),
    }
}

/// Validate an upgrade. The order is intentional: cheap identity checks first,
/// destructive preconditions (backup/disk) before any schema decision.
pub fn check_preconditions(request: &UpdatePreconditions) -> UpdateCheck {
    if request.manifest_release_id.trim().is_empty()
        || request.target_release_digest.trim().is_empty()
        || request.expected_artifact_digest.trim().is_empty()
    {
        return reject(
            UpdateRejection::ManifestInvalid,
            "release manifest is missing an id or digest",
        );
    }
    if request.expected_artifact_digest != request.target_release_digest {
        return reject(
            UpdateRejection::DigestMismatch,
            "the manifest does not match the artifact the user accepted",
        );
    }
    if request.signature_required && !request.signature_present {
        return reject(
            UpdateRejection::SignatureMissing,
            "the release mandates a signature but none is present",
        );
    }
    if !request.backup_present {
        return reject(
            UpdateRejection::MissingBackup,
            "no verified backup precedes the upgrade",
        );
    }
    if request.free_bytes < request.required_bytes {
        return reject(
            UpdateRejection::InsufficientDisk,
            format!(
                "need {} bytes but only {} are free",
                request.required_bytes, request.free_bytes
            ),
        );
    }
    if request.current_schema != request.target_schema && !request.schema_compatible {
        return reject(
            UpdateRejection::SchemaIncompatible,
            format!(
                "schema {} -> {} is not proven compatible",
                request.current_schema, request.target_schema
            ),
        );
    }
    if !request.drain_complete {
        return reject(
            UpdateRejection::DrainIncomplete,
            "running work has not drained and cannot be kept pinned",
        );
    }
    UpdateCheck {
        ok: true,
        rejection: None,
        reason: format!("upgrade to {} passed preconditions", request.current_schema),
    }
}

/// Work that exists at upgrade time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunningWork {
    pub work_id: String,
    pub pinned_release_digest: String,
    /// Whether the work can finish under the new release.
    pub compatible_with_target: bool,
    /// Whether the work can be drained promptly.
    pub drainable: bool,
}

string_enum!(
    /// How running work is handled across an activation.
    DrainMode {
        Drain => "DRAIN",
        KeepPinned => "KEEP_PINNED",
    }
);

/// What happened to each running unit across an upgrade.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrainReport {
    pub drained: Vec<String>,
    pub kept_pinned: Vec<String>,
    pub blocked: Vec<String>,
}

impl DrainReport {
    pub fn is_complete(&self) -> bool {
        self.blocked.is_empty()
    }

    pub fn pins(&self) -> Vec<String> {
        self.kept_pinned.clone()
    }
}

/// Drain compatible work, keep the rest on its pinned release, and block only
/// work that can neither drain nor run under the target.
pub fn drain_or_pin(work: &[RunningWork], mode: DrainMode) -> DrainReport {
    let mut report = DrainReport {
        drained: Vec::new(),
        kept_pinned: Vec::new(),
        blocked: Vec::new(),
    };
    for unit in work {
        match mode {
            DrainMode::KeepPinned => report.kept_pinned.push(unit.work_id.clone()),
            DrainMode::Drain if unit.drainable => report.drained.push(unit.work_id.clone()),
            DrainMode::Drain if unit.compatible_with_target => {
                report.kept_pinned.push(unit.work_id.clone())
            }
            DrainMode::Drain => report.blocked.push(unit.work_id.clone()),
        }
    }
    report
}

string_enum!(
    /// Upgrade boundaries a crash can land on.
    UpdatePhase {
        Download => "DOWNLOAD",
        Verify => "VERIFY",
        Migrate => "MIGRATE",
        Activate => "ACTIVATE",
        Health => "HEALTH",
        Committed => "COMMITTED",
    }
);

impl UpdatePhase {
    fn activation_phase(self) -> ActivationPhase {
        match self {
            UpdatePhase::Download => ActivationPhase::Preflight,
            UpdatePhase::Verify => ActivationPhase::Snapshot,
            UpdatePhase::Migrate => ActivationPhase::MigrateSchema,
            UpdatePhase::Activate => ActivationPhase::Activate,
            UpdatePhase::Health => ActivationPhase::Verify,
            UpdatePhase::Committed => ActivationPhase::Committed,
        }
    }
}

/// Observable result of an upgrade attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateOutcome {
    pub committed: bool,
    pub crash_phase: Option<UpdatePhase>,
    pub active_release_digest: Option<String>,
    pub schema: u64,
    /// Work kept on its old release because it could not be drained.
    pub kept_pinned: Vec<String>,
    pub note: String,
}

/// Apply an upgrade. A crash at `crash_at` restores the last-good release and
/// schema through the shared activation path; running work keeps its pin.
pub fn apply_update(
    registry: &mut ReleaseRegistry,
    candidate: ReleaseManifest,
    drain: &DrainReport,
    crash_at: Option<UpdatePhase>,
) -> UpdateOutcome {
    if !drain.is_complete() {
        return UpdateOutcome {
            committed: false,
            crash_phase: None,
            active_release_digest: registry.stable_digest().map(str::to_string),
            schema: registry.stable_schema().unwrap_or(candidate.schema_version),
            kept_pinned: drain.pins(),
            note: format!(
                "upgrade blocked: {} running unit(s) can neither drain nor run under the target",
                drain.blocked.len()
            ),
        };
    }
    let attempt = attempt_activation(
        registry,
        candidate,
        crash_at.map(UpdatePhase::activation_phase),
    );
    UpdateOutcome {
        committed: attempt.committed,
        crash_phase: crash_at.filter(|_| !attempt.committed),
        active_release_digest: attempt.stable_release,
        schema: attempt.schema,
        kept_pinned: drain.pins(),
        note: attempt.note,
    }
}

string_enum!(
    /// What uninstall does with user data.
    DataPolicy {
        Keep => "KEEP",
        Remove => "REMOVE",
    }
);

/// Uninstall plan. Binaries are always removed; data and backups are not
/// removed unless the user chose `Remove`, and backups additionally require an
/// explicit opt-in so they are never silently deleted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UninstallPlan {
    pub remove_binaries: bool,
    pub remove_data: bool,
    pub remove_backups: bool,
    pub note: String,
}

impl UninstallPlan {
    pub fn default_keep() -> Self {
        uninstall_plan(DataPolicy::Keep, false)
    }
}

pub fn uninstall_plan(policy: DataPolicy, explicit_backup_removal: bool) -> UninstallPlan {
    match policy {
        DataPolicy::Keep => UninstallPlan {
            remove_binaries: true,
            remove_data: false,
            remove_backups: false,
            note: "binaries removed; workspace data, backups and logs are kept".to_string(),
        },
        DataPolicy::Remove => UninstallPlan {
            remove_binaries: true,
            remove_data: true,
            remove_backups: explicit_backup_removal,
            note: if explicit_backup_removal {
                "binaries, data and backups removed at explicit user request".to_string()
            } else {
                "binaries and data removed; backups kept unless explicitly removed".to_string()
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preconditions() -> UpdatePreconditions {
        UpdatePreconditions {
            manifest_release_id: "rel-2".to_string(),
            current_release_digest: "sha256:r1".to_string(),
            target_release_digest: "sha256:r2".to_string(),
            expected_artifact_digest: "sha256:r2".to_string(),
            free_bytes: 10_000,
            required_bytes: 5_000,
            backup_present: true,
            current_schema: 1,
            target_schema: 2,
            schema_compatible: true,
            signature_required: true,
            signature_present: true,
            drain_complete: true,
        }
    }

    fn candidate() -> ReleaseManifest {
        ReleaseManifest {
            release_id: "rel-2".to_string(),
            candidate_id: "cand-2".to_string(),
            candidate_digest: "sha256:cand-2".to_string(),
            artifact_digest: "sha256:r2".to_string(),
            parent_release_digest: Some("sha256:cand-1".to_string()),
            schema_version: 2,
            rollback_compatible: true,
        }
    }

    fn stable_r1() -> ReleaseManifest {
        ReleaseManifest {
            release_id: "rel-1".to_string(),
            candidate_id: "cand-1".to_string(),
            candidate_digest: "sha256:cand-1".to_string(),
            artifact_digest: "sha256:r1".to_string(),
            parent_release_digest: None,
            schema_version: 1,
            rollback_compatible: true,
        }
    }

    #[test]
    fn missing_backup_and_insufficient_disk_are_rejected() {
        let mut request = preconditions();
        request.backup_present = false;
        assert_eq!(
            check_preconditions(&request).rejection,
            Some(UpdateRejection::MissingBackup)
        );
        let mut request = preconditions();
        request.free_bytes = 1;
        assert_eq!(
            check_preconditions(&request).rejection,
            Some(UpdateRejection::InsufficientDisk)
        );
    }

    #[test]
    fn a_crash_during_migration_restores_the_last_good_release_and_schema() {
        let mut registry = ReleaseRegistry::new();
        registry.select_stable(stable_r1());
        let outcome = apply_update(
            &mut registry,
            candidate(),
            &DrainReport {
                drained: vec![],
                kept_pinned: vec!["task-1".to_string()],
                blocked: vec![],
            },
            Some(UpdatePhase::Migrate),
        );
        assert!(!outcome.committed);
        assert_eq!(outcome.crash_phase, Some(UpdatePhase::Migrate));
        assert_eq!(outcome.schema, 1);
        assert_eq!(registry.stable_digest(), Some("sha256:cand-1"));
        assert_eq!(outcome.kept_pinned, vec!["task-1".to_string()]);
    }

    #[test]
    fn a_clean_upgrade_commits_atomically() {
        let mut registry = ReleaseRegistry::new();
        registry.select_stable(stable_r1());
        let outcome = apply_update(
            &mut registry,
            candidate(),
            &DrainReport {
                drained: vec!["task-0".to_string()],
                kept_pinned: vec![],
                blocked: vec![],
            },
            None,
        );
        assert!(outcome.committed);
        assert_eq!(outcome.schema, 2);
        assert_eq!(registry.stable_digest(), Some("sha256:cand-2"));
    }

    #[test]
    fn work_that_can_neither_drain_nor_run_under_target_blocks_the_upgrade() {
        let drain = drain_or_pin(
            &[RunningWork {
                work_id: "task-9".to_string(),
                pinned_release_digest: "sha256:r1".to_string(),
                compatible_with_target: false,
                drainable: false,
            }],
            DrainMode::Drain,
        );
        assert!(!drain.is_complete());
        let mut registry = ReleaseRegistry::new();
        registry.select_stable(stable_r1());
        let outcome = apply_update(&mut registry, candidate(), &drain, None);
        assert!(!outcome.committed);
        assert_eq!(registry.stable_digest(), Some("sha256:cand-1"));
    }

    #[test]
    fn uninstall_never_silently_deletes_backups() {
        let plan = uninstall_plan(DataPolicy::Keep, false);
        assert!(!plan.remove_data);
        assert!(!plan.remove_backups);
        let aggressive = uninstall_plan(DataPolicy::Remove, false);
        assert!(aggressive.remove_data);
        assert!(!aggressive.remove_backups);
        let explicit = uninstall_plan(DataPolicy::Remove, true);
        assert!(explicit.remove_backups);
    }
}
