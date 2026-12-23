//! `change.note.*`: notes pinned to a file or a passage of it.
//!
//! Notes live in one SQLite file of the profile. A line anchor is captured
//! from the file as it is now; when a file changes, `relocate` follows the
//! anchor and `note.updated` is published for the ones that moved or got lost.
//! A quote taken on an HTML preview page carries a selector: the page finds it
//! again itself, so the host leaves such a note alone.

use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use windagent_api_v4::error::{ApiError, ErrorCode, ErrorDetails};
use windagent_api_v4::ns::change::{
    ChangeNote, ChangeNoteAdd, ChangeNoteAddParams, ChangeNoteDelete, ChangeNoteDeleteParams,
    ChangeNoteList, ChangeNoteListParams, ChangeNoteListResult, ChangeNoteResolve,
    ChangeNoteResolveParams, ChangeNoteUpdate, ChangeNoteUpdateParams, NoteAnchor,
};
use windagent_api_v4::ns::workspace::{WorkspaceEvent, WorkspaceTopic};
use windagent_api_v4::value::{ChangeNoteId, Empty, LineRange, SafeU64, TextQuote};
use windagent_note::{
    Anchor, Error as StoreError, LineAnchor, ListQuery, NewNote, Note, NoteStore,
    TextQuote as StoredQuote,
};
use windagent_protocol::v3;
use windagent_rpc::Router;
use windagent_workspace::Workspace;

use super::{Bridge, Result, convert, error};
use crate::rpc::HostEvent;

/// The note store of a host; one file of the profile. A change is published
/// while the store is locked, so events leave in the order of the writes.
pub struct Notes(Mutex<NoteStore>);

impl Notes {
    pub fn open(profile: &Path) -> io::Result<Self> {
        std::fs::create_dir_all(profile)?;
        let store = NoteStore::open(profile.join("notes.sqlite")).map_err(io::Error::other)?;
        Ok(Self(Mutex::new(store)))
    }

    fn lock(&self) -> MutexGuard<'_, NoteStore> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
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
pub async fn project(bridge: &Bridge, event: &HostEvent) {
    let HostEvent::Workspace(notification) = event else {
        return;
    };
    let paths: &[String] = match &notification.update {
        v3::WorkspaceUpdate::FilesChanged { paths, .. } => paths,
        v3::WorkspaceUpdate::ExternalChangeDetected { paths } => paths,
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
        &v3::WorkspaceId::from(params.workspace_id.as_str()),
        &params.path,
        "Tệp có thể chứa bí mật nên không ghi chú được.",
    )
    .await?;
    let text = file_text(bridge, params.workspace_id.as_str(), &params.path).await;
    if text.is_none() {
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
    let anchor = captured_anchor(&params.anchor, text.as_deref())?;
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
    let anchor = match &params.anchor {
        Some(NoteAnchor::Line { .. }) => {
            let (workspace_id, path) = locate_note(bridge, params.note_id.as_str())?;
            let text = file_text(bridge, &workspace_id, &path).await;
            let anchor = params
                .anchor
                .as_ref()
                .ok_or_else(|| error::internal("anchor"))?;
            Some(captured_anchor(anchor, text.as_deref())?)
        }
        Some(anchor) => Some(captured_anchor(anchor, None)?),
        None => None,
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
    let watermark = bridge
        .hub
        .watermark::<WorkspaceTopic>(Some(params.workspace_id.as_str()));
    let items = {
        let store = bridge.notes.lock();
        store
            .list(&ListQuery {
                workspace_id: params.workspace_id.0,
                path: params.path,
                change_id: params.change_id.map(|id| id.0),
            })
            .map_err(store_error)?
            .into_iter()
            .map(change_note)
            .collect()
    };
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

/// Text of a workspace file as it is now, or `None` when it is not a file
/// inside the workspace.
async fn file_text(bridge: &Bridge, workspace_id: &str, path: &str) -> Option<String> {
    let state = Arc::clone(&bridge.state);
    let workspace_id = v3::WorkspaceId::from(workspace_id);
    let actor = crate::rpc::handlers::require_workspace(&state, &workspace_id)
        .await
        .ok()?;
    let workspace = Arc::clone(&actor.workspace);
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || read_workspace_text(&workspace, &path))
        .await
        .ok()
        .flatten()
}

/// `Some(text)` for a readable text file inside the workspace; binary bytes
/// are read lossily, a missing file is `None`.
fn read_workspace_text(workspace: &Workspace, path: &str) -> Option<String> {
    let resolved = windagent_workspace::resolve(workspace, path, None).ok()?;
    if resolved.outside || !resolved.absolute.is_file() {
        return None;
    }
    std::fs::read(&resolved.absolute)
        .ok()
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

async fn relocate(bridge: &Bridge, workspace_id: &str, paths: &[String]) {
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
    let Some(actor) = bridge.state.workspace(&v3::WorkspaceId::from(workspace_id)) else {
        return;
    };
    let workspace = Arc::clone(&actor.workspace);
    let now = now_ms();
    let mut seen = std::collections::HashSet::new();
    for note in found {
        if !seen.insert(note.note_id.clone()) {
            continue;
        }
        // Text selected on an HTML page: the page finds it again itself.
        if matches!(&note.anchor, Anchor::Quote(quote) if quote.selector.is_some()) {
            continue;
        }
        let workspace = Arc::clone(&workspace);
        let path = note.path.clone();
        let text = tokio::task::spawn_blocking(move || {
            read_workspace_text(&workspace, &path).unwrap_or_default()
        })
        .await
        .unwrap_or_default();
        let store = bridge.notes.lock();
        match store.relocate(&note.note_id, &text, now) {
            Ok(relocation) if relocation.changed => {
                let updated = change_note(relocation.note);
                publish_updated(bridge, &updated);
            }
            Ok(_) => {}
            Err(error) => eprintln!("windagent-runtime-host: api v4: note relocate: {error}"),
        }
    }
}
