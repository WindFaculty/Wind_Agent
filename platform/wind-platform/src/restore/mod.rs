//! Restore into an isolated area with cross-store reconciliation (WA10.P4.T3/T4).
//!
//! A restore never overwrites live state in place. The snapshot is projected
//! into a separate restore root, then the caller must reconcile leases,
//! credentials, indexes and external effects before it resumes. The hard rule
//! is [`EffectReconciliation::dispatch_gate_open`]: an external effect whose
//! outcome cannot be observed is kept as `OUTCOME_UNKNOWN` and is **never**
//! blindly replayed from an old snapshot.
//!
//! The platform owns the mechanics; choosing what to reconcile is the caller's
//! job. The operation ledger is authoritative and is never rolled back.

mod error;

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub use error::RestoreError;

use crate::backup::{verify_backup, BackupManifest};
use crate::database::sha256_hex;

/// A lease the restored stores must not honour any more.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseRecord {
    pub lease_id: String,
    pub owner_generation: u64,
}

/// A lease invalidated by bumping the ownership generation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InvalidatedLease {
    pub lease_id: String,
    pub previous_generation: u64,
    pub new_generation: u64,
}

/// A credential the runtime must re-resolve after a restore (never a value).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialRef {
    pub name: String,
    pub reference: String,
}

/// Which credentials resolved again; unresolved ones block the affected work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialResolution {
    pub resolved: Vec<String>,
    pub unresolved: Vec<String>,
}

/// One index entry to rebuild from restored artifact references.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexEntry {
    pub key: String,
    pub digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexRebuildReport {
    pub rebuilt: u64,
    pub stable: u64,
}

/// An effect referenced by the operation ledger after a restore.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalEffect {
    pub operation_id: String,
}

/// What the outside world says about a previously attempted effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalObservation {
    /// The effect landed; it must not be sent again.
    Committed,
    /// The effect did not land; a re-dispatch is safe.
    Absent,
    /// The external state cannot be queried right now.
    Unknown,
}

/// Port that queries external state (email provider, publish target, ...).
pub trait ExternalProbe {
    fn observe(&self, operation_id: &str) -> ExternalObservation;
}

/// The effect reconciliation plan produced before resume.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EffectReconciliation {
    pub already_committed: Vec<String>,
    pub safe_to_dispatch: Vec<String>,
    pub hold_unknown: Vec<String>,
}

impl EffectReconciliation {
    /// The dispatch gate stays closed until no effect is ambiguous.
    pub fn dispatch_gate_open(&self) -> bool {
        self.hold_unknown.is_empty()
    }

    /// Proof obligation: no unknown effect may also be listed as safe.
    pub fn blind_replay_free(&self) -> bool {
        self.hold_unknown
            .iter()
            .all(|id| !self.safe_to_dispatch.contains(id))
    }
}

/// Reconcile effects against external state; an unobservable effect is held.
pub fn reconcile_effects(
    effects: &[ExternalEffect],
    probe: &dyn ExternalProbe,
) -> EffectReconciliation {
    let mut already_committed = Vec::new();
    let mut safe_to_dispatch = Vec::new();
    let mut hold_unknown = Vec::new();
    for effect in effects {
        match probe.observe(&effect.operation_id) {
            ExternalObservation::Committed => already_committed.push(effect.operation_id.clone()),
            ExternalObservation::Absent => safe_to_dispatch.push(effect.operation_id.clone()),
            ExternalObservation::Unknown => hold_unknown.push(effect.operation_id.clone()),
        }
    }
    EffectReconciliation {
        already_committed,
        safe_to_dispatch,
        hold_unknown,
    }
}

/// Invalidate every restored lease by bumping the ownership generation.
pub fn invalidate_leases(leases: &[LeaseRecord], new_generation: u64) -> Vec<InvalidatedLease> {
    leases
        .iter()
        .map(|lease| InvalidatedLease {
            lease_id: lease.lease_id.clone(),
            previous_generation: lease.owner_generation,
            new_generation,
        })
        .collect()
}

/// Re-resolve credential references; an empty/blank reference is unresolved.
pub fn resolve_credentials(refs: &[CredentialRef]) -> CredentialResolution {
    let mut resolved = Vec::new();
    let mut unresolved = Vec::new();
    for reference in refs {
        if reference.reference.trim().is_empty() {
            unresolved.push(reference.name.clone());
        } else {
            resolved.push(reference.name.clone());
        }
    }
    resolved.sort();
    unresolved.sort();
    CredentialResolution {
        resolved,
        unresolved,
    }
}

/// Rebuild the artifact index from restored references, deduplicating keys.
pub fn rebuild_index(entries: &[IndexEntry]) -> IndexRebuildReport {
    let mut keys: Vec<&str> = entries.iter().map(|entry| entry.key.as_str()).collect();
    keys.sort_unstable();
    keys.dedup();
    let rebuilt = keys.len() as u64;
    let stable = entries.len() as u64 - rebuilt;
    IndexRebuildReport { rebuilt, stable }
}

/// Where a restore projects the snapshot before it is activated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestorePlan {
    pub restore_id: String,
    pub target_root: PathBuf,
    pub resume: bool,
}

/// Everything a restore needs; bundled to keep the call site readable.
pub struct RestoreRequest<'a> {
    pub backup_dir: &'a Path,
    pub manifest: &'a BackupManifest,
    pub plan: &'a RestorePlan,
    pub new_owner_generation: u64,
    pub leases: &'a [LeaseRecord],
    pub credentials: &'a [CredentialRef],
    pub index_entries: &'a [IndexEntry],
    pub effects: &'a [ExternalEffect],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreReport {
    pub restore_id: String,
    pub isolated_root: String,
    pub restored_files: Vec<String>,
    pub integrity_ok: bool,
    pub invalidated_leases: Vec<InvalidatedLease>,
    pub credentials: CredentialResolution,
    pub index: IndexRebuildReport,
    pub effects: EffectReconciliation,
    pub resumed: bool,
    pub dispatch_gate_open: bool,
}

/// Restore a verified backup into an isolated root and reconcile before resume.
pub fn restore(
    request: &RestoreRequest<'_>,
    probe: &dyn ExternalProbe,
) -> Result<RestoreReport, RestoreError> {
    let verification = verify_backup(request.backup_dir, request.manifest)
        .map_err(|error| RestoreError::Verification(error.to_string()))?;
    if !verification.all_match {
        return Err(RestoreError::Integrity {
            missing: verification.missing,
            mismatched: verification.mismatched,
        });
    }

    let isolated_root = request
        .plan
        .target_root
        .join(format!("restore-{}", request.plan.restore_id));
    fs::create_dir_all(&isolated_root).map_err(|error| RestoreError::io(&isolated_root, error))?;

    let mut restored_files = Vec::new();
    for entry in &request.manifest.entries {
        let source = request.backup_dir.join(&entry.relative_path);
        let bytes = fs::read(&source).map_err(|error| RestoreError::io(&source, error))?;
        if sha256_hex(&bytes) != entry.digest {
            return Err(RestoreError::Integrity {
                missing: Vec::new(),
                mismatched: vec![entry.relative_path.clone()],
            });
        }
        let destination = isolated_root.join(&entry.relative_path);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(|error| RestoreError::io(parent, error))?;
        }
        fs::write(&destination, &bytes).map_err(|error| RestoreError::io(&destination, error))?;
        restored_files.push(entry.relative_path.clone());
    }

    let invalidated_leases = invalidate_leases(request.leases, request.new_owner_generation);
    let credentials = resolve_credentials(request.credentials);
    let index = rebuild_index(request.index_entries);
    let effects = reconcile_effects(request.effects, probe);

    let integrity_ok = true;
    let dispatch_gate_open = effects.dispatch_gate_open() && credentials.unresolved.is_empty();
    let resumed = request.plan.resume && dispatch_gate_open;

    Ok(RestoreReport {
        restore_id: request.plan.restore_id.clone(),
        isolated_root: isolated_root.display().to_string(),
        restored_files,
        integrity_ok,
        invalidated_leases,
        credentials,
        index,
        effects,
        resumed,
        dispatch_gate_open,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::{create_backup, BackupMetadata, BackupSource, ConsistencyMode, StoreKind};
    use std::collections::BTreeMap;

    struct Probe {
        answer: ExternalObservation,
    }

    impl ExternalProbe for Probe {
        fn observe(&self, _operation_id: &str) -> ExternalObservation {
            self.answer
        }
    }

    fn backup(dir: &Path, id: &str) -> (PathBuf, BackupManifest) {
        let store = dir.join("wind.db");
        fs::write(&store, b"snapshot").unwrap();
        let metadata = BackupMetadata {
            backup_id: id.to_string(),
            created_at_ms: 10,
            schema_version: 2,
            release_digest: "sha256:release".to_string(),
            event_watermarks: BTreeMap::new(),
            external_operation_refs: vec!["op-1".to_string()],
            include_secrets: false,
        };
        let receipt = create_backup(
            &[BackupSource::new(StoreKind::WindDb, &store)],
            &dir.join("backups"),
            &metadata,
            ConsistencyMode::Quiesced,
        )
        .unwrap();
        (receipt.backup_dir, receipt.manifest)
    }

    #[test]
    fn restore_invalidates_leases_and_rebuilds_the_index_in_isolation() {
        let dir = tempfile::tempdir().unwrap();
        let (backup_dir, manifest) = backup(dir.path(), "r1");
        let plan = RestorePlan {
            restore_id: "r1".to_string(),
            target_root: dir.path().join("quarantine"),
            resume: true,
        };
        let request = RestoreRequest {
            backup_dir: &backup_dir,
            manifest: &manifest,
            plan: &plan,
            new_owner_generation: 9,
            leases: &[LeaseRecord {
                lease_id: "lease-1".to_string(),
                owner_generation: 4,
            }],
            credentials: &[CredentialRef {
                name: "router".to_string(),
                reference: "env://ROUTER_KEY".to_string(),
            }],
            index_entries: &[
                IndexEntry {
                    key: "art-1".to_string(),
                    digest: "sha256:a".to_string(),
                },
                IndexEntry {
                    key: "art-1".to_string(),
                    digest: "sha256:a".to_string(),
                },
            ],
            effects: &[ExternalEffect {
                operation_id: "op-1".to_string(),
            }],
        };
        let report = restore(
            &request,
            &Probe {
                answer: ExternalObservation::Unknown,
            },
        )
        .unwrap();
        assert_eq!(report.invalidated_leases[0].new_generation, 9);
        assert_eq!(report.index.rebuilt, 1);
        assert_eq!(report.index.stable, 1);
        assert!(report.integrity_ok);
        assert!(!report.dispatch_gate_open);
        assert!(!report.resumed, "an unknown effect blocks resume");
        assert!(report.effects.blind_replay_free());
        assert!(!report.restored_files.is_empty());
    }

    #[test]
    fn an_unobservable_effect_is_never_replayed() {
        let effects = [ExternalEffect {
            operation_id: "op-unknown".to_string(),
        }];
        let plan = reconcile_effects(
            &effects,
            &Probe {
                answer: ExternalObservation::Unknown,
            },
        );
        assert!(!plan.dispatch_gate_open());
        assert!(plan.hold_unknown.contains(&"op-unknown".to_string()));
        assert!(!plan.safe_to_dispatch.contains(&"op-unknown".to_string()));
        assert!(plan.blind_replay_free());
    }

    #[test]
    fn an_absent_effect_may_be_redispatched_and_a_committed_one_is_not() {
        let effects = [
            ExternalEffect {
                operation_id: "a".to_string(),
            },
            ExternalEffect {
                operation_id: "b".to_string(),
            },
        ];
        let absent = reconcile_effects(
            &effects[..1],
            &Probe {
                answer: ExternalObservation::Absent,
            },
        );
        assert_eq!(absent.safe_to_dispatch, vec!["a".to_string()]);
        let committed = reconcile_effects(
            &effects[1..],
            &Probe {
                answer: ExternalObservation::Committed,
            },
        );
        assert_eq!(committed.already_committed, vec!["b".to_string()]);
    }

    #[test]
    fn a_tampered_backup_is_rejected_before_any_write() {
        let dir = tempfile::tempdir().unwrap();
        let (backup_dir, manifest) = backup(dir.path(), "r2");
        let file = backup_dir.join(&manifest.entries[0].relative_path);
        fs::write(&file, b"tampered").unwrap();
        let plan = RestorePlan {
            restore_id: "r2".to_string(),
            target_root: dir.path().join("quarantine"),
            resume: true,
        };
        let request = RestoreRequest {
            backup_dir: &backup_dir,
            manifest: &manifest,
            plan: &plan,
            new_owner_generation: 1,
            leases: &[],
            credentials: &[],
            index_entries: &[],
            effects: &[],
        };
        let error = restore(
            &request,
            &Probe {
                answer: ExternalObservation::Absent,
            },
        )
        .unwrap_err();
        assert!(matches!(error, RestoreError::Integrity { .. }));
        assert!(!plan.target_root.join("restore-r2").exists());
    }
}
