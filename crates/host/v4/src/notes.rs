//! `change.note.*`: notes pinned to a file or a passage of it.
//!
//! Notes live in one SQLite file of the profile. A line anchor is captured
//! from the file as it is now; when a file changes, `relocate` follows the
//! anchor and `note.updated` is published for the ones that moved or got lost.
//! A quote taken on an HTML preview page carries a selector: the page finds it
//! again itself, so the host leaves such a note alone.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use sha2::{Digest, Sha256};
use windagent_api_v4::error::{ApiError, ErrorCode, ErrorDetails};
use windagent_api_v4::ns::change::{
    ChangeNote, ChangeNoteAdd, ChangeNoteAddParams, ChangeNoteDelete, ChangeNoteDeleteParams,
    ChangeNoteList, ChangeNoteListParams, ChangeNoteListResult, ChangeNoteResolve,
    ChangeNoteResolveParams, ChangeNoteUpdate, ChangeNoteUpdateParams, NoteAnchor,
};
use windagent_api_v4::ns::workspace::{WorkspaceEvent, WorkspaceTopic};
use windagent_api_v4::value::{ChangeNoteId, Empty, LineRange, SafeU64, TextQuote};
use windagent_disk::Sha256Hex;
use windagent_events::AnyEvent;
use windagent_note::{
    Anchor, Error as StoreError, FileMark, LineAnchor, ListQuery, NewNote, Note, NoteStore,
    TextQuote as StoredQuote,
};
use windagent_rpc::Router;

use super::{Bridge, Result, convert, error};

/// The note store of a host; one file of the profile. A change is published
/// while the store is locked, so events leave in the order of the writes.
pub struct Notes {
    store: Mutex<NoteStore>,
    /// Serialises checking files and relocating notes, so one change of a
    /// file is not followed twice at the same time.
    files: tokio::sync::Mutex<()>,
}

impl Notes {
    pub fn open(profile: &Path) -> io::Result<Self> {
        std::fs::create_dir_all(profile)?;
        let store = NoteStore::open(profile.join("notes.sqlite")).map_err(io::Error::other)?;
        Ok(Self {
            store: Mutex::new(store),
            files: tokio::sync::Mutex::default(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, NoteStore> {
        self.store.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub fn register(router: &mut Router<Bridge>) {
    router
        .handle::<ChangeNoteAdd, _, _>(|bridge, params| async move { add(&bridge, params).await });
    router.handle::<ChangeNoteUpdate, _, _>(|bridge, params| async move {
        update(&bridge, params).await
    });
    router.handle::<ChangeNoteResolve, _, _>(|bridge, params| async move {
        resolve(&bridge, params).await
    });
    router.handle::<ChangeNoteDelete, _, _>(|bridge, params| async move {
        delete(&bridge, params).await
    });
    router.handle::<ChangeNoteList, _, _>(
        |bridge, params| async move { list(&bridge, params).await },
    );
}

/// After the workspace projection: follows notes of files that changed.
pub async fn project(bridge: &Bridge, event: &AnyEvent) {
    let Some(notification) = event.get::<windagent_workspace_api::WorkspaceUpdateNotification>()
    else {
        return;
    };
    let paths: &[String] = match &notification.update {
        windagent_workspace_api::WorkspaceUpdate::FilesChanged { paths, .. } => paths,
        windagent_workspace_api::WorkspaceUpdate::ExternalChangeDetected { paths } => paths,
        _ => return,
    };
    relocate(bridge, notification.workspace_id.as_str(), paths).await;
}

async fn add(bridge: &Bridge, params: ChangeNoteAddParams) -> Result<ChangeNote> {
    if params.body.trim().is_empty() {
        return Err(error::invalid(
            "body",
            "Nội dung ghi chú không được để trống.",
        ));
    }
    validate_anchor(&params.anchor)?;
    // A line anchor keeps the text of its lines.
    super::file::reject_secret(
        bridge,
        &windagent_types::WorkspaceId::from(params.workspace_id.as_str()),
        &params.path,
        "Tệp có thể chứa bí mật nên không ghi chú được.",
    )
    .await?;
    let file = read_workspace_file(bridge, params.workspace_id.as_str(), &params.path).await;
    if file.is_none() {
        let mut known = false;
        if let Some(change_id) = &params.change_id {
            let change = super::change::load(bridge, change_id.as_str(), None).await?;
            known = change.files.iter().any(|file| {
                file.path == params.path || file.old_path.as_deref() == Some(params.path.as_str())
            });
        }
        if !known {
            return Err(file_not_found(&params.path));
        }
    }
    let anchor = captured_anchor(&params.anchor, file.as_ref().map(|file| file.text.as_str()))?;
    let mark = file.map(|file| file.mark).unwrap_or_else(missing_mark);
    let now = now_ms();
    let store = bridge.notes.lock();
    let stored = store
        .add(
            NewNote {
                workspace_id: params.workspace_id.0,
                change_id: params.change_id.map(|id| id.0),
                path: params.path,
                anchor,
                body: params.body,
            },
            now,
        )
        .map_err(store_error)?;
    if let Err(error) = store.set_file_mark(&stored.note_id, &mark) {
        eprintln!("windagent-runtime-host: api v4: note file mark: {error}");
    }
    let note = change_note(stored);
    bridge.hub.publish::<WorkspaceTopic>(
        Some(note.workspace_id.as_str()),
        &WorkspaceEvent::NoteAdded(note.clone()),
    );
    Ok(note)
}

async fn update(bridge: &Bridge, params: ChangeNoteUpdateParams) -> Result<ChangeNote> {
    if let Some(body) = &params.body
        && body.trim().is_empty()
    {
        return Err(error::invalid(
            "body",
            "Nội dung ghi chú không được để trống.",
        ));
    }
    if let Some(anchor) = &params.anchor {
        validate_anchor(anchor)?;
    }
    let (anchor, mark) = match &params.anchor {
        Some(anchor @ NoteAnchor::Line { .. }) => {
            let (workspace_id, path) = locate_note(bridge, params.note_id.as_str())?;
            let file = read_workspace_file(bridge, &workspace_id, &path).await;
            let captured = captured_anchor(anchor, file.as_ref().map(|file| file.text.as_str()))?;
            let mark = file.map(|file| file.mark).unwrap_or_else(missing_mark);
            (Some(captured), Some(mark))
        }
        Some(anchor) => (Some(captured_anchor(anchor, None)?), None),
        None => (None, None),
    };
    let now = now_ms();
    let store = bridge.notes.lock();
    let stored = store
        .update(
            params.note_id.as_str(),
            params.expected_revision.map(SafeU64::get),
            params.body,
            anchor,
            now,
        )
        .map_err(store_error)?;
    if let Some(mark) = mark
        && let Err(error) = store.set_file_mark(&stored.note_id, &mark)
    {
        eprintln!("windagent-runtime-host: api v4: note file mark: {error}");
    }
    let note = change_note(stored);
    publish_updated(bridge, &note);
    Ok(note)
}

async fn resolve(bridge: &Bridge, params: ChangeNoteResolveParams) -> Result<ChangeNote> {
    let now = now_ms();
    let store = bridge.notes.lock();
    let stored = store
        .resolve(
            params.note_id.as_str(),
            params.expected_revision.map(SafeU64::get),
            params.resolved,
            now,
        )
        .map_err(store_error)?;
    let note = change_note(stored);
    publish_updated(bridge, &note);
    Ok(note)
}

async fn delete(bridge: &Bridge, params: ChangeNoteDeleteParams) -> Result<Empty> {
    let store = bridge.notes.lock();
    let removed = store
        .delete(
            params.note_id.as_str(),
            params.expected_revision.map(SafeU64::get),
        )
        .map_err(store_error)?;
    bridge.hub.publish::<WorkspaceTopic>(
        Some(removed.workspace_id.as_str()),
        &WorkspaceEvent::NoteDeleted {
            note_id: ChangeNoteId::from(removed.note_id),
        },
    );
    Ok(Empty {})
}

async fn list(bridge: &Bridge, params: ChangeNoteListParams) -> Result<ChangeNoteListResult> {
    // Taken before the files are read, so a later change is sent again.
    let watermark = bridge
        .hub
        .watermark::<WorkspaceTopic>(Some(params.workspace_id.as_str()));
    refresh(bridge, params.workspace_id.as_str()).await;
    let store = bridge.notes.lock();
    let items = store
        .list(&ListQuery {
            workspace_id: params.workspace_id.0,
            path: params.path,
            change_id: params.change_id.map(|id| id.0),
        })
        .map_err(store_error)?
        .into_iter()
        .map(change_note)
        .collect();
    Ok(ChangeNoteListResult { items, watermark })
}

fn publish_updated(bridge: &Bridge, note: &ChangeNote) {
    bridge.hub.publish::<WorkspaceTopic>(
        Some(note.workspace_id.as_str()),
        &WorkspaceEvent::NoteUpdated(note.clone()),
    );
}

fn validate_anchor(anchor: &NoteAnchor) -> Result<()> {
    match anchor {
        NoteAnchor::Line { range } => {
            if range.start_line.get() < 1 || range.end_line.get() < range.start_line.get() {
                return Err(error::invalid("anchor.range", "Khoảng dòng không hợp lệ."));
            }
            Ok(())
        }
        NoteAnchor::Quote { quote } => {
            if quote.exact.trim().is_empty() {
                return Err(error::invalid(
                    "anchor.quote.exact",
                    "Đoạn trích không được để trống.",
                ));
            }
            Ok(())
        }
    }
}

fn captured_anchor(anchor: &NoteAnchor, text: Option<&str>) -> Result<Anchor> {
    validate_anchor(anchor)?;
    Ok(match anchor {
        NoteAnchor::Line { range } => Anchor::Line(LineAnchor::capture(
            text.unwrap_or_default(),
            windagent_note::LineRange {
                start_line: range.start_line.get(),
                end_line: range.end_line.get(),
            },
        )),
        NoteAnchor::Quote { quote } => Anchor::Quote(StoredQuote {
            exact: quote.exact.clone(),
            prefix: quote.prefix.clone(),
            suffix: quote.suffix.clone(),
            selector: quote.selector.clone(),
        }),
    })
}

fn change_note(note: Note) -> ChangeNote {
    ChangeNote {
        note_id: note.note_id.into(),
        workspace_id: note.workspace_id.into(),
        change_id: note.change_id.map(Into::into),
        path: note.path,
        anchor: match note.anchor {
            Anchor::Line(line) => NoteAnchor::Line {
                range: LineRange {
                    start_line: SafeU64::new(line.range.start_line),
                    end_line: SafeU64::new(line.range.end_line),
                },
            },
            Anchor::Quote(quote) => NoteAnchor::Quote {
                quote: TextQuote {
                    exact: quote.exact,
                    prefix: quote.prefix,
                    suffix: quote.suffix,
                    selector: quote.selector,
                },
            },
        },
        body: note.body,
        resolved: note.resolved,
        outdated: note.outdated,
        revision: SafeU64::new(note.revision),
        created_ms: convert::time(i64::try_from(note.created_ms).unwrap_or(i64::MAX)),
        updated_ms: convert::time(i64::try_from(note.updated_ms).unwrap_or(i64::MAX)),
    }
}

fn store_error(error: StoreError) -> ApiError {
    match error {
        StoreError::NotFound => ApiError::new(ErrorCode::NotFound, "Không tìm thấy ghi chú."),
        StoreError::Conflict { actual, .. } => ApiError::new(
            ErrorCode::Conflict,
            "Ghi chú đã được sửa ở nơi khác. Đọc lại rồi thử tiếp.",
        )
        .with_details(ErrorDetails {
            current_revision: Some(SafeU64::new(actual)),
            ..ErrorDetails::default()
        }),
        other => error::internal(other),
    }
}

fn file_not_found(path: &str) -> ApiError {
    ApiError::new(ErrorCode::NotFound, "Không tìm thấy tệp để ghi chú.").with_details(
        ErrorDetails {
            path: Some(path.to_owned()),
            ..ErrorDetails::default()
        },
    )
}

fn now_ms() -> u64 {
    u64::try_from(convert::now_ms()).unwrap_or(0)
}

/// Finds a note by id across the known workspaces; only the workspace and the
/// path are needed, to read the file when a line anchor is replaced.
fn locate_note(bridge: &Bridge, note_id: &str) -> Result<(String, String)> {
    let store = bridge.notes.lock();
    for record in bridge.state.records() {
        let workspace_id = record.workspace_id.as_str().to_owned();
        let Ok(notes) = store.list(&ListQuery {
            workspace_id: workspace_id.clone(),
            path: None,
            change_id: None,
        }) else {
            continue;
        };
        if let Some(note) = notes.into_iter().find(|note| note.note_id == note_id) {
            return Ok((note.workspace_id, note.path));
        }
    }
    Err(ApiError::new(
        ErrorCode::NotFound,
        "Không tìm thấy ghi chú.",
    ))
}

/// A workspace file as it is now, with the fingerprint saved for its notes.
struct NoteFile {
    text: String,
    mark: FileMark,
}

fn missing_mark() -> FileMark {
    FileMark {
        size: 0,
        mtime_ns: 0,
        hash: None,
    }
}

/// Root of a known workspace, from its registry record: reading a note's file
/// must work while the workspace is not open, and must not open it.
fn workspace_root(bridge: &Bridge, workspace_id: &str) -> Option<PathBuf> {
    bridge
        .state
        .record(&windagent_types::WorkspaceId::from(workspace_id))
        .map(|record| PathBuf::from(record.root))
}

fn clean_relative(path: &str) -> Option<PathBuf> {
    if path.is_empty() || path.contains(['\\', ':']) || path.chars().any(char::is_control) {
        return None;
    }
    let mut relative = PathBuf::new();
    for segment in path.split('/') {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.ends_with(['.', ' '])
            || windagent_platform::fs::is_device_name(segment)
        {
            return None;
        }
        relative.push(segment);
    }
    Some(relative)
}

fn mtime_ns(metadata: &std::fs::Metadata) -> i64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| i64::try_from(duration.as_nanos()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

enum DiskState {
    Present { size: u64, mtime_ns: i64 },
    Missing,
}

/// Size and modification time alone, without opening the file to read it.
fn disk_state(root: &Path, path: &str) -> DiskState {
    let Some(relative) = clean_relative(path) else {
        return DiskState::Missing;
    };
    match std::fs::symlink_metadata(root.join(relative)) {
        Ok(metadata) if metadata.is_file() => DiskState::Present {
            size: metadata.len(),
            mtime_ns: mtime_ns(&metadata),
        },
        _ => DiskState::Missing,
    }
}

/// Reads a file inside the workspace and fingerprints it; `None` when the
/// path is not a regular file under the root.
fn read_note_file(root: &Path, path: &str) -> Option<NoteFile> {
    let relative = clean_relative(path)?;
    let root_final = windagent_platform::fs::final_path(root).ok()?;
    let final_path = windagent_platform::fs::final_path(&root.join(relative)).ok()?;
    windagent_workspace::paths::relative_under(&root_final, &final_path)?;
    let metadata = std::fs::metadata(&final_path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let bytes = std::fs::read(&final_path).ok()?;
    let hash = Sha256Hex::from_digest(&Sha256::digest(&bytes))
        .as_str()
        .to_owned();
    Some(NoteFile {
        text: String::from_utf8_lossy(&bytes).into_owned(),
        mark: FileMark {
            size: metadata.len(),
            mtime_ns: mtime_ns(&metadata),
            hash: Some(hash),
        },
    })
}

async fn read_workspace_file(bridge: &Bridge, workspace_id: &str, path: &str) -> Option<NoteFile> {
    let root = workspace_root(bridge, workspace_id)?;
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || read_note_file(&root, &path))
        .await
        .ok()
        .flatten()
}

/// Text selected on an HTML preview page: the page finds it again itself.
fn on_page(note: &Note) -> bool {
    matches!(&note.anchor, Anchor::Quote(quote) if quote.selector.is_some())
}

fn set_mark(store: &NoteStore, note_id: &str, mark: &FileMark) {
    if let Err(error) = store.set_file_mark(note_id, mark) {
        eprintln!("windagent-runtime-host: api v4: note file mark: {error}");
    }
}

/// Follows the notes of a workspace whose files changed while their change
/// event was missed (the host was shut down, or the workspace was not open).
/// A file whose size and modification time are those last saved is not read;
/// when they moved, its hash tells whether the content really changed.
async fn refresh(bridge: &Bridge, workspace_id: &str) {
    let _sync = bridge.notes.files.lock().await;
    let notes = {
        let store = bridge.notes.lock();
        match store.list(&ListQuery {
            workspace_id: workspace_id.to_owned(),
            path: None,
            change_id: None,
        }) {
            Ok(notes) => notes,
            Err(error) => {
                eprintln!("windagent-runtime-host: api v4: note list: {error}");
                return;
            }
        }
    };
    if notes.is_empty() {
        return;
    }
    let Some(root) = workspace_root(bridge, workspace_id) else {
        return;
    };
    let now = now_ms();
    for note in notes {
        if on_page(&note) {
            continue;
        }
        let mark = {
            let store = bridge.notes.lock();
            store.file_mark(&note.note_id).ok().flatten()
        };
        let state = disk_state(&root, &note.path);
        if let Some(mark) = &mark {
            match (&state, &mark.hash) {
                (DiskState::Missing, None) => continue,
                (DiskState::Present { size, mtime_ns }, Some(_))
                    if mark.size == *size && mark.mtime_ns == *mtime_ns =>
                {
                    continue;
                }
                _ => {}
            }
        }
        let root_copy = root.clone();
        let path = note.path.clone();
        let file = tokio::task::spawn_blocking(move || read_note_file(&root_copy, &path))
            .await
            .ok()
            .flatten();
        let new_mark = file
            .as_ref()
            .map(|file| file.mark.clone())
            .unwrap_or_else(missing_mark);
        // Only the modification time moved; the content is the one already
        // placed, so saving the new time avoids reading the file again.
        if mark.as_ref().is_some_and(|mark| mark.hash == new_mark.hash) {
            let store = bridge.notes.lock();
            set_mark(&store, &note.note_id, &new_mark);
            continue;
        }
        let text = file.map(|file| file.text).unwrap_or_default();
        let store = bridge.notes.lock();
        match store.relocate(&note.note_id, &text, now) {
            Ok(relocation) => {
                set_mark(&store, &note.note_id, &new_mark);
                if relocation.changed {
                    publish_updated(bridge, &change_note(relocation.note));
                }
            }
            Err(error) => eprintln!("windagent-runtime-host: api v4: note relocate: {error}"),
        }
    }
}

async fn relocate(bridge: &Bridge, workspace_id: &str, paths: &[String]) {
    let _sync = bridge.notes.files.lock().await;
    let mut found: Vec<Note> = Vec::new();
    {
        let store = bridge.notes.lock();
        for path in paths {
            match store.list(&ListQuery {
                workspace_id: workspace_id.to_owned(),
                path: Some(path.clone()),
                change_id: None,
            }) {
                Ok(notes) => found.extend(notes),
                Err(error) => {
                    eprintln!("windagent-runtime-host: api v4: note list: {error}");
                    return;
                }
            }
        }
    }
    if found.is_empty() {
        return;
    }
    let Some(root) = workspace_root(bridge, workspace_id) else {
        return;
    };
    let now = now_ms();
    let mut seen = std::collections::HashSet::new();
    for note in found {
        if !seen.insert(note.note_id.clone()) || on_page(&note) {
            continue;
        }
        let root_copy = root.clone();
        let path = note.path.clone();
        let file = tokio::task::spawn_blocking(move || read_note_file(&root_copy, &path))
            .await
            .ok()
            .flatten();
        let text = file
            .as_ref()
            .map(|file| file.text.clone())
            .unwrap_or_default();
        let mark = file.map(|file| file.mark).unwrap_or_else(missing_mark);
        let store = bridge.notes.lock();
        match store.relocate(&note.note_id, &text, now) {
            Ok(relocation) => {
                set_mark(&store, &note.note_id, &mark);
                if relocation.changed {
                    publish_updated(bridge, &change_note(relocation.note));
                }
            }
            Err(error) => eprintln!("windagent-runtime-host: api v4: note relocate: {error}"),
        }
    }
}
