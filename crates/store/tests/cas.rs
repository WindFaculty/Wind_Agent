use std::fs;
use std::io::Read;

use tempfile::tempdir;
use windagent_store::{ObjectStore, ProfileRoot};

#[test]
fn put_get_and_open_round_trip_and_reuse_existing_objects() {
    let dir = tempdir().unwrap();
    let profile = ProfileRoot::new(dir.path());
    let store = ObjectStore::new(&profile);

    let hash = store.put_bytes(b"pre-image bytes").unwrap();
    assert!(store.exists(&hash));
    assert_eq!(store.get(&hash).unwrap(), b"pre-image bytes");
    let mut file = store.open(&hash).unwrap();
    let mut content = Vec::new();
    file.read_to_end(&mut content).unwrap();
    assert_eq!(content, b"pre-image bytes");

    let path = store.path_of(&hash);
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    assert_eq!(store.put_bytes(b"pre-image bytes").unwrap(), hash);
    let again = fs::metadata(&path).unwrap().modified().unwrap();
    assert_eq!(
        modified, again,
        "idempotent put must not rewrite the object"
    );

    assert_eq!(store.get(&hash).unwrap(), b"pre-image bytes");
    assert!(store.remove(&hash).unwrap());
    assert!(!store.remove(&hash).unwrap());
    assert!(!store.exists(&hash));
}

#[test]
fn put_file_streams_and_matches_put_bytes() {
    let dir = tempdir().unwrap();
    let profile = ProfileRoot::new(dir.path());
    let store = ObjectStore::new(&profile);
    let source = dir.path().join("large.bin");
    let content = vec![0x5au8; 200 * 1024];
    fs::write(&source, &content).unwrap();

    let from_file = store.put_file(&source).unwrap();
    assert_eq!(from_file, store.put_bytes(&content).unwrap());
    assert_eq!(store.get(&from_file).unwrap(), content);
}

#[test]
fn object_paths_are_sharded_by_hash_prefix() {
    let dir = tempdir().unwrap();
    let profile = ProfileRoot::new(dir.path());
    let store = ObjectStore::new(&profile);
    let hash = store.put_bytes(b"sharded").unwrap();
    let path = store.path_of(&hash);
    assert_eq!(
        path.parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy(),
        &hash.as_str()[..2]
    );
    assert_eq!(path.file_name().unwrap().to_string_lossy(), hash.as_str());
}
