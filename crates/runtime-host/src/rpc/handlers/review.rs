//! `review/note.*` handlers (TASK-ORCH-018): durable line notes on a ChangeSet
//! diff, anchored by line text plus context and relocated when the diff moves.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use sha2::{Digest, Sha256};
use windagent_protocol::v3::{
    ChangeSetId, ErrorCode, REVIEW_NOTE_ADD, REVIEW_NOTE_DELETE, REVIEW_NOTE_LIST,
    REVIEW_NOTE_RESOLVE, REVIEW_NOTE_UPDATE, ReviewNote, ReviewNoteAddParams, ReviewNoteAddResult,
    ReviewNoteDeleteParams, ReviewNoteDeleteResult, ReviewNoteId, ReviewNoteListParams,
    ReviewNoteListResult, ReviewNoteResolveParams, ReviewNoteResolveResult, ReviewNoteSide,
    ReviewNoteUpdateParams, ReviewNoteUpdateResult, SafeU64, SessionId,
};
use windagent_store::cas::Sha256Hex;
use windagent_store::eventlog::{ReviewNoteEvent, ReviewNoteReceipt};
use windagent_workspace::paths::path_string;
use windagent_workspace::review_notes::{make_anchor, relocate_anchor};
use windagent_workspace::{ChangeSetOp, StoredChangeSet};

use super::changeset::find_stored;
use super::{HandlerResult, HostContext, parse, to_value};
use crate::actors::WorkspaceActor;
use crate::rpc::Router;
use crate::state::HostState;

/// Serialises review-note mutations inside one host so the receipt check and
/// the event append happen without an interleaved duplicate request.
static NOTE_MUTATION_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(crate) fn register(router: &mut Router) {
    router.register(REVIEW_NOTE_ADD, "changeset", |ctx, params| {
        Box::pin(add(ctx, params))
    });
    router.register(REVIEW_NOTE_UPDATE, "changeset", |ctx, params| {
        Box::pin(update(ctx, params))
    });
    router.register(REVIEW_NOTE_RESOLVE, "changeset", |ctx, params| {
        Box::pin(resolve(ctx, params))
    });
    router.register(REVIEW_NOTE_DELETE, "changeset", |ctx, params| {
        Box::pin(delete(ctx, params))
    });
    router.register(REVIEW_NOTE_LIST, "changeset", |ctx, params| {
        Box::pin(list(ctx, params))
    });
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// SHA-256 of the JSON params without `request_id`, used as the receipt
/// payload hash.
fn payload_hash<T: Serialize>(params: &T) -> String {
    let mut value = serde_json::to_value(params).unwrap_or(Value::Null);
    if let Some(object) = value.as_object_mut() {
        object.remove("request_id");
    }
    let bytes = serde_json::to_vec(&value).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex(&hasher.finalize())
}

async fn check_receipt<ResultT: DeserializeOwned>(
    state: &Arc<HostState>,
    method: &'static str,
    request_id: &str,
    hash: &str,
) -> Result<Option<ResultT>, ErrorCode> {
    let row = state
        .index
        .reader({
            let request_id = request_id.to_string();
            move |reader| reader.review_note_receipt(method, &request_id)
        })
        .await?;
    match row {
        None => Ok(None),
        Some(row) if row.payload_hash == hash => {
            let result = serde_json::from_str(&row.result_json).map_err(|_| ErrorCode::Internal)?;
            Ok(Some(result))
        }
        Some(_) => Err(ErrorCode::RequestConflict),
    }
}

async fn load_context(
    state: &Arc<HostState>,
    changeset_id: &ChangeSetId,
) -> Result<(Arc<WorkspaceActor>, StoredChangeSet, SessionId), ErrorCode> {
    let Some((actor, stored)) = find_stored(state, changeset_id).await? else {
        return Err(ErrorCode::NotFound);
    };
    let session_id = match stored.changeset.session_id.clone() {
        Some(id) => id,
        None => {
            let row = state
                .index
                .reader({
                    let id = changeset_id.clone();
                    move |reader| reader.changeset(&id)
                })
                .await?
                .ok_or(ErrorCode::NotFound)?;
            row.session_id.ok_or(ErrorCode::NotFound)?
        }
    };
    Ok((actor, stored, session_id))
}

fn op_for_path<'a>(stored: &'a StoredChangeSet, path: &str) -> Option<&'a ChangeSetOp> {
    stored.changeset.ops.iter().find(|op| {
        path_string(&op.path) == path || op.to.as_deref().is_some_and(|to| path_string(to) == path)
    })
}

fn path_in_changeset(stored: &StoredChangeSet, path: &str) -> bool {
    stored.files.iter().any(|file| {
        path_string(&file.path) == path
            || file
                .old_path
                .as_deref()
                .is_some_and(|old| path_string(old) == path)
    })
}

fn side_text(
    actor: &WorkspaceActor,
    stored: &StoredChangeSet,
    path: &str,
    side: ReviewNoteSide,
) -> Result<String, ErrorCode> {
    let op = op_for_path(stored, path).ok_or(ErrorCode::NotFound)?;
    let hash = match side {
        ReviewNoteSide::New => op.post_hash.as_ref(),
        ReviewNoteSide::Old => op.pre_hash.as_ref(),
    };
    let Some(hash) = hash else {
        return Ok(String::new());
    };
    let parsed = Sha256Hex::parse(hash).map_err(|_| ErrorCode::Internal)?;
    let bytes = actor
        .workspace
        .objects()
        .get(&parsed)
        .map_err(|_| ErrorCode::Internal)?;
    Ok(String::from_utf8_lossy(&bytes)
        .replace("\r\n", "\n")
        .replace('\r', "\n"))
}

fn validate_body(body: &str) -> Result<String, ErrorCode> {
    if body.trim().is_empty() {
        return Err(ErrorCode::InvalidParams);
    }
    Ok(body.to_string())
}

fn validate_range(lines: &[&str], start: u64, end: u64) -> Result<(), ErrorCode> {
    if start == 0 || end < start || end as usize > lines.len() {
        return Err(ErrorCode::InvalidParams);
    }
    Ok(())
}

async fn record_note_event(
    state: &Arc<HostState>,
    session_id: &SessionId,
    event: ReviewNoteEvent,
) -> Result<(), ErrorCode> {
    let session = super::require_session(state, session_id).await?;
    session
        .session
        .record_review_note(event)
        .await
        .map_err(|_| ErrorCode::Internal)?;
    session.index_now().await;
    Ok(())
}

async fn stored_note(
    state: &Arc<HostState>,
    note_id: &ReviewNoteId,
) -> Result<ReviewNote, ErrorCode> {
    state
        .index
        .reader({
            let id = note_id.clone();
            move |reader| reader.review_note(&id)
        })
        .await?
        .ok_or(ErrorCode::NotFound)
}

async fn add(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ReviewNoteAddParams = parse(params)?;
    let state = ctx.state();
    state.wait_journals().await;
    let _guard = NOTE_MUTATION_LOCK.lock().await;
    let hash = payload_hash(&params);
    if let Some(result) =
        check_receipt::<ReviewNoteAddResult>(state, REVIEW_NOTE_ADD, &params.request_id, &hash)
            .await?
    {
        return to_value(result);
    }
    let body = validate_body(&params.body)?;
    let (actor, stored, session_id) = load_context(state, &params.changeset_id).await?;
    if !path_in_changeset(&stored, &params.path) {
        return Err(ErrorCode::NotFound);
    }
    let text = side_text(&actor, &stored, &params.path, params.side)?;
    let lines: Vec<&str> = text.lines().collect();
    validate_range(&lines, params.start_line.get(), params.end_line.get())?;
    let anchor = make_anchor(&lines, params.start_line.get(), params.end_line.get());
    let now = SafeU64::new(now_ms());
    let note = ReviewNote {
        id: ReviewNoteId::from(format!("note_{}", uuid::Uuid::new_v4())),
        changeset_id: params.changeset_id.clone(),
        path: params.path.clone(),
        start_line: params.start_line,
        end_line: params.end_line,
        side: params.side,
        body,
        resolved: false,
        created_ms: now,
        updated_ms: now,
        anchor,
    };
    let result = ReviewNoteAddResult { note: note.clone() };
    let result_json = serde_json::to_string(&result).map_err(|_| ErrorCode::Internal)?;
    record_note_event(
        state,
        &session_id,
        ReviewNoteEvent {
            note,
            deleted: false,
            receipt: Some(ReviewNoteReceipt {
                method: REVIEW_NOTE_ADD.to_string(),
                request_id: params.request_id.clone(),
                payload_hash: hash,
                result_json,
            }),
        },
    )
    .await?;
    to_value(result)
}

async fn update(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ReviewNoteUpdateParams = parse(params)?;
    let state = ctx.state();
    state.wait_journals().await;
    let _guard = NOTE_MUTATION_LOCK.lock().await;
    let hash = payload_hash(&params);
    if let Some(result) = check_receipt::<ReviewNoteUpdateResult>(
        state,
        REVIEW_NOTE_UPDATE,
        &params.request_id,
        &hash,
    )
    .await?
    {
        return to_value(result);
    }
    let mut note = stored_note(state, &params.note_id).await?;
    let session_id = load_session_id(state, &note.changeset_id).await?;
    if let Some(body) = &params.body {
        note.body = validate_body(body)?;
    }
    let start = params.start_line.unwrap_or(note.start_line);
    let end = params.end_line.unwrap_or(note.end_line);
    let side = params.side.unwrap_or(note.side);
    let moved = start != note.start_line || end != note.end_line || side != note.side;
    if moved {
        let (actor, stored, _) = load_context(state, &note.changeset_id).await?;
        let text = side_text(&actor, &stored, &note.path, side)?;
        let lines: Vec<&str> = text.lines().collect();
        validate_range(&lines, start.get(), end.get())?;
        note.anchor = make_anchor(&lines, start.get(), end.get());
        note.start_line = start;
        note.end_line = end;
        note.side = side;
    }
    note.updated_ms = SafeU64::new(now_ms());
    let result = ReviewNoteUpdateResult { note: note.clone() };
    let result_json = serde_json::to_string(&result).map_err(|_| ErrorCode::Internal)?;
    record_note_event(
        state,
        &session_id,
        ReviewNoteEvent {
            note,
            deleted: false,
            receipt: Some(ReviewNoteReceipt {
                method: REVIEW_NOTE_UPDATE.to_string(),
                request_id: params.request_id.clone(),
                payload_hash: hash,
                result_json,
            }),
        },
    )
    .await?;
    to_value(result)
}

async fn resolve(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ReviewNoteResolveParams = parse(params)?;
    let state = ctx.state();
    state.wait_journals().await;
    let _guard = NOTE_MUTATION_LOCK.lock().await;
    let hash = payload_hash(&params);
    if let Some(result) = check_receipt::<ReviewNoteResolveResult>(
        state,
        REVIEW_NOTE_RESOLVE,
        &params.request_id,
        &hash,
    )
    .await?
    {
        return to_value(result);
    }
    let mut note = stored_note(state, &params.note_id).await?;
    let session_id = load_session_id(state, &note.changeset_id).await?;
    note.resolved = params.resolved;
    note.updated_ms = SafeU64::new(now_ms());
    let result = ReviewNoteResolveResult { note: note.clone() };
    let result_json = serde_json::to_string(&result).map_err(|_| ErrorCode::Internal)?;
    record_note_event(
        state,
        &session_id,
        ReviewNoteEvent {
            note,
            deleted: false,
            receipt: Some(ReviewNoteReceipt {
                method: REVIEW_NOTE_RESOLVE.to_string(),
                request_id: params.request_id.clone(),
                payload_hash: hash,
                result_json,
            }),
        },
    )
    .await?;
    to_value(result)
}

async fn delete(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ReviewNoteDeleteParams = parse(params)?;
    let state = ctx.state();
    state.wait_journals().await;
    let _guard = NOTE_MUTATION_LOCK.lock().await;
    let hash = payload_hash(&params);
    if let Some(result) = check_receipt::<ReviewNoteDeleteResult>(
        state,
        REVIEW_NOTE_DELETE,
        &params.request_id,
        &hash,
    )
    .await?
    {
        return to_value(result);
    }
    let note = stored_note(state, &params.note_id).await?;
    let session_id = load_session_id(state, &note.changeset_id).await?;
    let result = ReviewNoteDeleteResult {
        note_id: params.note_id.clone(),
    };
    let result_json = serde_json::to_string(&result).map_err(|_| ErrorCode::Internal)?;
    record_note_event(
        state,
        &session_id,
        ReviewNoteEvent {
            note,
            deleted: true,
            receipt: Some(ReviewNoteReceipt {
                method: REVIEW_NOTE_DELETE.to_string(),
                request_id: params.request_id.clone(),
                payload_hash: hash,
                result_json,
            }),
        },
    )
    .await?;
    to_value(result)
}

async fn load_session_id(
    state: &Arc<HostState>,
    changeset_id: &ChangeSetId,
) -> Result<SessionId, ErrorCode> {
    if let Some((_, stored)) = find_stored(state, changeset_id).await?
        && let Some(id) = stored.changeset.session_id
    {
        return Ok(id);
    }
    let row = state
        .index
        .reader({
            let id = changeset_id.clone();
            move |reader| reader.changeset(&id)
        })
        .await?
        .ok_or(ErrorCode::NotFound)?;
    row.session_id.ok_or(ErrorCode::NotFound)
}

async fn list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ReviewNoteListParams = parse(params)?;
    let state = ctx.state();
    state.wait_journals().await;
    let mut notes = state
        .index
        .reader({
            let id = params.changeset_id.clone();
            move |reader| reader.review_notes(&id)
        })
        .await?;
    if let Some((actor, stored)) = find_stored(state, &params.changeset_id).await? {
        for note in &mut notes {
            let Ok(text) = side_text(&actor, &stored, &note.path, note.side) else {
                continue;
            };
            let lines: Vec<&str> = text.lines().collect();
            let position = relocate_anchor(
                &note.anchor,
                note.start_line.get(),
                note.end_line.get(),
                &lines,
            );
            note.start_line = SafeU64::new(position.start_line);
            note.end_line = SafeU64::new(position.end_line);
            note.anchor.outdated = position.outdated;
        }
    }
    to_value(ReviewNoteListResult { notes })
}
