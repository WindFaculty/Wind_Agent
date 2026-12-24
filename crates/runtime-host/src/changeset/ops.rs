//! Change-set listing, lookup and review, shared by protocol v3 and API v4.

use std::{collections::BTreeMap, sync::Arc};

use windagent_agent_api::wire::WireCode as _;
use windagent_types::{
    ChangeSetId, ContentRef, ErrorCode, HunkId, ModelRef, SafeU64, SessionId, TurnId, WorkspaceId,
};
use windagent_workspace::{
    ChangeSetOp, FileReview, OpKind, ReviewRequest, StoredChangeSet, paths::path_string,
    review::ReviewState as EngineReviewState,
};
use windagent_workspace_api::{
    ChangeSetFile, ChangeSetSummary, ChangeSource, ChangesetReviewResult, FileChangeStatus, Hunk,
    ReviewAction, ReviewConflict, ReviewScope, ReviewState, WorkspaceUpdate,
};

use crate::sessions::{Sessions, WorkspaceActor};

/// Filter of `changeset/list`.
pub(crate) struct ListQuery {
    pub workspace_id: Option<WorkspaceId>,
    pub session_id: Option<SessionId>,
    pub turn_id: Option<TurnId>,
    pub review_state: Option<ReviewState>,
    pub status: Option<String>,
}

/// One change set with its files and hunks.
pub(crate) struct ChangeSetDetail {
    pub changeset_id: ChangeSetId,
    pub workspace_id: WorkspaceId,
    pub session_id: Option<SessionId>,
    pub turn_id: Option<TurnId>,
    pub tool_call_id: Option<windagent_types::ToolCallId>,
    pub source: ChangeSource,
    pub status: String,
    pub review_state: ReviewState,
    pub created_ms: SafeU64,
    pub model_ref: Option<ModelRef>,
    pub files: Vec<ChangeSetFile>,
}

/// Input of `changeset/review`.
pub(crate) struct ReviewInput {
    pub changeset_id: Option<ChangeSetId>,
    pub turn_id: Option<TurnId>,
    pub scope: ReviewScope,
    pub targets: Vec<String>,
    pub action: ReviewAction,
}

fn safe(value: u64) -> SafeU64 {
    SafeU64::saturating(value)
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

fn aggregate_string(files: &[FileReview]) -> &'static str {
    match aggregate_review(files) {
        ReviewState::Kept => "kept",
        ReviewState::Reverted => "reverted",
        ReviewState::Partial => "partial",
        ReviewState::Conflict => "conflict",
        ReviewState::Unreviewed => "unreviewed",
    }
}

fn same_path(op: &ChangeSetOp, path: &std::path::Path) -> bool {
    op.path == path || op.to.as_deref() == Some(path)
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

async fn actors_for_list(
    state: &Arc<Sessions>,
    query: &ListQuery,
) -> Result<Vec<Arc<WorkspaceActor>>, ErrorCode> {
    if let Some(workspace_id) = &query.workspace_id {
        return Ok(vec![state.ensure_workspace(workspace_id).await?]);
    }
    if let Some(session_id) = &query.session_id {
        let actor = state.ensure_session(session_id).await?;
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

pub(crate) async fn list(
    state: &Arc<Sessions>,
    query: &ListQuery,
) -> Result<Vec<ChangeSetSummary>, ErrorCode> {
    let actors = actors_for_list(state, query).await?;
    let mut summaries = Vec::new();
    for actor in actors {
        for stored in actor.workspace.changesets() {
            if let Some(workspace_id) = &query.workspace_id
                && &stored.changeset.workspace_id != workspace_id
            {
                continue;
            }
            if let Some(session_id) = &query.session_id
                && stored.changeset.session_id.as_ref() != Some(session_id)
            {
                continue;
            }
            if let Some(turn_id) = &query.turn_id
                && stored.changeset.turn_id.as_ref() != Some(turn_id)
            {
                continue;
            }
            let summary = summary_of(&stored);
            if let Some(review_state) = query.review_state
                && summary.review_state != review_state
            {
                continue;
            }
            if let Some(status) = &query.status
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
    Ok(summaries)
}

pub(crate) async fn find_stored(
    state: &Arc<Sessions>,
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
    let actor = state.ensure_workspace(&row.workspace_id).await?;
    Ok(actor
        .workspace
        .changeset(id)
        .map(|stored| (Arc::clone(&actor), stored)))
}

fn detail_from_store(stored: &StoredChangeSet, only_path: Option<&str>) -> ChangeSetDetail {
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
    ChangeSetDetail {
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
    parse_review_state(value)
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

pub(crate) async fn get(
    state: &Arc<Sessions>,
    changeset_id: &ChangeSetId,
    path: Option<&str>,
) -> Result<ChangeSetDetail, ErrorCode> {
    if let Some((actor, stored)) = find_stored(state, changeset_id).await? {
        let _ = actor;
        return Ok(detail_from_store(&stored, path));
    }
    // Fall back to index metadata (e.g. a ChangeSet older than the restored
    // review store).
    let row = state
        .index
        .reader({
            let id = changeset_id.clone();
            move |reader| reader.changeset(&id)
        })
        .await?
        .ok_or(ErrorCode::NotFound)?;
    let files = state
        .index
        .reader({
            let id = changeset_id.clone();
            move |reader| reader.changeset_files(&id)
        })
        .await?;
    let files: Vec<ChangeSetFile> = files
        .into_iter()
        .filter(|file| path.is_none_or(|path| path == file.path))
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
    Ok(ChangeSetDetail {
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

async fn review_groups(
    state: &Arc<Sessions>,
    input: &ReviewInput,
) -> Result<Vec<(Arc<WorkspaceActor>, Vec<ChangeSetId>)>, ErrorCode> {
    let mut groups: BTreeMap<String, (Arc<WorkspaceActor>, Vec<ChangeSetId>)> = BTreeMap::new();
    if let Some(id) = &input.changeset_id {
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
    let turn_id = input.turn_id.as_ref().ok_or(ErrorCode::InvalidParams)?;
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
            let actor = state.ensure_workspace(&row.workspace_id).await?;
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
    state: &Arc<Sessions>,
    actor: &Arc<WorkspaceActor>,
    changeset_id: &ChangeSetId,
) {
    let Some(stored) = actor.workspace.changeset(changeset_id) else {
        return;
    };
    let Some(session_id) = stored.changeset.session_id.clone() else {
        return;
    };
    let Ok(session) = state.ensure_session(&session_id).await else {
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

pub(crate) async fn review(
    state: &Arc<Sessions>,
    input: ReviewInput,
) -> Result<ChangesetReviewResult, ErrorCode> {
    if input.changeset_id.is_none() && input.turn_id.is_none() {
        return Err(ErrorCode::InvalidParams);
    }
    let groups = review_groups(state, &input).await?;
    if groups.is_empty() {
        return Err(ErrorCode::NotFound);
    }
    let mut reverted = Vec::new();
    let mut conflicts: Vec<ReviewConflict> = Vec::new();
    let mut affected: Vec<(Arc<WorkspaceActor>, ChangeSetId)> = Vec::new();
    for (actor, changeset_ids) in &groups {
        let request = ReviewRequest {
            changeset_id: input.changeset_id.clone(),
            turn_id: if input.changeset_id.is_none() {
                input.turn_id.clone()
            } else {
                None
            },
            scope: input.scope,
            targets: input.targets.clone(),
            action: input.action,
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
            .emit(WorkspaceUpdate::ReviewChanged { changeset_id })
            .await;
    }
    Ok(ChangesetReviewResult {
        reverted,
        conflicts,
        changesets: summaries,
    })
}
