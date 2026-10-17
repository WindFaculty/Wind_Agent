//! Final-output catalog integration tests (desktop/04-projects).
//!
//! These exercise the real migration, the real SQLite rows and the real file
//! actions over a temp workspace: list filters/sorting, typed NOT_FOUND, the
//! streamed export copy, and the injected opener that keeps CI from launching
//! Explorer.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use wind_adapters::projects::{
    FolderOpener, OutputCatalog, OutputListQuery, OutputRow, ProjectError,
};
use wind_fixtures::FakeClock;
use wind_kernel::Timestamp;
use wind_platform::database::{migration, OwnerInfo, Storage, StorageOptions, StoragePaths};

/// Records every folder it is asked to open; never spawns a process.
#[derive(Debug, Default)]
struct RecordingOpener {
    opened: Mutex<Vec<PathBuf>>,
}

impl RecordingOpener {
    fn opened(&self) -> Vec<PathBuf> {
        self.opened.lock().unwrap().clone()
    }
}

impl FolderOpener for RecordingOpener {
    fn open(&self, folder: &Path) -> Result<(), ProjectError> {
        self.opened.lock().unwrap().push(folder.to_path_buf());
        Ok(())
    }
}

fn open() -> (tempfile::TempDir, Arc<Storage>) {
    let dir = tempfile::tempdir().unwrap();
    let paths = StoragePaths::from_workspace(dir.path(), ".wind").unwrap();
    let storage = Arc::new(
        Storage::open(
            paths,
            StorageOptions::default(),
            OwnerInfo::new("projects-catalog-tests"),
        )
        .unwrap(),
    );
    (dir, storage)
}

fn catalog(storage: &Arc<Storage>, workspace: &Path) -> (OutputCatalog, Arc<RecordingOpener>) {
    let clock = Arc::new(FakeClock::new(
        Timestamp::parse("2026-01-01T00:00:00Z").unwrap(),
    ));
    let opener = Arc::new(RecordingOpener::default());
    let catalog = OutputCatalog::new(
        Arc::clone(storage),
        workspace.to_path_buf(),
        clock,
        opener.clone(),
    );
    (catalog, opener)
}

fn row(workspace: &Path, id: &str, status: &str, rendered: &str, size: Option<u64>) -> OutputRow {
    OutputRow {
        output_id: id.to_string(),
        title: format!("Output {id}"),
        episode: Some("S1E1".to_string()),
        film_id: Some("film-otr-001".to_string()),
        poster_path: None,
        video_path: None,
        duration_sec: 420.0,
        width: 1920,
        height: 1080,
        fps: 24.0,
        container: "mp4".to_string(),
        status: status.to_string(),
        version: 1,
        size_bytes: size,
        rendered_at: Timestamp::parse(rendered).unwrap(),
        created_at: Timestamp::parse(rendered).unwrap(),
        output_location: workspace.join(format!("{id}.mp4")).display().to_string(),
        metadata_json: r#"{"codec":"H.264 High"}"#.to_string(),
    }
}

#[test]
fn migration_creates_the_output_catalog_and_a_fresh_catalog_is_empty() {
    let (dir, storage) = open();
    assert_eq!(storage.schema_version(), migration::latest_version());
    assert!(migration::migration(18).is_some());

    let tables = storage
        .read(|conn| {
            let count: i64 = conn
                .raw()
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'
                       AND name = 'projects_outputs'",
                    [],
                    |row| row.get(0),
                )
                .map_err(wind_platform::database::StorageError::from)?;
            Ok(count)
        })
        .unwrap();
    assert_eq!(tables, 1, "0018 must create projects_outputs");

    let indexes = storage
        .read(|conn| {
            let count: i64 = conn
                .raw()
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index'
                       AND name LIKE 'projects_outputs_%_idx'",
                    [],
                    |row| row.get(0),
                )
                .map_err(wind_platform::database::StorageError::from)?;
            Ok(count)
        })
        .unwrap();
    assert_eq!(indexes, 4, "0018 must create the four catalog indexes");

    let (catalog, _) = catalog(&storage, dir.path());
    assert!(
        catalog
            .list(&OutputListQuery::default())
            .unwrap()
            .is_empty(),
        "no producer exists yet: the catalog is honestly empty"
    );
    drop(storage);
    drop(dir);
}

#[test]
fn register_then_list_filters_by_status_and_sorts_by_date_or_size() {
    let (dir, storage) = open();
    let (catalog, _) = catalog(&storage, dir.path());

    catalog
        .register(row(
            dir.path(),
            "out-old-big",
            "READY",
            "2026-01-01T00:00:00Z",
            Some(9_000),
        ))
        .unwrap();
    catalog
        .register(row(
            dir.path(),
            "out-new-small",
            "READY",
            "2026-01-03T00:00:00Z",
            Some(10),
        ))
        .unwrap();
    catalog
        .register(row(
            dir.path(),
            "out-exporting",
            "EXPORTING",
            "2026-01-04T00:00:00Z",
            None,
        ))
        .unwrap();
    catalog
        .register(row(
            dir.path(),
            "out-failed",
            "FAILED",
            "2026-01-02T00:00:00Z",
            Some(5),
        ))
        .unwrap();

    let all = catalog.list(&OutputListQuery::default()).unwrap();
    assert_eq!(
        all.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(),
        vec![
            "out-exporting",
            "out-new-small",
            "out-failed",
            "out-old-big"
        ],
        "default order is newest render first"
    );

    let ready = catalog
        .list(&OutputListQuery {
            status: Some("ready".to_string()),
            sort: None,
        })
        .unwrap();
    assert_eq!(
        ready
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        vec!["out-new-small", "out-old-big"],
        "status filter is case-insensitive over the stored uppercase value"
    );

    let by_size = catalog
        .list(&OutputListQuery {
            status: None,
            sort: Some("size".to_string()),
        })
        .unwrap();
    assert_eq!(
        by_size
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        vec![
            "out-old-big",
            "out-new-small",
            "out-failed",
            "out-exporting"
        ],
        "largest first, and an unreported size sorts last"
    );

    // Serialization contract: camelCase and a lowercase status.
    let encoded = serde_json::to_value(&all[0]).unwrap();
    assert_eq!(encoded["sizeBytes"], serde_json::Value::Null);
    assert_eq!(encoded["status"], "exporting");
    assert_eq!(encoded["renderedAt"], 1_767_484_800_000i64);
    assert!(encoded.get("durationSec").is_some());
    drop(storage);
    drop(dir);
}

#[test]
fn detail_missing_is_a_typed_not_found() {
    let (dir, storage) = open();
    let (catalog, _) = catalog(&storage, dir.path());

    let error = catalog.detail("out-nope").unwrap_err();
    assert!(matches!(error, ProjectError::NotFound(id) if id == "out-nope"));

    catalog
        .register(row(
            dir.path(),
            "out-otr-e1-v3",
            "READY",
            "2026-01-01T00:00:00Z",
            Some(42),
        ))
        .unwrap();
    let detail = catalog.detail("out-otr-e1-v3").unwrap();
    assert_eq!(detail.summary.title, "Output out-otr-e1-v3");
    assert_eq!(detail.summary.film_id.as_deref(), Some("film-otr-001"));
    assert!(
        detail.film_source_title.is_none(),
        "no films table exists yet"
    );
    assert_eq!(
        detail.video_url, None,
        "no render available is null, never empty"
    );
    assert_eq!(
        detail.metadata.get("codec").map(String::as_str),
        Some("H.264 High")
    );
    drop(storage);
    drop(dir);
}

#[test]
fn export_copy_streams_next_to_the_output_and_never_overwrites() {
    let (dir, storage) = open();
    let (catalog, _) = catalog(&storage, dir.path());

    let source = dir.path().join("out-otr-e1-v3.mp4");
    let bytes: Vec<u8> = (0..(3 * 1024 * 1024 + 17))
        .map(|i| (i % 251) as u8)
        .collect();
    std::fs::write(&source, &bytes).unwrap();
    catalog
        .register(row(
            dir.path(),
            "out-otr-e1-v3",
            "READY",
            "2026-01-01T00:00:00Z",
            Some(bytes.len() as u64),
        ))
        .unwrap();

    let first = catalog.export("out-otr-e1-v3", "copy").unwrap();
    assert!(first.job_id.starts_with("copy-out-otr-e1-v3-"));
    let export = dir.path().join("out-otr-e1-v3-export.mp4");
    assert_eq!(
        std::fs::read(&export).unwrap(),
        bytes,
        "copy is byte-identical"
    );
    assert_eq!(
        std::fs::read(&source).unwrap(),
        bytes,
        "the source is untouched"
    );

    let second = catalog.export("out-otr-e1-v3", "copy").unwrap();
    assert!(second.job_id.starts_with("copy-out-otr-e1-v3-"));
    assert!(dir.path().join("out-otr-e1-v3-export-2.mp4").exists());
    assert_eq!(
        std::fs::read(dir.path().join("out-otr-e1-v3-export-2.mp4")).unwrap(),
        bytes
    );
    drop(storage);
    drop(dir);
}

#[test]
fn reveal_opens_the_containing_folder_through_the_injected_opener() {
    let (dir, storage) = open();
    let (catalog, opener) = catalog(&storage, dir.path());
    let folder = dir.path().join("output");
    std::fs::create_dir_all(&folder).unwrap();
    let source = folder.join("orbital_tide_e1_v3.mp4");
    std::fs::write(&source, b"render").unwrap();
    let mut entry = row(
        dir.path(),
        "out-otr-e1-v3",
        "READY",
        "2026-01-01T00:00:00Z",
        Some(6),
    );
    entry.output_location = source.display().to_string();
    catalog.register(entry).unwrap();

    let report = catalog.open_folder("out-otr-e1-v3").unwrap();
    assert!(report.opened);
    let opened = opener.opened();
    assert_eq!(opened.len(), 1);
    assert_eq!(
        opened[0],
        std::fs::canonicalize(&folder).unwrap(),
        "the opener receives the canonical containing folder"
    );

    // The export reveal target shares the same action.
    let export = catalog.export("out-otr-e1-v3", "reveal").unwrap();
    assert!(export.job_id.starts_with("reveal-out-otr-e1-v3-"));
    assert_eq!(opener.opened().len(), 2);
    drop(storage);
    drop(dir);
}

#[test]
fn paths_outside_the_workspace_are_refused() {
    let (dir, storage) = open();
    let (catalog, opener) = catalog(&storage, dir.path());

    let outside = tempfile::tempdir().unwrap();
    let outside_file = outside.path().join("stolen.mp4");
    std::fs::write(&outside_file, b"outside").unwrap();
    let mut escaped = row(
        dir.path(),
        "out-escaped",
        "READY",
        "2026-01-01T00:00:00Z",
        Some(7),
    );
    escaped.output_location = outside_file.display().to_string();
    catalog.register(escaped).unwrap();

    let open_error = catalog.open_folder("out-escaped").unwrap_err();
    assert!(
        matches!(open_error, ProjectError::OutsideWorkspace(_)),
        "{open_error:?}"
    );
    let copy_error = catalog.export("out-escaped", "copy").unwrap_err();
    assert!(
        matches!(copy_error, ProjectError::OutsideWorkspace(_)),
        "{copy_error:?}"
    );
    assert!(
        opener.opened().is_empty(),
        "nothing outside the root is opened"
    );
    assert!(
        !outside.path().join("stolen-export.mp4").exists(),
        "nothing outside the root is copied"
    );
    drop(storage);
    drop(dir);
}

#[test]
fn transcode_is_a_typed_unsupported_and_bad_targets_are_invalid() {
    let (dir, storage) = open();
    let (catalog, _) = catalog(&storage, dir.path());
    catalog
        .register(row(
            dir.path(),
            "out-otr-e1-v3",
            "READY",
            "2026-01-01T00:00:00Z",
            Some(3),
        ))
        .unwrap();

    let unsupported = catalog.export("out-otr-e1-v3", "transcode").unwrap_err();
    assert!(
        matches!(unsupported, ProjectError::Unsupported(_)),
        "{unsupported:?}"
    );

    let invalid = catalog.export("out-otr-e1-v3", "teleport").unwrap_err();
    assert!(matches!(invalid, ProjectError::Invalid(_)), "{invalid:?}");
    drop(storage);
    drop(dir);
}

#[test]
fn register_refuses_a_status_or_container_outside_the_closed_set() {
    let (dir, storage) = open();
    let (catalog, _) = catalog(&storage, dir.path());

    let mut bad_status = row(
        dir.path(),
        "out-bad-status",
        "DONE",
        "2026-01-01T00:00:00Z",
        None,
    );
    bad_status.status = "DONE".to_string();
    let error = catalog.register(bad_status).unwrap_err();
    assert!(matches!(error, ProjectError::Invalid(_)), "{error:?}");

    let mut bad_container = row(
        dir.path(),
        "out-bad-container",
        "READY",
        "2026-01-01T00:00:00Z",
        None,
    );
    bad_container.container = "avi".to_string();
    let error = catalog.register(bad_container).unwrap_err();
    assert!(matches!(error, ProjectError::Invalid(_)), "{error:?}");
    drop(storage);
    drop(dir);
}
