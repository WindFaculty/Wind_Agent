mod common;

use std::collections::HashSet;
use std::fs;
use std::time::{Duration, SystemTime};

use common::TS;
use tempfile::tempdir;
use windagent_disk::{ObjectStore, ProfileRoot};
use windagent_session_store::append_batch;
use windagent_session_store::{IndexReader, IndexWriter, delete_session, gc};
use windagent_types::{ItemId, SessionId, WorkspaceId};

fn set_modified(path: &std::path::Path, when: SystemTime) {
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_times(fs::FileTimes::new().set_modified(when))
        .unwrap();
}

fn ago(days: u64) -> SystemTime {
    SystemTime::now() - Duration::from_secs(days * 86_400)
}

#[test]
fn gc_removes_the_oldest_unpinned_objects_until_both_limits_hold() {
    let dir = tempdir().unwrap();
    let profile = ProfileRoot::new(dir.path());
    let store = ObjectStore::new(&profile);

    let old = store.put_bytes(&[b'a'; 100]).unwrap();
    let middle = store.put_bytes(&[b'b'; 100]).unwrap();
    let fresh = store.put_bytes(&[b'c'; 100]).unwrap();
    set_modified(&store.path_of(&old), ago(100));
    set_modified(&store.path_of(&middle), ago(40));

    let pinned = HashSet::from([old.clone()]);
    let report = gc(&store, &pinned, 30, 10_000).unwrap();
    assert_eq!(report.removed, vec![middle.clone()]);
    assert_eq!(report.removed_bytes, 100);
    assert_eq!(report.remaining_objects, 2);
    assert_eq!(report.remaining_bytes, 200);
    assert!(store.exists(&old), "pinned objects are never removed");
    assert!(store.exists(&fresh));

    // Size limit: 200 bytes remain, 150 allowed -> the oldest remaining object goes.
    let report = gc(&store, &HashSet::new(), 1_000, 150).unwrap();
    assert_eq!(report.removed, vec![old.clone()]);
    assert_eq!(report.remaining_objects, 1);
    assert_eq!(report.remaining_bytes, 100);
    assert!(store.exists(&fresh));
}

#[test]
fn delete_session_removes_the_log_and_index_rows_but_leaves_cas_to_gc() {
    let dir = tempdir().unwrap();
    let profile = ProfileRoot::new(dir.path());
    let session = SessionId::from("s1");
    let log_path = profile.session_log(2026, &session);
    let created = common::session_created(&session, 1, &WorkspaceId::from(common::WORKSPACE), TS);
    let message = common::user_message(&session, 2, &ItemId::from("i1"), "find me", TS + 1);
    append_batch(&log_path, &[created.clone(), message.clone()]).unwrap();

    let store = ObjectStore::new(&profile);
    let object = store.put_bytes(b"pre-image").unwrap();
    assert_eq!(object.as_str().len(), 64);

    let writer = IndexWriter::open(&profile.index_path()).unwrap();
    writer.submit(&log_path, created).unwrap();
    writer.submit(&log_path, message).unwrap();
    writer.flush().unwrap();
    {
        let reader = IndexReader::open(&profile.index_path()).unwrap();
        assert_eq!(
            reader
                .sessions(&WorkspaceId::from(common::WORKSPACE))
                .unwrap()
                .len(),
            1
        );
        assert_eq!(reader.search("find", 10).unwrap().len(), 1);
    }

    assert!(delete_session(&writer, &session).unwrap());
    writer.close().unwrap();

    assert!(!log_path.exists(), "session log must be deleted");
    let reader = IndexReader::open(&profile.index_path()).unwrap();
    assert!(
        reader
            .sessions(&WorkspaceId::from(common::WORKSPACE))
            .unwrap()
            .is_empty()
    );
    assert!(reader.turns(&session).unwrap().is_empty());
    assert!(reader.items(&session, 0, 10).unwrap().is_empty());
    assert!(reader.search("find", 10).unwrap().is_empty());
    assert!(
        store.exists(&object),
        "unreferenced CAS objects are left to gc"
    );
}
