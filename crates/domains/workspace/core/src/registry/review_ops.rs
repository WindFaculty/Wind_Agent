//! Review, keep and revert methods on [`Workspace`].

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use windagent_disk::Sha256Hex;
use windagent_types::{ChangeSetId, HunkId, TurnId};
use windagent_workspace_api::ChangesetReviewResult;
use windagent_workspace_api::{
    ChangeSource, FileChangeStatus, ReviewAction, ReviewConflict, ReviewScope, VersionToken,
};

use crate::changeset::compile::diff_hunks;
use crate::changeset::{ChangeSet, ChangeSetOp, OpKind};
use crate::error::WorkspaceError;
use crate::paths::{path_string, resolve};
use crate::read::{Document, read_file_with_version};
use crate::review::*;
use crate::util::sha256_hex;

use super::Workspace;

impl Workspace {
    /// Rebuilds one ChangeSet from index metadata. Returns false when it is
    /// already known or carries no usable ops.
    pub fn restore_changeset(&self, record: RestoredChangeSet) -> bool {
        if self.review_store().get(&record.changeset_id).is_some() {
            return false;
        }
        let mut ops = Vec::new();
        let mut files = Vec::new();
        for file in record.files {
            let Some(kind) = parse_op_kind(&file.op) else {
                continue;
            };
            let pre = file
                .pre_hash
                .as_deref()
                .and_then(|hash| Sha256Hex::parse(hash).ok())
                .and_then(|hash| self.objects().get(&hash).ok());
            let post = file
                .post_hash
                .as_deref()
                .and_then(|hash| Sha256Hex::parse(hash).ok())
                .and_then(|hash| self.objects().get(&hash).ok());
            let display = PathBuf::from(&file.path);
            let source = file.old_path.as_deref().map(PathBuf::from);
            let op_path = source.clone().unwrap_or_else(|| display.clone());
            let pre_text = pre
                .as_deref()
                .map(|bytes| decode_for_diff(&op_path, bytes))
                .unwrap_or_default();
            let post_text = post
                .as_deref()
                .map(|bytes| decode_for_diff(&op_path, bytes))
                .unwrap_or_default();
            let hunks = match kind {
                OpKind::Create if post.is_some() => diff_hunks(&file.path, "", &post_text),
                OpKind::Delete if pre.is_some() => diff_hunks(&file.path, &pre_text, ""),
                OpKind::Update | OpKind::Rename if pre.is_some() && post.is_some() => {
                    let hunk_display = file.old_path.as_deref().unwrap_or(&file.path);
                    diff_hunks(hunk_display, &pre_text, &post_text)
                }
                _ => Vec::new(),
            };
            let state = parse_review_state(&file.review_state).unwrap_or(ReviewState::Unreviewed);
            let hunk_state = match state {
                ReviewState::Kept => ReviewState::Kept,
                ReviewState::Reverted => ReviewState::Reverted,
                ReviewState::Unreviewed | ReviewState::Conflict => ReviewState::Unreviewed,
            };
            files.push(FileReview {
                path: display.clone(),
                old_path: source.clone(),
                status: if source.is_some() {
                    FileChangeStatus::Renamed
                } else {
                    kind.status()
                },
                state,
                hunks: hunks
                    .iter()
                    .map(|hunk| HunkReview {
                        hunk_id: hunk.hunk_id.clone(),
                        state: hunk_state,
                    })
                    .collect(),
            });
            ops.push(ChangeSetOp {
                kind,
                path: op_path,
                to: source.as_ref().map(|_| display),
                base: None,
                new_bytes: match kind {
                    OpKind::Create | OpKind::Update => post,
                    OpKind::Delete | OpKind::Rename => None,
                },
                pre_hash: file.pre_hash,
                post_hash: file.post_hash,
                added: file.added,
                removed: file.removed,
                hunks,
            });
        }
        if ops.is_empty() {
            return false;
        }
        let mut stored = StoredChangeSet {
            changeset: ChangeSet {
                id: record.changeset_id,
                workspace_id: record.workspace_id,
                session_id: record.session_id,
                turn_id: record.turn_id,
                tool_call_id: record.tool_call_id,
                source: record.source,
                created_ms: record.created_ms,
                ops,
            },
            files,
            state: ReviewState::Unreviewed,
        };
        recalc_changeset(&mut stored);
        self.review_store_mut().insert(stored);
        true
    }
}

impl Workspace {
    /// Applies a review action (keep or revert).
    pub async fn review(
        &self,
        request: &ReviewRequest,
    ) -> Result<ChangesetReviewResult, WorkspaceError> {
        match request.action {
            ReviewAction::Keep => self.keep(request),
            ReviewAction::Revert => self.revert(request).await,
        }
    }

    /// Returns the stored ChangeSet, useful for `changeset/get`.
    pub fn changeset(&self, id: &ChangeSetId) -> Option<StoredChangeSet> {
        self.review_store().get(id).cloned()
    }

    /// Stored ChangeSets of a turn, newest first.
    pub fn turn_changesets(&self, turn_id: &TurnId) -> Vec<StoredChangeSet> {
        self.review_store()
            .for_turn(turn_id)
            .into_iter()
            .cloned()
            .collect()
    }

    /// Every ChangeSet recorded in this workspace, in apply order.
    pub fn changesets(&self) -> Vec<StoredChangeSet> {
        self.review_store().list().into_iter().cloned().collect()
    }

    /// Replays one persisted `changeset_review` record (F4b). Returns false when
    /// the ChangeSet is unknown to this engine.
    pub fn apply_review_state(
        &self,
        changeset_id: &ChangeSetId,
        path: Option<&str>,
        hunk_id: Option<&HunkId>,
        review_state: &str,
    ) -> bool {
        let Some(state) = parse_review_state(review_state) else {
            return false;
        };
        let mut store = self.review_store_mut();
        let Some(stored) = store.get_mut(changeset_id) else {
            return false;
        };
        let Some(file) = stored
            .files
            .iter_mut()
            .find(|file| path.is_none_or(|value| same_path(value, &file.path)))
        else {
            return false;
        };
        match hunk_id {
            Some(hunk_id) => {
                let Some(hunk) = file.hunks.iter_mut().find(|hunk| hunk.hunk_id == *hunk_id) else {
                    return false;
                };
                hunk.state = state;
                recalc_file(file);
            }
            None => {
                file.state = state;
                match state {
                    ReviewState::Kept | ReviewState::Reverted => {
                        for hunk in &mut file.hunks {
                            hunk.state = state;
                        }
                    }
                    ReviewState::Unreviewed => {
                        for hunk in &mut file.hunks {
                            hunk.state = ReviewState::Unreviewed;
                        }
                    }
                    ReviewState::Conflict => {}
                }
            }
        }
        recalc_changeset(stored);
        true
    }

    fn keep(&self, request: &ReviewRequest) -> Result<ChangesetReviewResult, WorkspaceError> {
        let ids = self.review_target_ids(request)?;
        if ids.is_empty() {
            return Err(WorkspaceError::InvalidParams(
                "no ChangeSet matches the review request".to_string(),
            ));
        }
        let mut store = self.review_store_mut();
        for id in ids {
            let Some(stored) = store.get_mut(&id) else {
                continue;
            };
            match request.scope {
                ReviewScope::All => {
                    stored.state = ReviewState::Kept;
                    for file in &mut stored.files {
                        file.state = ReviewState::Kept;
                        for hunk in &mut file.hunks {
                            hunk.state = ReviewState::Kept;
                        }
                    }
                }
                ReviewScope::File => {
                    for file in &mut stored.files {
                        if request
                            .targets
                            .iter()
                            .any(|target| same_path(target, &file.path))
                        {
                            file.state = ReviewState::Kept;
                            for hunk in &mut file.hunks {
                                hunk.state = ReviewState::Kept;
                            }
                        }
                    }
                }
                ReviewScope::Hunk => {
                    for file in &mut stored.files {
                        for hunk in &mut file.hunks {
                            if request
                                .targets
                                .iter()
                                .any(|target| target == hunk.hunk_id.as_str())
                            {
                                hunk.state = ReviewState::Kept;
                            }
                        }
                        recalc_file(file);
                    }
                }
            }
            recalc_changeset(stored);
        }
        Ok(ChangesetReviewResult {
            reverted: Vec::new(),
            conflicts: Vec::new(),
            // Updated summaries need index data; the host fills them in.
            changesets: Vec::new(),
        })
    }

    async fn revert(
        &self,
        request: &ReviewRequest,
    ) -> Result<ChangesetReviewResult, WorkspaceError> {
        let ids = self.review_target_ids(request)?;
        let mut jobs: Vec<StoredChangeSet> = Vec::new();
        {
            let store = self.review_store();
            for id in ids {
                if let Some(stored) = store.get(&id) {
                    jobs.push(stored.clone());
                }
            }
        }
        if jobs.is_empty() {
            return Err(WorkspaceError::InvalidParams(
                "no ChangeSet matches the review request".to_string(),
            ));
        }
        let mut result = ChangesetReviewResult {
            reverted: Vec::new(),
            conflicts: Vec::new(),
            // Updated summaries need index data; the host fills them in.
            changesets: Vec::new(),
        };
        let mut updates: Vec<StateUpdate> = Vec::new();

        for job in jobs {
            let selected = select_ops(&job, request)?;
            let mut inverse_ops = Vec::new();
            for op in selected {
                let outcome = self.build_inverse(&job, &op, request)?;
                inverse_ops.extend(outcome.ops);
                result.reverted.extend(outcome.reverted);
                result.conflicts.extend(outcome.conflicts);
                updates.extend(outcome.updates);
            }
            if !inverse_ops.is_empty() {
                let meta = crate::changeset::ChangeSetMeta {
                    source: ChangeSource::Revert,
                    session_id: job.changeset.session_id.clone(),
                    turn_id: job.changeset.turn_id.clone(),
                    tool_call_id: None,
                };
                let inverse = crate::changeset::new_changeset(self.id().clone(), meta, inverse_ops);
                self.commit(inverse).await?;
            }
        }

        if result.reverted.is_empty() && result.conflicts.is_empty() && updates.is_empty() {
            return Err(WorkspaceError::InvalidParams(
                "review target does not belong to the ChangeSet".to_string(),
            ));
        }

        let mut store = self.review_store_mut();
        for update in updates {
            let Some(stored) = store.get_mut(&update.changeset) else {
                continue;
            };
            let Some(file) = stored
                .files
                .iter_mut()
                .find(|file| file.path == update.path)
            else {
                continue;
            };
            match update.hunk_id {
                Some(hunk_id) => {
                    if let Some(hunk) = file.hunks.iter_mut().find(|hunk| hunk.hunk_id == hunk_id) {
                        hunk.state = update.state;
                    }
                    recalc_file(file);
                }
                None => {
                    file.state = update.state;
                    if update.state == ReviewState::Reverted {
                        for hunk in &mut file.hunks {
                            hunk.state = ReviewState::Reverted;
                        }
                    }
                }
            }
            recalc_changeset(stored);
        }
        Ok(result)
    }

    fn review_target_ids(
        &self,
        request: &ReviewRequest,
    ) -> Result<Vec<ChangeSetId>, WorkspaceError> {
        match (&request.changeset_id, &request.turn_id) {
            (Some(id), _) => {
                if self.review_store().get(id).is_none() {
                    return Err(WorkspaceError::NotFound(id.to_string()));
                }
                Ok(vec![id.clone()])
            }
            (None, Some(turn)) => {
                let store = self.review_store();
                let ids: Vec<ChangeSetId> = store
                    .for_turn(turn)
                    .into_iter()
                    .map(|stored| stored.changeset.id.clone())
                    .collect();
                Ok(ids)
            }
            (None, None) => Err(WorkspaceError::InvalidParams(
                "review needs changeset_id or turn_id".to_string(),
            )),
        }
    }

    /// Builds the inverse of one op, or reports why its context no longer
    /// matches.
    fn build_inverse(
        &self,
        stored: &StoredChangeSet,
        op: &ChangeSetOp,
        request: &ReviewRequest,
    ) -> Result<OpOutcome, WorkspaceError> {
        let mut outcome = OpOutcome {
            ops: Vec::new(),
            reverted: Vec::new(),
            conflicts: Vec::new(),
            updates: Vec::new(),
        };
        let hunk_targets = hunk_targets(request, op);
        if request.scope == ReviewScope::Hunk && hunk_targets.is_empty() {
            return Ok(outcome);
        }
        if request.scope != ReviewScope::Hunk
            && let Some(ops) = self.file_level_inverse(op)?
        {
            outcome.reverted.push(path_string(&op_display_path(op)));
            outcome.updates.push(StateUpdate {
                changeset: stored.changeset.id.clone(),
                path: op_display_path(op),
                hunk_id: None,
                state: ReviewState::Reverted,
            });
            outcome.ops = ops;
            return Ok(outcome);
        }
        self.hunk_level_inverse(stored, op, &hunk_targets, request, &mut outcome)?;
        if request.scope != ReviewScope::Hunk
            && outcome.ops.is_empty()
            && outcome.conflicts.is_empty()
        {
            let current = self.absolute_path(&self.current_location(op))?;
            let actual = read_file_with_version(&current)
                .map(|(_, version)| version)
                .unwrap_or_else(|_| zero_token());
            outcome.conflicts.push(ReviewConflict {
                path: path_string(&op_display_path(op)),
                expected: Some(expected_token(op)),
                actual: Some(actual),
                hunk_id: None,
                reason: "Tệp đã thay đổi sau ChangeSet; không hoàn tác được phần nào.".to_string(),
            });
            outcome.updates.push(StateUpdate {
                changeset: stored.changeset.id.clone(),
                path: op_display_path(op),
                hunk_id: None,
                state: ReviewState::Conflict,
            });
        }
        Ok(outcome)
    }

    /// File-level inverse when the current file still has the ChangeSet's
    /// post-image hash.
    fn file_level_inverse(
        &self,
        op: &ChangeSetOp,
    ) -> Result<Option<Vec<ChangeSetOp>>, WorkspaceError> {
        match op.kind {
            OpKind::Update => {
                if let Some(to) = &op.to {
                    let (bytes, version) = match read_file_with_version(&self.absolute_path(to)?) {
                        Ok(value) => value,
                        Err(_) => return Ok(None),
                    };
                    if Some(sha256_hex(&bytes)) != op.post_hash {
                        return Ok(None);
                    }
                    if self.absolute_path(&op.path)?.exists() {
                        return Ok(None);
                    }
                    let pre = self.pre_image(op)?;
                    let hunks =
                        diff_hunks(&path_string(&op.path), "", &decode_for_diff(&op.path, &pre));
                    let create = ChangeSetOp {
                        kind: OpKind::Create,
                        path: op.path.clone(),
                        to: None,
                        base: None,
                        new_bytes: Some(pre.clone()),
                        pre_hash: None,
                        post_hash: Some(sha256_hex(&pre)),
                        added: hunks.iter().map(|hunk| hunk.new_lines).sum(),
                        removed: 0,
                        hunks,
                    };
                    let delete = ChangeSetOp {
                        kind: OpKind::Delete,
                        path: to.clone(),
                        to: None,
                        base: Some(version),
                        new_bytes: None,
                        pre_hash: op.post_hash.clone(),
                        post_hash: None,
                        added: 0,
                        removed: op.added,
                        hunks: Vec::new(),
                    };
                    return Ok(Some(vec![create, delete]));
                }
                let (bytes, version) = match read_file_with_version(&self.absolute_path(&op.path)?)
                {
                    Ok(value) => value,
                    Err(_) => return Ok(None),
                };
                if Some(sha256_hex(&bytes)) != op.post_hash {
                    return Ok(None);
                }
                Ok(Some(vec![self.update_to_pre(op, version, &bytes)?]))
            }
            OpKind::Create => {
                let (bytes, version) = match read_file_with_version(&self.absolute_path(&op.path)?)
                {
                    Ok(value) => value,
                    Err(_) => return Ok(None),
                };
                if Some(sha256_hex(&bytes)) != op.post_hash {
                    return Ok(None);
                }
                Ok(Some(vec![ChangeSetOp {
                    kind: OpKind::Delete,
                    path: op.path.clone(),
                    to: None,
                    base: Some(version),
                    new_bytes: None,
                    pre_hash: op.post_hash.clone(),
                    post_hash: None,
                    added: 0,
                    removed: op.added,
                    hunks: Vec::new(),
                }]))
            }
            OpKind::Delete => {
                if self.absolute_path(&op.path)?.exists() {
                    return Ok(None);
                }
                let pre = self.pre_image(op)?;
                let hunks =
                    diff_hunks(&path_string(&op.path), "", &decode_for_diff(&op.path, &pre));
                Ok(Some(vec![ChangeSetOp {
                    kind: OpKind::Create,
                    path: op.path.clone(),
                    to: None,
                    base: None,
                    new_bytes: Some(pre.clone()),
                    pre_hash: None,
                    post_hash: Some(sha256_hex(&pre)),
                    added: hunks.iter().map(|hunk| hunk.new_lines).sum(),
                    removed: 0,
                    hunks,
                }]))
            }
            OpKind::Rename => {
                let Some(to) = &op.to else {
                    return Ok(None);
                };
                if self.absolute_path(&op.path)?.exists() {
                    return Ok(None);
                }
                let (bytes, version) = match read_file_with_version(&self.absolute_path(to)?) {
                    Ok(value) => value,
                    Err(_) => return Ok(None),
                };
                if Some(sha256_hex(&bytes)) != op.post_hash {
                    return Ok(None);
                }
                Ok(Some(vec![ChangeSetOp {
                    kind: OpKind::Rename,
                    path: to.clone(),
                    to: Some(op.path.clone()),
                    base: Some(version),
                    new_bytes: None,
                    pre_hash: op.post_hash.clone(),
                    post_hash: op.post_hash.clone(),
                    added: 0,
                    removed: 0,
                    hunks: Vec::new(),
                }]))
            }
        }
    }

    fn update_to_pre(
        &self,
        op: &ChangeSetOp,
        version: VersionToken,
        current_bytes: &[u8],
    ) -> Result<ChangeSetOp, WorkspaceError> {
        let pre = self.pre_image(op)?;
        let current_text = decode_for_diff(&op.path, current_bytes);
        let pre_text = decode_for_diff(&op.path, &pre);
        let hunks = diff_hunks(&path_string(&op.path), &current_text, &pre_text);
        Ok(ChangeSetOp {
            kind: OpKind::Update,
            path: op.path.clone(),
            to: None,
            base: Some(version),
            pre_hash: Some(sha256_hex(current_bytes)),
            post_hash: Some(sha256_hex(&pre)),
            added: hunks.iter().map(|hunk| hunk.new_lines).sum(),
            removed: hunks.iter().map(|hunk| hunk.old_lines).sum(),
            hunks,
            new_bytes: Some(pre),
        })
    }

    fn pre_image(&self, op: &ChangeSetOp) -> Result<Vec<u8>, WorkspaceError> {
        let Some(hash) = &op.pre_hash else {
            return Err(WorkspaceError::Internal(
                "op has no pre-image hash".to_string(),
            ));
        };
        let hash =
            Sha256Hex::parse(hash).map_err(|error| WorkspaceError::Internal(error.to_string()))?;
        Ok(self.objects().get(&hash)?)
    }

    fn hunk_level_inverse(
        &self,
        stored: &StoredChangeSet,
        op: &ChangeSetOp,
        hunk_targets: &HashSet<HunkId>,
        request: &ReviewRequest,
        outcome: &mut OpOutcome,
    ) -> Result<(), WorkspaceError> {
        let expected = expected_token(op);
        let current_relative = self.current_location(op);
        let current_path = self.absolute_path(&current_relative)?;
        let (current_bytes, current_version) = match read_file_with_version(&current_path) {
            Ok(value) => value,
            Err(_) => {
                for hunk in selected_hunks(op, hunk_targets) {
                    outcome.conflicts.push(ReviewConflict {
                        path: path_string(&current_relative),
                        expected: Some(expected.clone()),
                        actual: None,
                        hunk_id: Some(hunk.hunk_id.clone()),
                        reason: "Không đọc được tệp hiện tại (đã bị xóa hoặc đổi tên?)."
                            .to_string(),
                    });
                    outcome.updates.push(StateUpdate {
                        changeset: stored.changeset.id.clone(),
                        path: op_display_path(op),
                        hunk_id: Some(hunk.hunk_id.clone()),
                        state: ReviewState::Conflict,
                    });
                }
                outcome.updates.push(StateUpdate {
                    changeset: stored.changeset.id.clone(),
                    path: op_display_path(op),
                    hunk_id: None,
                    state: ReviewState::Conflict,
                });
                return Ok(());
            }
        };
        let document = match Document::load(&current_path, &current_bytes) {
            Ok(document) => document,
            Err(_) => {
                for hunk in selected_hunks(op, hunk_targets) {
                    outcome.conflicts.push(ReviewConflict {
                        path: path_string(&current_relative),
                        expected: Some(expected.clone()),
                        actual: Some(current_version.clone()),
                        hunk_id: Some(hunk.hunk_id.clone()),
                        reason: "Tệp hiện tại không còn là văn bản đọc được.".to_string(),
                    });
                    outcome.updates.push(StateUpdate {
                        changeset: stored.changeset.id.clone(),
                        path: op_display_path(op),
                        hunk_id: Some(hunk.hunk_id.clone()),
                        state: ReviewState::Conflict,
                    });
                }
                return Ok(());
            }
        };
        let current_lf = document.lf_text();
        let mut working = current_lf.clone();
        let mut applied = Vec::new();
        let mut conflicted = Vec::new();
        for hunk in selected_hunks(op, hunk_targets) {
            match apply_inverse_hunk(&working, hunk) {
                Some(next) => {
                    working = next;
                    applied.push(hunk.hunk_id.clone());
                }
                None => conflicted.push(hunk.hunk_id.clone()),
            }
        }
        for hunk_id in &applied {
            outcome.reverted.push(hunk_id.as_str().to_string());
            outcome.updates.push(StateUpdate {
                changeset: stored.changeset.id.clone(),
                path: op_display_path(op),
                hunk_id: Some(hunk_id.clone()),
                state: ReviewState::Reverted,
            });
        }
        for hunk_id in &conflicted {
            outcome.conflicts.push(ReviewConflict {
                path: path_string(&current_relative),
                expected: Some(expected.clone()),
                actual: Some(current_version.clone()),
                hunk_id: Some(hunk_id.clone()),
                reason: "Ngữ cảnh của hunk đã thay đổi; không hoàn tác tự động được.".to_string(),
            });
            outcome.updates.push(StateUpdate {
                changeset: stored.changeset.id.clone(),
                path: op_display_path(op),
                hunk_id: Some(hunk_id.clone()),
                state: ReviewState::Conflict,
            });
        }
        if applied.is_empty() {
            return Ok(());
        }
        let new_bytes = document.encode_edited(&current_lf, &working)?;
        let hunks = diff_hunks(&path_string(&current_relative), &current_lf, &working);
        outcome.ops.push(ChangeSetOp {
            kind: OpKind::Update,
            path: current_relative,
            to: None,
            base: Some(current_version.clone()),
            pre_hash: Some(sha256_hex(&current_bytes)),
            post_hash: Some(sha256_hex(&new_bytes)),
            added: hunks.iter().map(|hunk| hunk.new_lines).sum(),
            removed: hunks.iter().map(|hunk| hunk.old_lines).sum(),
            hunks,
            new_bytes: Some(new_bytes),
        });
        if conflicted.is_empty() && !applied.is_empty() && request.scope != ReviewScope::Hunk {
            outcome.updates.push(StateUpdate {
                changeset: stored.changeset.id.clone(),
                path: op_display_path(op),
                hunk_id: None,
                state: ReviewState::Reverted,
            });
        }
        Ok(())
    }

    /// Path where the ChangeSet's bytes currently live: for a moved update the
    /// destination, otherwise the op path.
    fn current_location(&self, op: &ChangeSetOp) -> PathBuf {
        if let Some(to) = &op.to
            && self
                .absolute_path(to)
                .map(|path| path.exists())
                .unwrap_or(false)
            && !self
                .absolute_path(&op.path)
                .map(|path| path.exists())
                .unwrap_or(false)
        {
            return to.clone();
        }
        op.path.clone()
    }

    fn absolute_path(&self, relative: &Path) -> Result<PathBuf, WorkspaceError> {
        let display = path_string(relative);
        let resolved = resolve(self, &display, None)?;
        Ok(resolved.absolute)
    }
}
