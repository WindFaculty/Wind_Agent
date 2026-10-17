//! Global Asset Library integration tests (desktop/02-assets).
//!
//! These exercise the real migration, the real SQLite rows and the real file
//! store over a temp workspace: import copies and hashes, filters, metadata
//! update, version accumulation with stable pins, and the delete file policy.

use std::sync::Arc;

use wind_adapters::assets::{AssetError, AssetImportRequest, AssetLibrary, AssetListQuery};
use wind_fixtures::FakeClock;
use wind_kernel::Timestamp;
use wind_platform::database::{migration, OwnerInfo, Storage, StorageOptions, StoragePaths};

fn open() -> (tempfile::TempDir, Arc<Storage>) {
    let dir = tempfile::tempdir().unwrap();
    let paths = StoragePaths::from_workspace(dir.path(), ".wind").unwrap();
    let storage = Arc::new(
        Storage::open(
            paths,
            StorageOptions::default(),
            OwnerInfo::new("asset-library-tests"),
        )
        .unwrap(),
    );
    (dir, storage)
}

fn library(storage: &Arc<Storage>) -> (AssetLibrary, Arc<FakeClock>) {
    let clock = Arc::new(FakeClock::new(
        Timestamp::parse("2026-01-01T00:00:00Z").unwrap(),
    ));
    let root = storage.paths().runtime_root().join("assets");
    (
        AssetLibrary::new(Arc::clone(storage), root, clock.clone()),
        clock,
    )
}

fn write_source(dir: &std::path::Path, name: &str, bytes: &[u8]) -> std::path::PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

fn import_file(
    lib: &AssetLibrary,
    source: &std::path::Path,
    tags: &[&str],
) -> wind_adapters::assets::AssetDetailView {
    lib.import(AssetImportRequest {
        source_path: source.to_path_buf(),
        asset_type: None,
        tags: tags.iter().map(|tag| tag.to_string()).collect(),
    })
    .unwrap()
}

#[test]
fn migration_creates_the_asset_tables_and_a_fresh_library_is_empty() {
    let (dir, storage) = open();
    assert_eq!(storage.schema_version(), migration::latest_version());
    assert!(migration::migration(17).is_some());

    let fresh = storage
        .read(|conn| {
            let count: i64 = conn
                .raw()
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'
                       AND name IN ('assets', 'asset_versions', 'asset_refs')",
                    [],
                    |row| row.get(0),
                )
                .map_err(wind_platform::database::StorageError::from)?;
            Ok(count)
        })
        .unwrap();
    assert_eq!(fresh, 3, "0019 must create the three library tables");

    let (lib, _) = library(&storage);
    assert!(lib.list(&AssetListQuery::default()).unwrap().is_empty());
    drop(storage);
    drop(dir);
}

#[test]
fn import_copies_the_bytes_hashes_them_and_records_version_one() {
    let (dir, storage) = open();
    let (lib, _) = library(&storage);
    let source = write_source(dir.path(), "mika_base_v4.fbx", b"fbx-bytes-0123456789");

    let detail = import_file(&lib, &source, &[" hero ", "hero", "season-1"]);
    assert!(detail.id.starts_with("asset-"), "{}", detail.id);
    assert_eq!(detail.name, "mika_base_v4");
    assert_eq!(detail.asset_type, "model3d");
    assert_eq!(detail.tags, vec!["hero", "season-1"], "trim + dedupe");
    assert_eq!(detail.version, 1);
    assert_eq!(
        detail.size_bytes,
        Some(b"fbx-bytes-0123456789".len() as u64)
    );
    assert_eq!(
        detail.hash,
        wind_platform::database::sha256_hex(b"fbx-bytes-0123456789")
    );
    assert_eq!(detail.format.mime_type, "model/fbx");
    assert!(detail.format.dimensions.is_none(), "no media probe today");
    assert!(detail.pins.is_empty());
    assert_eq!(detail.used_by_count, 0);
    assert_eq!(
        detail.metadata.get("source").map(String::as_str),
        source.to_str()
    );

    let stored = std::path::PathBuf::from(&detail.location);
    assert!(stored.is_file(), "the library copy must exist");
    assert_eq!(
        std::fs::read(&stored).unwrap(),
        std::fs::read(&source).unwrap()
    );
    assert!(
        stored.starts_with(storage.paths().runtime_root().join("assets")),
        "bytes live in asset storage, not in the SQLite file: {}",
        stored.display()
    );

    let list = lib.list(&AssetListQuery::default()).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, detail.id);
    assert_eq!(list[0].used_by_count, 0);
    drop(storage);
    drop(dir);
}

#[test]
fn list_filters_by_search_type_tags_and_sorts() {
    let (dir, storage) = open();
    let (lib, clock) = library(&storage);

    let hero = import_file(
        &lib,
        &write_source(dir.path(), "mika.fbx", b"a"),
        &["hero", "season-1"],
    );
    clock.advance_seconds(10);
    let key = import_file(
        &lib,
        &write_source(dir.path(), "obsidian_key.fbx", b"bb"),
        &["hero-prop"],
    );
    clock.advance_seconds(10);
    let texture = import_file(
        &lib,
        &write_source(dir.path(), "hull_panel.exr", b"cccc"),
        &["hero", "hull"],
    );
    clock.advance_seconds(10);
    let audio = import_file(
        &lib,
        &write_source(dir.path(), "theme.wav", b"ddddd"),
        &["score"],
    );

    // Default order is most recently updated first.
    let all = lib.list(&AssetListQuery::default()).unwrap();
    assert_eq!(all.len(), 4, "four assets are listed");
    assert!(all
        .windows(2)
        .all(|pair| pair[0].updated_at >= pair[1].updated_at));

    let by_name = lib
        .list(&AssetListQuery {
            sort: Some("name".to_string()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(by_name[0].name, "hull_panel");
    assert_eq!(by_name[3].name, "theme");

    let by_size = lib
        .list(&AssetListQuery {
            sort: Some("size".to_string()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(by_size[0].id, audio.id, "largest first");

    let heroes = lib
        .list(&AssetListQuery {
            search: Some("hero".to_string()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(heroes.len(), 3, "search covers name, id and tags");

    let textures = lib
        .list(&AssetListQuery {
            asset_type: Some("texture".to_string()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(textures.len(), 1);
    assert_eq!(textures[0].id, texture.id);

    let both_tags = lib
        .list(&AssetListQuery {
            tags: vec!["hero".to_string(), "hull".to_string()],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(both_tags.len(), 1);
    assert_eq!(both_tags[0].id, texture.id);

    assert_eq!(key.asset_type, "model3d");
    assert_eq!(hero.asset_type, "model3d");
    drop(storage);
    drop(dir);
}

#[test]
fn update_is_metadata_only_and_bumps_updated_at() {
    let (dir, storage) = open();
    let (lib, clock) = library(&storage);
    let source = write_source(dir.path(), "prop.fbx", b"prop-bytes");
    let before = import_file(&lib, &source, &["old"]);

    clock.advance_seconds(60);
    let after = lib
        .update(
            &before.id,
            Some("Obsidian Key".to_string()),
            Some(vec!["prop".to_string()]),
        )
        .unwrap();
    assert_eq!(after.name, "Obsidian Key");
    assert_eq!(after.tags, vec!["prop"]);
    assert!(
        after.updated_at > before.updated_at,
        "metadata update moves updated_at"
    );
    assert_eq!(
        after.version, before.version,
        "metadata-only update never bumps the version"
    );
    assert_eq!(after.hash, before.hash);
    assert_eq!(after.size_bytes, before.size_bytes);
    assert_eq!(
        std::fs::read(std::path::PathBuf::from(&after.location)).unwrap(),
        std::fs::read(&source).unwrap(),
        "update must not touch the bytes"
    );

    let blank = lib.update(&before.id, Some("   ".to_string()), None);
    assert!(matches!(blank, Err(AssetError::Invalid(_))));
    let nothing = lib.update(&before.id, None, None);
    assert!(matches!(nothing, Err(AssetError::Invalid(_))));
    let missing = lib.update("asset-nope", Some("x".to_string()), None);
    assert!(matches!(missing, Err(AssetError::NotFound(_))));
    drop(storage);
    drop(dir);
}

#[test]
fn versions_accumulate_and_pins_keep_the_version_they_named() {
    let (dir, storage) = open();
    let (lib, clock) = library(&storage);
    let v1 = write_source(dir.path(), "mika_v1.fbx", b"v1-bytes");
    let detail = import_file(&lib, &v1, &["hero"]);
    lib.pin(&detail.id, "film", "film-otr-001", 1, true)
        .unwrap();
    lib.pin(&detail.id, "project", "proj-otr", 1, false)
        .unwrap();

    clock.advance_seconds(120);
    let v2 = write_source(dir.path(), "mika_v2.fbx", b"v2-bytes-longer");
    let updated = lib
        .import_version(&detail.id, &v2, Some("retopo pass".to_string()))
        .unwrap();
    assert_eq!(updated.version, 2);
    assert_eq!(
        updated.hash,
        wind_platform::database::sha256_hex(b"v2-bytes-longer")
    );
    assert!(updated.updated_at > detail.updated_at);

    let versions = lib.versions(&detail.id).unwrap();
    assert_eq!(versions.len(), 2, "versions accumulate");
    assert_eq!(versions[0].version, 2, "newest first");
    assert_eq!(versions[1].version, 1);
    assert_eq!(
        versions[1].hash,
        wind_platform::database::sha256_hex(b"v1-bytes")
    );
    assert_eq!(versions[0].note.as_deref(), Some("retopo pass"));

    // The pin named v1 before the update and still names v1 after it.
    let pinned = lib.detail(&detail.id).unwrap();
    assert_eq!(pinned.pins.len(), 1);
    assert_eq!(pinned.pins[0].consumer, "film-otr-001");
    assert_eq!(pinned.pins[0].version, 1, "update must not move a pin");
    assert_eq!(
        pinned.used_by_count, 2,
        "a floating project ref still counts"
    );

    let usage = lib.usage(&detail.id).unwrap();
    assert_eq!(usage.len(), 2);
    assert!(usage
        .iter()
        .any(|row| row.kind == "film" && row.version == 1 && row.pinned));
    assert!(usage
        .iter()
        .any(|row| row.kind == "project" && row.version == 1 && !row.pinned));

    // Both version files still resolve.
    assert!(
        std::path::PathBuf::from(&detail.location).is_file(),
        "v1 file kept"
    );
    assert!(
        std::path::PathBuf::from(&pinned.location).is_file(),
        "v2 file present"
    );
    assert_ne!(detail.location, pinned.location);
    drop(storage);
    drop(dir);
}

#[test]
fn delete_removes_files_only_when_nothing_references_the_asset() {
    let (dir, storage) = open();
    let (lib, _) = library(&storage);

    // Unreferenced: metadata and files go together.
    let loose = import_file(&lib, &write_source(dir.path(), "loose.png", b"loose"), &[]);
    let loose_dir = storage
        .paths()
        .runtime_root()
        .join("assets")
        .join(&loose.id);
    assert!(loose_dir.is_dir());
    let deleted = lib.delete(&loose.id).unwrap();
    assert!(deleted.deleted && deleted.files_removed && !deleted.files_kept);
    assert!(!loose_dir.exists());
    assert!(matches!(
        lib.detail(&loose.id),
        Err(AssetError::NotFound(_))
    ));

    // Referenced: the row goes, the bytes stay for the pinned consumer.
    let pinned = import_file(&lib, &write_source(dir.path(), "hero.fbx", b"hero"), &[]);
    lib.pin(&pinned.id, "film", "film-otr-002", 1, true)
        .unwrap();
    let stored = std::path::PathBuf::from(&pinned.location);
    let report = lib.delete(&pinned.id).unwrap();
    assert!(report.deleted && !report.files_removed && report.files_kept);
    assert!(
        stored.is_file(),
        "a pinned consumer's file must survive the library delete"
    );
    assert!(matches!(
        lib.detail(&pinned.id),
        Err(AssetError::NotFound(_))
    ));

    // Idempotent: a second delete reports it was already gone.
    let again = lib.delete(&pinned.id).unwrap();
    assert!(!again.deleted);
    drop(storage);
    drop(dir);
}

#[test]
fn import_rejects_a_source_that_is_not_a_file() {
    let (dir, storage) = open();
    let (lib, _) = library(&storage);
    let missing = lib.import(AssetImportRequest {
        source_path: dir.path().join("nope.fbx"),
        asset_type: None,
        tags: Vec::new(),
    });
    assert!(matches!(missing, Err(AssetError::Invalid(_))));

    // A caller-supplied type that is not one of the nine is refused.
    let source = write_source(dir.path(), "thing.fbx", b"x");
    let bad_type = lib.import(AssetImportRequest {
        source_path: source,
        asset_type: Some("holodeck".to_string()),
        tags: Vec::new(),
    });
    assert!(matches!(bad_type, Err(AssetError::Invalid(_))));
    drop(storage);
    drop(dir);
}
