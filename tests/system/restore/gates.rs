//! WA10 restore gate matrix (WA10-T02 / S14).
//!
//! Restoring an old snapshot never blindly replays an external effect whose
//! outcome cannot be observed. Leases are invalidated, the index is rebuilt and
//! resume waits until the external state is reconciled — the snapshot is never
//! trusted as "the external world did not change".

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use wind_platform::{
    create_backup, reconcile_effects, restore, verify_backup, BackupMetadata, BackupSource,
    ConsistencyMode, CredentialRef, ExternalEffect, ExternalObservation, ExternalProbe, IndexEntry,
    LeaseRecord, RestorePlan, RestoreRequest, StoreKind,
};

struct Probe(ExternalObservation);

impl ExternalProbe for Probe {
    fn observe(&self, _operation_id: &str) -> ExternalObservation {
        self.0
    }
}

fn make_backup(dir: &Path) -> (PathBuf, wind_platform::BackupManifest) {
    let store = dir.join("wind.db");
    fs::write(&store, b"wind store snapshot").unwrap();
    let artifact_refs = dir.join("artifact-refs.json");
    fs::write(&artifact_refs, br#"{"art-1":"sha256:a"}"#).unwrap();
    let metadata = BackupMetadata {
        backup_id: "wa10-t02".to_string(),
        created_at_ms: 1_000,
        schema_version: 3,
        release_digest: "sha256:release".to_string(),
        event_watermarks: BTreeMap::from([("turns".to_string(), 10)]),
        external_operation_refs: vec!["op-publish-1".to_string()],
        include_secrets: false,
    };
    let receipt = create_backup(
        &[
            BackupSource::new(StoreKind::WindDb, &store),
            BackupSource::new(StoreKind::ArtifactRefs, &artifact_refs),
        ],
        &dir.join("backups"),
        &metadata,
        ConsistencyMode::Quiesced,
    )
    .unwrap();
    (receipt.backup_dir, receipt.manifest)
}

/// WA10-T02 / S14 — an external effect sent after the backup but before the
/// crash is unobservable: it is held, not blindly replayed.
#[test]
fn wa10_t02_restore_holds_an_unknown_external_effect_instead_of_replaying_it() {
    let dir = tempfile::tempdir().unwrap();
    let (backup_dir, manifest) = make_backup(dir.path());
    assert!(verify_backup(&backup_dir, &manifest).unwrap().all_match);

    let plan = RestorePlan {
        restore_id: "t02".to_string(),
        target_root: dir.path().join("quarantine"),
        resume: true,
    };
    let request = RestoreRequest {
        backup_dir: &backup_dir,
        manifest: &manifest,
        plan: &plan,
        new_owner_generation: 99,
        leases: &[
            LeaseRecord {
                lease_id: "worker-1".to_string(),
                owner_generation: 3,
            },
            LeaseRecord {
                lease_id: "capture-1".to_string(),
                owner_generation: 4,
            },
        ],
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
            IndexEntry {
                key: "art-2".to_string(),
                digest: "sha256:b".to_string(),
            },
        ],
        // op-publish-1 was dispatched after the backup; its outcome is unknown.
        effects: &[ExternalEffect {
            operation_id: "op-publish-1".to_string(),
        }],
    };
    let report = restore(&request, &Probe(ExternalObservation::Unknown)).unwrap();

    assert!(report.integrity_ok);
    assert!(!report.dispatch_gate_open, "unknown effect closes the gate");
    assert!(!report.resumed, "resume waits for reconciliation");
    assert_eq!(
        report.effects.hold_unknown,
        vec!["op-publish-1".to_string()]
    );
    assert!(report.effects.safe_to_dispatch.is_empty());
    assert!(
        report.effects.blind_replay_free(),
        "an unknown effect can never be in the dispatch set"
    );

    // Leases from the old generation are all invalidated.
    assert_eq!(report.invalidated_leases.len(), 2);
    assert!(report
        .invalidated_leases
        .iter()
        .all(|lease| lease.new_generation == 99 && lease.previous_generation != 99));

    // The artifact index is rebuilt from restored references.
    assert_eq!(report.index.rebuilt, 2);
    assert_eq!(report.index.stable, 1);

    // Credentials are re-resolved; the restored snapshot exists in isolation.
    assert_eq!(report.credentials.resolved, vec!["router".to_string()]);
    assert!(Path::new(&report.isolated_root).is_dir());
    assert!(!report.restored_files.is_empty());

    // A separate observation path: committed effects are never re-sent, and
    // absent effects may be safely redispatched.
    let committed = reconcile_effects(
        &[ExternalEffect {
            operation_id: "op-publish-1".to_string(),
        }],
        &Probe(ExternalObservation::Committed),
    );
    assert_eq!(
        committed.already_committed,
        vec!["op-publish-1".to_string()]
    );
    assert!(committed.safe_to_dispatch.is_empty());

    let absent = reconcile_effects(
        &[ExternalEffect {
            operation_id: "op-publish-1".to_string(),
        }],
        &Probe(ExternalObservation::Absent),
    );
    assert_eq!(absent.safe_to_dispatch, vec!["op-publish-1".to_string()]);
}
