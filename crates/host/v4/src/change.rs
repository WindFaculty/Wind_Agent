//! `change.*`: change sets, review, diffs and the files a session touched.

use windagent_api_v4::error::{ApiError, ErrorCode, ErrorDetails};
use windagent_api_v4::ns::change::{
    Change, ChangeDiffGet, ChangeDiffGetParams, ChangeDiffGetResult, ChangeFile, ChangeFileList,
    ChangeFileListParams, ChangeFileListResult, ChangeGet, ChangeGetParams, ChangeHunk, ChangeList,
    ChangeListParams, ChangeListResult, ChangeReview, ChangeReviewParams, ChangeReviewResult,
    ChangeSummary, ReviewAction, ReviewConflict, ReviewTarget, SessionFileChange,
};
use windagent_api_v4::ns::session::{FileChange, FileChangeKind, SessionTopic};
use windagent_api_v4::ns::workspace::WorkspaceTopic;
use windagent_api_v4::value::{Cursor, SafeU64};
use windagent_rpc::Router;
use windagent_workspace::{ChangeSetHunk, OpKind, StoredChangeSet, paths::path_string};

use super::{Bridge, Result, convert, error};

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<ChangeList, _, _>(|bridge, params| async move { list(&bridge, params).await });
    router.handle::<ChangeGet, _, _>(|bridge, params| async move { get(&bridge, params).await });
    router
        .handle::<ChangeDiffGet, _, _>(|bridge, params| async move { diff(&bridge, params).await });
    router.handle::<ChangeReview, _, _>(
        |bridge, params| async move { review(&bridge, params).await },
    );
    router.handle::<ChangeFileList, _, _>(|bridge, params| async move {
        file_list(&bridge, params).await
    });
}

/// One change set as every client sees it; also used for `review.changed`.
pub(super) async fn load(bridge: &Bridge, change_id: &str, path: Option<&str>) -> Result<Change> {
    bridge.state.wait_journals().await;
    let detail = windagent_host_sessions::changeset::ops::get(
        &bridge.state,
        &windagent_types::ChangeSetId::from(change_id),
        path,
    )
    .await
    .map_err(error::from_code)?;
    Ok(change(detail))
}

fn change(result: windagent_host_sessions::changeset::ops::ChangeSetDetail) -> Change {
    Change {
        change_id: result.changeset_id.as_str().into(),
        workspace_id: result.workspace_id.as_str().into(),
        session_id: result.session_id.as_ref().map(|id| id.as_str().into()),
        turn_id: result.turn_id.as_ref().map(|id| id.as_str().into()),
        tool_call_id: result.tool_call_id.as_ref().map(|id| id.as_str().into()),
        source: convert::change_source(result.source),
        review_state: convert::review_state(result.review_state),
        created_ms: convert::num(result.created_ms),
        model_ref: result.model_ref.map(convert::model_ref),
        files: result.files.into_iter().map(change_file).collect(),
    }
}

fn change_file(file: windagent_workspace_api::ChangeSetFile) -> ChangeFile {
    ChangeFile {
        path: file.path,
        kind: file_kind(file.status),
        old_path: file.old_path,
        review_state: convert::review_state(file.review_state),
        added_lines: convert::num(file.added),
        removed_lines: convert::num(file.removed),
        hunks: file
            .hunks
            .into_iter()
            .map(|hunk| ChangeHunk {
                hunk_id: hunk.hunk_id.as_str().into(),
                old_start: convert::num(hunk.old_start),
                old_lines: convert::num(hunk.old_lines),
                new_start: convert::num(hunk.new_start),
                new_lines: convert::num(hunk.new_lines),
                preview: hunk.preview,
                review_state: convert::review_state(hunk.review_state),
            })
            .collect(),
        binary: file.binary,
        before: file.pre_content_ref.map(|hash| hash.as_str().into()),
        after: file.post_content_ref.map(|hash| hash.as_str().into()),
    }
}

fn file_kind(status: windagent_workspace_api::FileChangeStatus) -> FileChangeKind {
    match status {
        windagent_workspace_api::FileChangeStatus::Added => FileChangeKind::Created,
        windagent_workspace_api::FileChangeStatus::Modified => FileChangeKind::Modified,
        windagent_workspace_api::FileChangeStatus::Deleted => FileChangeKind::Deleted,
        windagent_workspace_api::FileChangeStatus::Renamed => FileChangeKind::Renamed,
    }
}

async fn get(bridge: &Bridge, params: ChangeGetParams) -> Result<Change> {
    let change = load(bridge, params.change_id.as_str(), params.path.as_deref()).await?;
    if params.path.is_some() && change.files.is_empty() {
        return Err(ApiError::new(
            ErrorCode::NotFound,
            "Không tìm thấy tệp trong thay đổi này.",
        )
        .with_details(ErrorDetails {
            path: params.path,
            ..ErrorDetails::default()
        }));
    }
    Ok(change)
}

async fn list(bridge: &Bridge, params: ChangeListParams) -> Result<ChangeListResult> {
    let after = params
        .cursor
        .as_ref()
        .map(|cursor| {
            let (created, id) = cursor
                .as_str()
                .split_once('|')
                .ok_or_else(crate::session::bad_cursor)?;
            let created: u64 = created.parse().map_err(|_| crate::session::bad_cursor())?;
            Ok((created, id.to_owned()))
        })
        .transpose()?;
    let workspace_id = params.workspace_id.as_str();
    let watermark = bridge.hub.watermark::<WorkspaceTopic>(Some(workspace_id));
    bridge.state.wait_journals().await;
    let query = windagent_host_sessions::changeset::ops::ListQuery {
        workspace_id: Some(windagent_types::WorkspaceId::from(workspace_id)),
        session_id: params
            .session_id
            .as_ref()
            .map(|id| windagent_types::SessionId::from(id.as_str())),
        turn_id: params
            .turn_id
            .as_ref()
            .map(|id| windagent_types::TurnId::from(id.as_str())),
        review_state: params.review_state.map(convert::domain_review_state),
        status: None,
    };
    let listed = windagent_host_sessions::changeset::ops::list(&bridge.state, &query)
        .await
        .map_err(error::from_code)?;
    // The store lists newest first, with ties broken by ascending ID; the cursor is the
    // position after that order.
    let rest: Vec<_> = listed
        .into_iter()
        .filter(|summary| {
            after.as_ref().is_none_or(|(created, id)| {
                let at = summary.created_ms.get();
                at < *created || (at == *created && summary.changeset_id.as_str() > id.as_str())
            })
        })
        .collect();
    let limit = crate::session::page_size(params.limit);
    let more = rest.len() > limit;
    let mut page = rest;
    page.truncate(limit);
    let next_cursor = more.then(|| {
        page.last().map(|summary| {
            Cursor::from(format!(
                "{}|{}",
                summary.created_ms.get(),
                summary.changeset_id.as_str()
            ))
        })
    });
    let next_cursor = next_cursor.flatten();
    let mut items = Vec::with_capacity(page.len());
    for summary in page {
        let full = load(bridge, summary.changeset_id.as_str(), None).await?;
        items.push(ChangeSummary {
            change_id: full.change_id,
            workspace_id: full.workspace_id,
            session_id: full.session_id,
            turn_id: full.turn_id,
            tool_call_id: full.tool_call_id,
            source: full.source,
            review_state: full.review_state,
            files: full
                .files
                .into_iter()
                .map(|file| FileChange {
                    path: file.path,
                    kind: file.kind,
                    old_path: file.old_path,
                    added_lines: file.added_lines,
                    removed_lines: file.removed_lines,
                })
                .collect(),
            added_lines: convert::num(summary.added),
            removed_lines: convert::num(summary.removed),
            created_ms: convert::num(summary.created_ms),
        });
    }
    Ok(ChangeListResult {
        items,
        next_cursor,
        watermark,
    })
}

async fn diff(bridge: &Bridge, params: ChangeDiffGetParams) -> Result<ChangeDiffGetResult> {
    bridge.state.wait_journals().await;
    let id = windagent_types::ChangeSetId::from(params.change_id.as_str());
    let found = windagent_host_sessions::changeset::ops::get(&bridge.state, &id, None)
        .await
        .map_err(error::from_code)?;
    let workspace_id = found.workspace_id;
    let actor = bridge
        .state
        .ensure_workspace(&workspace_id)
        .await
        .map_err(error::from_code)?;
    let stored: StoredChangeSet = actor
        .workspace
        .changeset(&id)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "Không tìm thấy thay đổi này."))?;
    let file = stored
        .files
        .iter()
        .find(|file| path_string(&file.path) == params.path)
        .or_else(|| {
            stored.files.iter().find(|file| {
                file.old_path
                    .as_deref()
                    .is_some_and(|old| path_string(old) == params.path)
            })
        })
        .ok_or_else(|| {
            ApiError::new(
                ErrorCode::NotFound,
                "Không tìm thấy tệp trong thay đổi này.",
            )
            .with_details(ErrorDetails {
                path: Some(params.path.clone()),
                ..ErrorDetails::default()
            })
        })?;
    let path = path_string(&file.path);
    let old_path = file.old_path.as_deref().map(path_string);
    let op = stored
        .changeset
        .ops
        .iter()
        .find(|op| op.path == file.path || op.to.as_deref() == Some(file.path.as_path()));
    let (binary, text) = match op {
        Some(op) => {
            let binary = op.hunks.is_empty() && op.kind != OpKind::Rename && op.to.is_none();
            let old = old_path.as_deref().unwrap_or(path.as_str());
            (
                binary,
                if binary {
                    String::new()
                } else {
                    unified_diff(old, &path, &op.hunks)
                },
            )
        }
        None => (true, String::new()),
    };
    let objects = actor.workspace.objects().clone();
    let hash = tokio::task::spawn_blocking(move || objects.put_bytes(text.as_bytes()))
        .await
        .map_err(error::internal)?
        .map_err(error::internal)?;
    Ok(ChangeDiffGetResult {
        diff: hash.as_str().into(),
        binary,
    })
}

fn unified_diff(old_path: &str, new_path: &str, hunks: &[ChangeSetHunk]) -> String {
    let mut out = format!("--- a/{old_path}\n+++ b/{new_path}\n");
    for hunk in hunks {
        let before = line_count(&hunk.match_before);
        let after = line_count(&hunk.match_after);
        let old_total = before + hunk.old_lines + after;
        let new_total = before + hunk.new_lines + after;
        // Standard diff counts the empty side from the line before it, 0 at the top.
        let old_start = hunk
            .old_start
            .saturating_sub(before)
            .saturating_sub(u64::from(old_total == 0));
        let new_start = hunk
            .new_start
            .saturating_sub(before)
            .saturating_sub(u64::from(new_total == 0));
        out.push_str(&format!(
            "@@ -{old_start},{old_total} +{new_start},{new_total} @@\n"
        ));
        push_lines(&mut out, ' ', &hunk.match_before);
        push_lines(&mut out, '-', &hunk.old_text);
        push_lines(&mut out, '+', &hunk.new_text);
        push_lines(&mut out, ' ', &hunk.match_after);
    }
    out
}

fn line_count(text: &str) -> u64 {
    text.split_inclusive('\n').count() as u64
}

fn push_lines(out: &mut String, sign: char, text: &str) {
    for line in text.split_inclusive('\n') {
        out.push(sign);
        out.push_str(line);
        if !line.ends_with('\n') {
            out.push_str("\n\\ No newline at end of file\n");
        }
    }
}

async fn review(bridge: &Bridge, params: ChangeReviewParams) -> Result<ChangeReviewResult> {
    if params.change_id.is_none() && params.turn_id.is_none() {
        return Err(error::invalid("change_id", "Cần change_id hoặc turn_id."));
    }
    let (scope, targets) = match &params.target {
        ReviewTarget::All => (windagent_workspace_api::ReviewScope::All, Vec::new()),
        ReviewTarget::Files { paths } => {
            (windagent_workspace_api::ReviewScope::File, paths.clone())
        }
        ReviewTarget::Hunks { hunk_ids } => (
            windagent_workspace_api::ReviewScope::Hunk,
            hunk_ids.iter().map(|id| id.0.clone()).collect(),
        ),
    };
    let action = match params.action {
        ReviewAction::Keep => windagent_workspace_api::ReviewAction::Keep,
        ReviewAction::Revert => windagent_workspace_api::ReviewAction::Revert,
    };
    let input = windagent_host_sessions::changeset::ops::ReviewInput {
        changeset_id: params
            .change_id
            .as_ref()
            .map(|id| windagent_types::ChangeSetId::from(id.as_str())),
        turn_id: params
            .turn_id
            .as_ref()
            .map(|id| windagent_types::TurnId::from(id.as_str())),
        scope,
        targets,
        action,
    };
    bridge.state.wait_journals().await;
    let result = windagent_host_sessions::changeset::ops::review(&bridge.state, input)
        .await
        .map_err(error::from_code)?;
    bridge.settled().await;
    let mut changes = Vec::with_capacity(result.changesets.len());
    for summary in &result.changesets {
        changes.push(load(bridge, summary.changeset_id.as_str(), None).await?);
    }
    Ok(ChangeReviewResult {
        reverted: result.reverted,
        conflicts: result
            .conflicts
            .into_iter()
            .map(|conflict| ReviewConflict {
                path: conflict.path,
                expected: conflict.expected.map(convert::file_version),
                actual: conflict.actual.map(convert::file_version),
                hunk_id: conflict.hunk_id.map(|id| id.as_str().into()),
                reason: conflict.reason,
            })
            .collect(),
        changes,
    })
}

async fn file_list(bridge: &Bridge, params: ChangeFileListParams) -> Result<ChangeFileListResult> {
    let session_id = windagent_types::SessionId::from(params.session_id.as_str());
    let actor = bridge
        .state
        .open_session(&session_id)
        .await
        .map_err(error::from_code)?;
    let workspace_id = actor.workspace_id.clone();
    bridge.settled().await;
    let watermark = bridge
        .hub
        .watermark::<SessionTopic>(Some(params.session_id.as_str()));
    let workspace = bridge
        .state
        .ensure_workspace(&workspace_id)
        .await
        .map_err(error::from_code)?;
    Ok(ChangeFileListResult {
        items: latest_files(workspace.workspace.changesets(), &session_id),
        watermark,
    })
}

/// One entry per path of the session's change sets, with the newest change
/// set that touched it.
fn latest_files(
    changesets: Vec<StoredChangeSet>,
    session_id: &windagent_types::SessionId,
) -> Vec<SessionFileChange> {
    let mut latest: std::collections::HashMap<String, SessionFileChange> =
        std::collections::HashMap::new();
    for stored in changesets {
        if stored.changeset.session_id.as_ref() != Some(session_id) {
            continue;
        }
        let created = stored.changeset.created_ms;
        let change_id = stored.changeset.id.as_str();
        for file in stored.files {
            let path = path_string(&file.path);
            let known = latest.get(&path);
            if let Some(known) = known
                && (known.changed_ms.get() > created
                    || (known.changed_ms.get() == created && known.change_id.as_str() >= change_id))
            {
                continue;
            }
            latest.insert(
                path.clone(),
                SessionFileChange {
                    path,
                    kind: file_kind(file.status),
                    old_path: file.old_path.as_deref().map(path_string),
                    change_id: change_id.into(),
                    changed_ms: SafeU64::new(created),
                },
            );
        }
    }
    let mut items: Vec<_> = latest.into_values().collect();
    items.sort_by(|left, right| {
        right
            .changed_ms
            .get()
            .cmp(&left.changed_ms.get())
            .then_with(|| left.path.cmp(&right.path))
    });
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_workspace::{ChangeSet, FileReview, ReviewState};

    fn stored(
        id: &str,
        session: Option<&str>,
        created_ms: u64,
        files: &[(
            &str,
            Option<&str>,
            windagent_workspace_api::FileChangeStatus,
        )],
    ) -> StoredChangeSet {
        StoredChangeSet {
            changeset: ChangeSet {
                id: windagent_types::ChangeSetId::from(id),
                workspace_id: windagent_types::WorkspaceId::from("ws"),
                session_id: session.map(windagent_types::SessionId::from),
                turn_id: None,
                tool_call_id: None,
                source: windagent_workspace_api::ChangeSource::Agent,
                created_ms,
                ops: Vec::new(),
            },
            files: files
                .iter()
                .map(|(path, old_path, status)| FileReview {
                    path: path.into(),
                    old_path: old_path.map(Into::into),
                    status: *status,
                    state: ReviewState::Unreviewed,
                    hunks: Vec::new(),
                })
                .collect(),
            state: ReviewState::Unreviewed,
        }
    }

    #[test]
    fn one_entry_per_path_keeps_the_latest_change_set_of_the_session() {
        let session = windagent_types::SessionId::from("s1");
        let changes = vec![
            stored(
                "c1",
                Some("s1"),
                100,
                &[
                    (
                        "a.rs",
                        None,
                        windagent_workspace_api::FileChangeStatus::Added,
                    ),
                    (
                        "b.rs",
                        None,
                        windagent_workspace_api::FileChangeStatus::Added,
                    ),
                ],
            ),
            stored(
                "c2",
                Some("s2"),
                150,
                &[(
                    "a.rs",
                    None,
                    windagent_workspace_api::FileChangeStatus::Modified,
                )],
            ),
            stored(
                "c3",
                Some("s1"),
                200,
                &[(
                    "a.rs",
                    None,
                    windagent_workspace_api::FileChangeStatus::Modified,
                )],
            ),
            stored(
                "c4",
                Some("s1"),
                200,
                &[(
                    "b.rs",
                    Some("old.rs"),
                    windagent_workspace_api::FileChangeStatus::Renamed,
                )],
            ),
        ];
        let items = latest_files(changes, &session);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].path, "a.rs");
        assert_eq!(items[0].change_id.as_str(), "c3");
        assert_eq!(items[0].kind, FileChangeKind::Modified);
        assert_eq!(items[0].changed_ms.get(), 200);
        assert_eq!(items[1].path, "b.rs");
        assert_eq!(items[1].change_id.as_str(), "c4");
        assert_eq!(items[1].kind, FileChangeKind::Renamed);
        assert_eq!(items[1].old_path.as_deref(), Some("old.rs"));
        assert_eq!(items[1].changed_ms.get(), 200);
    }

    #[test]
    fn a_diff_has_context_and_counts_matching_its_lines() {
        let hunk = ChangeSetHunk {
            hunk_id: windagent_types::HunkId::from("h"),
            old_start: 4,
            old_lines: 0,
            new_start: 4,
            new_lines: 1,
            old_text: String::new(),
            new_text: "new\n".into(),
            match_before: "one\ntwo\n".into(),
            match_after: String::new(),
            preview: String::new(),
        };
        let text = unified_diff("a.txt", "a.txt", &[hunk]);
        assert_eq!(
            text,
            "--- a/a.txt\n+++ b/a.txt\n@@ -2,2 +2,3 @@\n one\n two\n+new\n"
        );
    }

    #[test]
    fn a_whole_new_file_starts_at_line_zero() {
        let hunk = ChangeSetHunk {
            hunk_id: windagent_types::HunkId::from("h"),
            old_start: 1,
            old_lines: 0,
            new_start: 1,
            new_lines: 1,
            old_text: String::new(),
            new_text: "only\n".into(),
            match_before: String::new(),
            match_after: String::new(),
            preview: String::new(),
        };
        let text = unified_diff("new.txt", "new.txt", &[hunk]);
        assert_eq!(
            text,
            "--- a/new.txt\n+++ b/new.txt\n@@ -0,0 +1,1 @@\n+only\n"
        );
    }
}
