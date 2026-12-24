//! `changeset/*` handlers (API-G3-006).

use std::{collections::BTreeMap, sync::Arc};

use serde_json::Value;
use windagent_agent::wire::WireCode as _;
use windagent_protocol::v3::{
    CHANGESET_GET, CHANGESET_LIST, CHANGESET_REVIEW, ChangeSetFile, ChangeSetId, ChangeSetSummary,
    ChangeSource, ChangesetGetParams, ChangesetGetResult, ChangesetListParams, ChangesetListResult,
    ChangesetReviewParams, ChangesetReviewResult, ContentRef, ErrorCode, FileChangeStatus, Hunk,
    HunkId, ReviewConflict, ReviewState,
};
use windagent_workspace::{
    ChangeSetOp, FileReview, OpKind, ReviewRequest, StoredChangeSet, paths::path_string,
    review::ReviewState as EngineReviewState,
};

use super::{HandlerResult, HostContext, parse, safe, to_value};
use crate::{rpc::Router, sessions::WorkspaceActor, state::HostState};

pub(crate) fn register(router: &mut Router) {
    router.register(CHANGESET_LIST, "changeset", |ctx, params| {
        Box::pin(list(ctx, params))
    });
    router.register(CHANGESET_GET, "changeset", |ctx, params| {
        Box::pin(get(ctx, params))
    });
    router.register(CHANGESET_REVIEW, "changeset", |ctx, params| {
        Box::pin(review(ctx, params))
    });
}

/// Aggregated review state of a ChangeSet, computed from its files (the
/// engine type has no `Partial`).
fn aggregate_review(files: &[FileReview]) -> ReviewState {
    if files
        .iter()
        .any(|file| file.state == EngineReviewState::Conflict)
    {
        return ReviewState::Conflict;
    }
    if !files.is_empty()
        && files
            .iter()
            .all(|file| file.state == EngineReviewState::Reverted)
    {
        return ReviewState::Reverted;
    }
    if !files.is_empty()
        && files
            .iter()
            .all(|file| file.state == EngineReviewState::Kept)
    {
        return ReviewState::Kept;
    }
    if files
        .iter()
        .all(|file| file.state == EngineReviewState::Unreviewed)
    {
        return ReviewState::Unreviewed;
    }
    ReviewState::Partial
}

fn protocol_review(state: EngineReviewState) -> ReviewState {
    match state {
        EngineReviewState::Unreviewed => ReviewState::Unreviewed,
        EngineReviewState::Kept => ReviewState::Kept,
        EngineReviewState::Reverted => ReviewState::Reverted,
        EngineReviewState::Conflict => ReviewState::Conflict,
    }
}

fn review_state_str(state: EngineReviewState) -> &'static str {
    match state {
        EngineReviewState::Unreviewed => "unreviewed",
        EngineReviewState::Kept => "kept",
        EngineReviewState::Reverted => "reverted",
        EngineReviewState::Conflict => "conflict",
    }
}

fn summary_of(stored: &StoredChangeSet) -> ChangeSetSummary {
    let files = stored.files.len() as u64;
    let added: u64 = stored
        .files
        .iter()
        .filter_map(|file| {
            stored
                .changeset
                .ops
                .iter()
                .find(|op| same_path(op, &file.path))
                .map(|op| op.added)
        })
        .sum();
    let removed: u64 = stored
        .files
        .iter()
        .filter_map(|file| {
            stored
                .changeset
                .ops
                .iter()
                .find(|op| same_path(op, &file.path))
                .map(|op| op.removed)
        })
        .sum();
    ChangeSetSummary {
        changeset_id: stored.changeset.id.clone(),
        workspace_id: stored.changeset.workspace_id.clone(),
        session_id: stored.changeset.session_id.clone(),
        turn_id: stored.changeset.turn_id.clone(),
        tool_call_id: stored.changeset.tool_call_id.clone(),
        source: stored.changeset.source,
        status: "applied".to_string(),
        review_state: aggregate_review(&stored.files),
        files: safe(files),
        added: safe(added),
        removed: safe(removed),
        created_ms: safe(stored.changeset.created_ms),
    }
}

fn same_path(op: &ChangeSetOp, path: &std::path::Path) -> bool {
    op.path == path || op.to.as_deref() == Some(path)
}

async fn list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ChangesetListParams = parse(params)?;
    let state = ctx.state();
    state.wait_journals().await;
    let actors = actors_for_list(state, &params).await?;
    let mut summaries = Vec::new();
    for actor in actors {
        for stored in actor.workspace.changesets() {
            if let Some(workspace_id) = &params.workspace_id
                && &stored.changeset.workspace_id != workspace_id
            {
                continue;
            }
            if let Some(session_id) = &params.session_id
                && stored.changeset.session_id.as_ref() != Some(session_id)
            {
                continue;
            }
            if let Some(turn_id) = &params.turn_id
                && stored.changeset.turn_id.as_ref() != Some(turn_id)
            {
                continue;
            }
            let summary = summary_of(&stored);
            if let Some(review_state) = params.review_state
                && summary.review_state != review_state
            {
                continue;
            }
            if let Some(status) = &params.status
                && status != "applied"
            {
                continue;
            }
            summaries.push(summary);
        }
    }
    summaries.sort_by(|left, right| {
        right
            .created_ms
            .get()
            .cmp(&left.created_ms.get())
            .then_with(|| left.changeset_id.cmp(&right.changeset_id))
    });
    to_value(ChangesetListResult {
        changesets: summaries,
    })
}

async fn actors_for_list(
    state: &Arc<HostState>,
    params: &ChangesetListParams,
) -> Result<Vec<Arc<WorkspaceActor>>, ErrorCode> {
    if let Some(workspace_id) = &params.workspace_id {
        return Ok(vec![super::require_workspace(state, workspace_id).await?]);
    }
    if let Some(session_id) = &params.session_id {
        let actor = super::require_session(state, session_id).await?;
        return Ok(vec![
            state
                .workspace(&actor.workspace_id)
                .ok_or(ErrorCode::NotFound)?,
        ]);
    }
    Ok(state
        .workspaces
        .read()
        .map(|workspaces| workspaces.values().cloned().collect())
        .unwrap_or_default())
}

async fn get(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ChangesetGetParams = parse(params)?;
    let state = ctx.state();
    state.wait_journals().await;
    if let Some((actor, stored)) = find_stored(state, &params.changeset_id).await? {
        let _ = actor;
        return to_value(get_from_store(&stored, params.path.as_deref()));
    }
    // Fall back to index metadata (e.g. a ChangeSet older than the restored
    // review store).
    let row = state
        .index
        .reader({
            let id = params.changeset_id.clone();
            move |reader| reader.changeset(&id)
        })
        .await?
        .ok_or(ErrorCode::NotFound)?;
    let files = state
        .index
        .reader({
            let id = params.changeset_id.clone();
            move |reader| reader.changeset_files(&id)
        })
        .await?;
    let files: Vec<ChangeSetFile> = files
        .into_iter()
        .filter(|file| params.path.as_deref().is_none_or(|path| path == file.path))
        .map(|file| ChangeSetFile {
            status: if file.old_path.is_some() {
                FileChangeStatus::Renamed
            } else {
                status_of_op(&file.op)
            },
            path: file.path,
            hunks: Vec::new(),
            review_state: parse_review_state(&file.review_state),
            added: safe(file.added),
            removed: safe(file.removed),
            old_path: file.old_path,
            pre_content_ref: file.pre_hash.map(ContentRef::new),
            post_content_ref: file.post_hash.map(ContentRef::new),
            binary: false,
        })
        .collect();
    let review_state = aggregate_strings(row.review_state.as_str());
    to_value(ChangesetGetResult {
        changeset_id: row.id,
        workspace_id: row.workspace_id,
        session_id: row.session_id,
        turn_id: row.turn_id,
        tool_call_id: None,
        source: parse_source(&row.source),
        status: row.state,
        review_state,
        created_ms: safe(row.created.max(0) as u64),
        model_ref: None,
        files,
    })
}

fn get_from_store(stored: &StoredChangeSet, only_path: Option<&str>) -> ChangesetGetResult {
    let mut files = Vec::new();
    for file in &stored.files {
        let display = path_string(&file.path);
        let old_display = file.old_path.as_deref().map(path_string);
        if only_path.is_some_and(|path| path != display && Some(path) != old_display.as_deref()) {
            continue;
        }
        let op = stored
            .changeset
            .ops
            .iter()
            .find(|op| same_path(op, &file.path));
        let hunk_states: BTreeMap<HunkId, EngineReviewState> = file
            .hunks
            .iter()
            .map(|hunk| (hunk.hunk_id.clone(), hunk.state))
            .collect();
        let hunks = op
            .map(|op| {
                op.hunks
                    .iter()
                    .map(|hunk| Hunk {
                        hunk_id: hunk.hunk_id.clone(),
                        old_start: safe(hunk.old_start),
                        old_lines: safe(hunk.old_lines),
                        new_start: safe(hunk.new_start),
                        new_lines: safe(hunk.new_lines),
                        preview: hunk.preview.clone(),
                        review_state: hunk_states
                            .get(&hunk.hunk_id)
                            .copied()
                            .map(protocol_review)
                            .unwrap_or(ReviewState::Unreviewed),
                    })
                    .collect()
            })
            .unwrap_or_default();
        files.push(ChangeSetFile {
            path: display,
            status: file.status,
            hunks,
            review_state: protocol_review(file.state),
            added: safe(op.map(|op| op.added).unwrap_or(0)),
            removed: safe(op.map(|op| op.removed).unwrap_or(0)),
            old_path: old_display,
            pre_content_ref: op.and_then(|op| op.pre_hash.clone()).map(ContentRef::new),
            post_content_ref: op.and_then(|op| op.post_hash.clone()).map(ContentRef::new),
            binary: op
                .map(|op| op.hunks.is_empty() && op.kind != OpKind::Rename && op.to.is_none())
                .unwrap_or(false),
        });
    }
    ChangesetGetResult {
        changeset_id: stored.changeset.id.clone(),
        workspace_id: stored.changeset.workspace_id.clone(),
        session_id: stored.changeset.session_id.clone(),
        turn_id: stored.changeset.turn_id.clone(),
        tool_call_id: stored.changeset.tool_call_id.clone(),
        source: stored.changeset.source,
        status: "applied".to_string(),
        review_state: aggregate_review(&stored.files),
        created_ms: safe(stored.changeset.created_ms),
        model_ref: None,
        files,
    }
}

pub(crate) async fn find_stored(
    state: &Arc<HostState>,
    id: &ChangeSetId,
) -> Result<Option<(Arc<WorkspaceActor>, StoredChangeSet)>, ErrorCode> {
    let actors: Vec<Arc<WorkspaceActor>> = state
        .workspaces
        .read()
        .map(|workspaces| workspaces.values().cloned().collect())
        .unwrap_or_default();
    for actor in actors {
        if let Some(stored) = actor.workspace.changeset(id) {
            return Ok(Some((actor, stored)));
        }
    }
    let row = state
        .index
        .reader({
            let id = id.clone();
            move |reader| reader.changeset(&id)
        })
        .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let actor = super::require_workspace(state, &row.workspace_id).await?;
    Ok(actor
        .workspace
        .changeset(id)
        .map(|stored| (Arc::clone(&actor), stored)))
}

async fn review(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ChangesetReviewParams = parse(params)?;
    let state = ctx.state();
    state.wait_journals().await;
    if params.changeset_id.is_none() && params.turn_id.is_none() {
        return Err(ErrorCode::InvalidParams);
    }
    let groups = review_groups(state, &params).await?;
    if groups.is_empty() {
        return Err(ErrorCode::NotFound);
    }
    let mut reverted = Vec::new();
    let mut conflicts: Vec<ReviewConflict> = Vec::new();
    let mut affected: Vec<(Arc<WorkspaceActor>, ChangeSetId)> = Vec::new();
    for (actor, changeset_ids) in &groups {
        let request = ReviewRequest {
            changeset_id: params.changeset_id.clone(),
            turn_id: if params.changeset_id.is_none() {
                params.turn_id.clone()
            } else {
                None
            },
            scope: params.scope,
            targets: params.targets.clone(),
            action: params.action,
        };
        let result = actor
            .workspace
            .review(&request)
            .await
            .map_err(|error| error.error_code())?;
        reverted.extend(result.reverted);
        conflicts.extend(result.conflicts);
        for changeset_id in changeset_ids {
            affected.push((Arc::clone(actor), changeset_id.clone()));
        }
    }
    let mut summaries = Vec::new();
    for (actor, changeset_id) in affected {
        record_review(state, &actor, &changeset_id).await;
        if let Some(stored) = actor.workspace.changeset(&changeset_id) {
            summaries.push(summary_of(&stored));
        }
        actor
            .emit(windagent_protocol::v3::WorkspaceUpdate::ReviewChanged { changeset_id })
            .await;
    }
    to_value(ChangesetReviewResult {
        reverted,
        conflicts,
        changesets: summaries,
    })
}

async fn review_groups(
    state: &Arc<HostState>,
    params: &ChangesetReviewParams,
) -> Result<Vec<(Arc<WorkspaceActor>, Vec<ChangeSetId>)>, ErrorCode> {
    let mut groups: BTreeMap<String, (Arc<WorkspaceActor>, Vec<ChangeSetId>)> = BTreeMap::new();
    if let Some(id) = &params.changeset_id {
        let Some((actor, _)) = find_stored(state, id).await? else {
            return Ok(Vec::new());
        };
        groups
            .entry(actor.workspace.id().as_str().to_string())
            .or_insert_with(|| (Arc::clone(&actor), Vec::new()))
            .1
            .push(id.clone());
        return Ok(groups.into_values().collect());
    }
    let turn_id = params.turn_id.as_ref().ok_or(ErrorCode::InvalidParams)?;
    let actors: Vec<Arc<WorkspaceActor>> = state
        .workspaces
        .read()
        .map(|workspaces| workspaces.values().cloned().collect())
        .unwrap_or_default();
    for actor in actors {
        let ids: Vec<ChangeSetId> = actor
            .workspace
            .turn_changesets(turn_id)
            .into_iter()
            .map(|stored| stored.changeset.id)
            .collect();
        if !ids.is_empty() {
            groups.insert(actor.workspace.id().as_str().to_string(), (actor, ids));
        }
    }
    if groups.is_empty() {
        let rows = state
            .index
            .reader({
                let turn_id = turn_id.clone();
                move |reader| reader.changesets_for_turn(&turn_id)
            })
            .await?;
        for row in rows {
            let actor = super::require_workspace(state, &row.workspace_id).await?;
            groups
                .entry(actor.workspace.id().as_str().to_string())
                .or_insert_with(|| (Arc::clone(&actor), Vec::new()))
                .1
                .push(row.id);
        }
    }
    Ok(groups.into_values().collect())
}

/// Appends review events to the owning session log and wakes its projection.
async fn record_review(
    state: &Arc<HostState>,
    actor: &Arc<WorkspaceActor>,
    changeset_id: &ChangeSetId,
) {
    let Some(stored) = actor.workspace.changeset(changeset_id) else {
        return;
    };
    let Some(session_id) = stored.changeset.session_id.clone() else {
        return;
    };
    let Ok(session) = super::require_session(state, &session_id).await else {
        return;
    };
    for file in &stored.files {
        let _ = session
            .session
            .record_changeset_review(
                changeset_id,
                Some(path_string(&file.path)),
                None,
                review_state_str(file.state),
            )
            .await;
    }
    let aggregate = aggregate_string(&stored.files);
    let _ = session
        .session
        .record_changeset_review(changeset_id, None, None, aggregate)
        .await;
    session.index_now().await;
}

fn aggregate_string(files: &[FileReview]) -> &'static str {
    match aggregate_review(files) {
        ReviewState::Kept => "kept",
        ReviewState::Reverted => "reverted",
        ReviewState::Partial => "partial",
        ReviewState::Conflict => "conflict",
        ReviewState::Unreviewed => "unreviewed",
    }
}

fn status_of_op(op: &str) -> FileChangeStatus {
    match op {
        "create" => FileChangeStatus::Added,
        "delete" => FileChangeStatus::Deleted,
        "rename" => FileChangeStatus::Renamed,
        _ => FileChangeStatus::Modified,
    }
}

fn parse_review_state(value: &str) -> ReviewState {
    match value {
        "kept" => ReviewState::Kept,
        "reverted" => ReviewState::Reverted,
        "partial" => ReviewState::Partial,
        "conflict" => ReviewState::Conflict,
        _ => ReviewState::Unreviewed,
    }
}

fn aggregate_strings(value: &str) -> ReviewState {
    match value {
        "kept" => ReviewState::Kept,
        "reverted" => ReviewState::Reverted,
        "partial" => ReviewState::Partial,
        "conflict" => ReviewState::Conflict,
        _ => ReviewState::Unreviewed,
    }
}

fn parse_source(value: &str) -> ChangeSource {
    match value {
        "subagent" => ChangeSource::Subagent,
        "external_agent" => ChangeSource::ExternalAgent,
        "user" => ChangeSource::User,
        "revert" => ChangeSource::Revert,
        _ => ChangeSource::Agent,
    }
}
