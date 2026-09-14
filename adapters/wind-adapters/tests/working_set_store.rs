//! P19.3 durable working-set store: round trip, restart revalidation and
//! corruption handling over real SQLite.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use wind_adapters::agent::working_set::StorageWorkingSetStore;
use wind_agent::ports::context_port::{ContextFileState, ContextVerification};
use wind_agent::{ContextWorkingSet, WorkingSetStore};
use wind_kernel::{SystemClock, TurnId};
use wind_platform::database::{OwnerInfo, Storage, StorageOptions, StoragePaths};

fn open(root: &Path) -> Storage {
    let paths = StoragePaths::from_workspace(root, ".wind").unwrap();
    Storage::open(paths, StorageOptions::default(), OwnerInfo::new("test")).unwrap()
}

fn store(root: &Path, storage: Arc<Storage>) -> StorageWorkingSetStore {
    StorageWorkingSetStore::new(storage, Arc::new(SystemClock), Some(root.to_path_buf()))
}

fn turn() -> TurnId {
    TurnId::new("trn_abc").unwrap()
}

fn working_set(hash: Option<String>, revision: u64) -> ContextWorkingSet {
    ContextWorkingSet {
        task: None,
        active_files: vec![
            ContextFileState::observed("fresh.txt", "read ok", false).with_hash(hash)
        ],
        active_symbols: vec!["CodingLoop::try_complete".to_string()],
        changed_files: vec![ContextFileState::observed("fresh.txt", "edited ok", true)],
        observations: Vec::new(),
        failed_verifications: vec![ContextVerification {
            verification_id: "ver_7".to_string(),
            detail: "duplicate acceptance failed".to_string(),
        }],
        resolved_questions: Vec::new(),
        unresolved_questions: vec!["which path does the duplicate take?".to_string()],
        hypotheses: vec![wind_agent::ContextHypothesis {
            statement: "the retry path re-executes".to_string(),
            confidence: 0.6,
            evidence: vec!["ev_edge_17".to_string()],
        }],
        effect_revision: revision,
    }
}

fn write_hash(root: &Path, name: &str, bytes: &[u8]) -> String {
    fs::write(root.join(name), bytes).unwrap();
    wind_workspace::sha256_hex(bytes)
}

#[test]
fn saved_working_set_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(open(dir.path()));
    let store = store(dir.path(), Arc::clone(&storage));
    let hash = write_hash(dir.path(), "fresh.txt", b"same content");
    let original = working_set(Some(hash), 4);

    store.save(&turn(), &original).unwrap();
    let loaded = store.load(&turn()).unwrap().expect("stored");
    assert_eq!(loaded.active_files, original.active_files);
    assert_eq!(loaded.changed_files, original.changed_files);
    assert_eq!(loaded.effect_revision, 4);
    assert_eq!(loaded.failed_verifications, original.failed_verifications);
    assert_eq!(loaded.unresolved_questions, original.unresolved_questions);
    assert_eq!(loaded.hypotheses, original.hypotheses);
    assert_eq!(loaded.active_symbols, original.active_symbols);

    // A second save overwrites the row (one working set per turn).
    let mut second = original.clone();
    second.effect_revision = 5;
    store.save(&turn(), &second).unwrap();
    let latest = store.load(&turn()).unwrap().expect("stored");
    assert_eq!(latest.effect_revision, 5);
}

#[test]
fn revalidation_invalidates_files_that_moved_while_suspended() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(open(dir.path()));
    let store = store(dir.path(), Arc::clone(&storage));
    let before = write_hash(dir.path(), "fresh.txt", b"before");
    let mut original = working_set(Some(before), 2);
    original.active_files.push(
        ContextFileState::observed("gone.txt", "read ok", false)
            .with_hash(Some(wind_workspace::sha256_hex(b"gone"))),
    );
    store.save(&turn(), &original).unwrap();

    // The file moved on (dirty workspace) and a second file disappeared.
    fs::write(dir.path().join("fresh.txt"), b"after").unwrap();

    let loaded = store.load(&turn()).unwrap().expect("stored");
    let paths: Vec<&str> = loaded
        .active_files
        .iter()
        .map(|file| file.path.as_str())
        .collect();
    assert!(
        !paths.contains(&"fresh.txt"),
        "a hash that moved is never current state"
    );
    assert!(
        !paths.contains(&"gone.txt"),
        "a missing file is never current state"
    );
    assert_eq!(
        loaded.unresolved_questions, original.unresolved_questions,
        "questions survive revalidation"
    );
    assert_eq!(loaded.failed_verifications.len(), 1);
}

#[test]
fn corrupt_payload_is_reported_not_guessed() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(open(dir.path()));
    let store = store(dir.path(), Arc::clone(&storage));
    let hash = write_hash(dir.path(), "fresh.txt", b"same");
    store.save(&turn(), &working_set(Some(hash), 1)).unwrap();

    storage
        .commit(|tx| {
            tx.raw()
                .execute(
                    "UPDATE working_sets SET payload = '{not json' WHERE turn_id = 'trn_abc'",
                    [],
                )
                .map_err(wind_platform::database::StorageError::from)?;
            Ok(())
        })
        .unwrap();
    let error = store.load(&turn()).unwrap_err();
    assert!(
        error.message_safe.contains("not valid JSON"),
        "the corruption must be named: {}",
        error.message_safe
    );
}

#[test]
fn a_snapshot_version_from_the_future_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(open(dir.path()));
    let store = store(dir.path(), Arc::clone(&storage));
    let hash = write_hash(dir.path(), "fresh.txt", b"same");
    store.save(&turn(), &working_set(Some(hash), 1)).unwrap();
    storage
        .commit(|tx| {
            tx.raw()
                .execute(
                    "UPDATE working_sets
                     SET schema_version = 99,
                         payload = replace(payload, '\"schema_version\":1', '\"schema_version\":99')
                     WHERE turn_id = 'trn_abc'",
                    [],
                )
                .map_err(wind_platform::database::StorageError::from)?;
            Ok(())
        })
        .unwrap();
    let error = store.load(&turn()).unwrap_err();
    assert!(error.message_safe.contains("snapshot rejected"));
}
