mod common;

use common::{Fixture, fixture};
use windagent_types::{ChangeSetId, HunkId, TurnId};
use windagent_workspace::{ChangeSetDraft, Edit, ReviewRequest, ReviewState, WorkspaceError};
use windagent_workspace_api::{ReviewAction, ReviewScope};

async fn commit_text(fixture: &Fixture, path: &str, text: &str) -> ChangeSetId {
    let base = fixture.read_text(path).version;
    let changeset = ChangeSetDraft::new(fixture.workspace.clone())
        .update(path, &base, Edit::Text(text.to_string()))
        .expect("compile update")
        .build()
        .expect("build");
    let id = changeset.id.clone();
    fixture.workspace.commit(changeset).await.expect("commit");
    id
}

fn hunk_ids(fixture: &Fixture, id: &ChangeSetId, path: &str) -> Vec<HunkId> {
    let stored = fixture.workspace.changeset(id).expect("stored changeset");
    stored
        .files
        .iter()
        .find(|file| file.path == std::path::Path::new(path))
        .expect("file review")
        .hunks
        .iter()
        .map(|hunk| hunk.hunk_id.clone())
        .collect()
}

fn review(
    changeset: Option<ChangeSetId>,
    turn: Option<TurnId>,
    scope: ReviewScope,
    targets: Vec<String>,
    action: ReviewAction,
) -> ReviewRequest {
    ReviewRequest {
        changeset_id: changeset,
        turn_id: turn,
        scope,
        targets,
        action,
    }
}

#[tokio::test]
async fn keep_marks_the_changeset_files_and_hunks() {
    let fixture = fixture();
    fixture.write("a.txt", "a\nb\nc\nd\ne\n");
    let id = commit_text(&fixture, "a.txt", "a\nB\nc\nd\nE\n").await;

    let result = fixture
        .workspace
        .review(&review(
            Some(id.clone()),
            None,
            ReviewScope::All,
            Vec::new(),
            ReviewAction::Keep,
        ))
        .await
        .expect("keep");
    assert!(result.reverted.is_empty());
    let stored = fixture.workspace.changeset(&id).unwrap();
    assert_eq!(stored.state, ReviewState::Kept);
    assert!(
        stored
            .files
            .iter()
            .all(|file| file.state == ReviewState::Kept)
    );
}

#[tokio::test]
async fn revert_works_per_hunk_then_per_file() {
    let fixture = fixture();
    fixture.write("a.txt", "a\nb\nc\nd\ne\n");
    let id = commit_text(&fixture, "a.txt", "a\nB\nc\nd\nE\n").await;
    let hunks = hunk_ids(&fixture, &id, "a.txt");
    assert_eq!(hunks.len(), 2);

    let result = fixture
        .workspace
        .review(&review(
            Some(id.clone()),
            None,
            ReviewScope::Hunk,
            vec![hunks[0].as_str().to_string()],
            ReviewAction::Revert,
        ))
        .await
        .expect("revert hunk");
    assert_eq!(result.conflicts.len(), 0);
    assert_eq!(result.reverted, vec![hunks[0].as_str().to_string()]);
    assert_eq!(fixture.text("a.txt"), "a\nb\nc\nd\nE\n");

    let stored = fixture.workspace.changeset(&id).unwrap();
    let file = &stored.files[0];
    assert_eq!(file.hunks[0].state, ReviewState::Reverted);
    assert_eq!(file.hunks[1].state, ReviewState::Unreviewed);

    let result = fixture
        .workspace
        .review(&review(
            Some(id.clone()),
            None,
            ReviewScope::Hunk,
            vec![hunks[1].as_str().to_string()],
            ReviewAction::Revert,
        ))
        .await
        .expect("revert second hunk");
    assert_eq!(result.conflicts.len(), 0);
    assert_eq!(fixture.text("a.txt"), "a\nb\nc\nd\ne\n");
    let stored = fixture.workspace.changeset(&id).unwrap();
    assert_eq!(stored.files[0].state, ReviewState::Reverted);
    assert_eq!(stored.state, ReviewState::Reverted);
}

#[tokio::test]
async fn file_level_revert_applies_when_the_file_is_unchanged() {
    let fixture = fixture();
    fixture.write("a.txt", "original\n");
    let id = commit_text(&fixture, "a.txt", "changed\n").await;

    let result = fixture
        .workspace
        .review(&review(
            Some(id.clone()),
            None,
            ReviewScope::File,
            vec!["a.txt".to_string()],
            ReviewAction::Revert,
        ))
        .await
        .expect("revert file");
    assert_eq!(result.reverted, vec!["a.txt".to_string()]);
    assert!(result.conflicts.is_empty());
    assert_eq!(fixture.text("a.txt"), "original\n");
    let stored = fixture.workspace.changeset(&id).unwrap();
    assert_eq!(stored.state, ReviewState::Reverted);
}

#[tokio::test]
async fn file_revert_falls_back_to_hunks_after_an_external_edit() {
    let fixture = fixture();
    fixture.write("a.txt", "a\nb\nc\nd\ne\n");
    let id = commit_text(&fixture, "a.txt", "a\nB\nc\nd\nE\n").await;
    fixture.write("a.txt", "a\nB\nc\nd\nE\nz\n");

    let result = fixture
        .workspace
        .review(&review(
            Some(id.clone()),
            None,
            ReviewScope::File,
            vec!["a.txt".to_string()],
            ReviewAction::Revert,
        ))
        .await
        .expect("revert file");
    assert!(result.conflicts.is_empty(), "{:?}", result.conflicts);
    assert_eq!(result.reverted.len(), 2);
    assert_eq!(fixture.text("a.txt"), "a\nb\nc\nd\ne\nz\n");
    let stored = fixture.workspace.changeset(&id).unwrap();
    assert_eq!(stored.state, ReviewState::Reverted);
}

#[tokio::test]
async fn conflicting_hunk_is_reported_without_writing_it() {
    let fixture = fixture();
    fixture.write("a.txt", "a\nb\nc\nd\ne\n");
    let id = commit_text(&fixture, "a.txt", "a\nB\nc\nd\nE\n").await;
    let hunks = hunk_ids(&fixture, &id, "a.txt");
    fixture.write("a.txt", "a\nX\nc\nd\nE\n");

    let result = fixture
        .workspace
        .review(&review(
            Some(id.clone()),
            None,
            ReviewScope::File,
            vec!["a.txt".to_string()],
            ReviewAction::Revert,
        ))
        .await
        .expect("revert file");
    assert_eq!(result.conflicts.len(), 1, "{:?}", result.conflicts);
    assert_eq!(result.conflicts[0].path, "a.txt");
    assert_eq!(result.reverted, vec![hunks[1].as_str().to_string()]);
    assert_eq!(fixture.text("a.txt"), "a\nX\nc\nd\ne\n");

    let stored = fixture.workspace.changeset(&id).unwrap();
    assert_eq!(stored.files[0].state, ReviewState::Conflict);
    assert_eq!(stored.files[0].hunks[0].state, ReviewState::Conflict);
    assert_eq!(stored.files[0].hunks[1].state, ReviewState::Reverted);
}

#[tokio::test]
async fn a_revert_of_a_revert_restores_the_change() {
    let fixture = fixture();
    fixture.write("a.txt", "original\n");
    let first = commit_text(&fixture, "a.txt", "changed\n").await;
    fixture
        .workspace
        .review(&review(
            Some(first),
            None,
            ReviewScope::File,
            vec!["a.txt".to_string()],
            ReviewAction::Revert,
        ))
        .await
        .expect("revert");
    assert_eq!(fixture.text("a.txt"), "original\n");

    let revert = fixture
        .workspace
        .changesets()
        .into_iter()
        .find(|stored| stored.changeset.source == windagent_workspace_api::ChangeSource::Revert)
        .expect("revert changeset");
    let result = fixture
        .workspace
        .review(&review(
            Some(revert.changeset.id.clone()),
            None,
            ReviewScope::All,
            Vec::new(),
            ReviewAction::Revert,
        ))
        .await
        .expect("revert the revert");
    assert!(result.conflicts.is_empty(), "{:?}", result.conflicts);
    assert_eq!(fixture.text("a.txt"), "changed\n");
}

/// Regression: same-size rewrites inside one millisecond must not return a
/// stale cached version (the read cache used to key on millisecond mtime).
#[tokio::test]
async fn rapid_same_size_rewrites_never_read_a_stale_version() {
    let fixture = fixture();
    fixture.write(
        "a.txt", "v0
",
    );
    for round in 1..=50 {
        let base = fixture.read_text("a.txt").version;
        let draft = ChangeSetDraft::new(fixture.workspace.clone())
            .update(
                "a.txt",
                &base,
                Edit::Text(format!(
                    "v{}
",
                    round % 10
                )),
            )
            .expect("base version is current")
            .build()
            .unwrap();
        fixture.workspace.commit(draft).await.unwrap();
    }
}

#[tokio::test]
async fn turn_level_revert_applies_changesets_in_reverse_order() {
    let fixture = fixture();
    fixture.write("a.txt", "v0\n");
    let turn = TurnId::from("turn-1");

    let base = fixture.read_text("a.txt").version;
    let first = ChangeSetDraft::new(fixture.workspace.clone())
        .turn(Some(turn.clone()))
        .update("a.txt", &base, Edit::Text("v1\n".to_string()))
        .unwrap()
        .build()
        .unwrap();
    fixture.workspace.commit(first).await.unwrap();

    let base = fixture.read_text("a.txt").version;
    let second = ChangeSetDraft::new(fixture.workspace.clone())
        .turn(Some(turn.clone()))
        .update("a.txt", &base, Edit::Text("v2\n".to_string()))
        .unwrap()
        .build()
        .unwrap();
    fixture.workspace.commit(second).await.unwrap();
    assert_eq!(fixture.text("a.txt"), "v2\n");
    assert_eq!(fixture.workspace.turn_changesets(&turn).len(), 2);

    fixture
        .workspace
        .review(&review(
            None,
            Some(turn),
            ReviewScope::All,
            Vec::new(),
            ReviewAction::Revert,
        ))
        .await
        .expect("turn revert");
    assert_eq!(fixture.text("a.txt"), "v0\n");
}

#[tokio::test]
async fn revert_created_and_deleted_files() {
    let fixture = fixture();
    let created = ChangeSetDraft::new(fixture.workspace.clone())
        .create("created.txt", "new\n")
        .unwrap()
        .build()
        .unwrap();
    let created_id = created.id.clone();
    fixture.workspace.commit(created).await.unwrap();
    fixture
        .workspace
        .review(&review(
            Some(created_id),
            None,
            ReviewScope::File,
            vec!["created.txt".to_string()],
            ReviewAction::Revert,
        ))
        .await
        .expect("revert create");
    assert!(!fixture.path("created.txt").exists());

    fixture.write("deleted.txt", "keep me\n");
    let base = fixture.read_text("deleted.txt").version;
    let deleted = ChangeSetDraft::new(fixture.workspace.clone())
        .delete("deleted.txt", &base)
        .unwrap()
        .build()
        .unwrap();
    let deleted_id = deleted.id.clone();
    fixture.workspace.commit(deleted).await.unwrap();
    assert!(!fixture.path("deleted.txt").exists());
    fixture
        .workspace
        .review(&review(
            Some(deleted_id),
            None,
            ReviewScope::File,
            vec!["deleted.txt".to_string()],
            ReviewAction::Revert,
        ))
        .await
        .expect("revert delete");
    assert_eq!(fixture.text("deleted.txt"), "keep me\n");
}

#[tokio::test]
async fn review_rejects_unknown_targets() {
    let fixture = fixture();
    fixture.write("a.txt", "a\n");
    let id = commit_text(&fixture, "a.txt", "b\n").await;
    let error = fixture
        .workspace
        .review(&review(
            Some(id),
            None,
            ReviewScope::File,
            vec!["missing.txt".to_string()],
            ReviewAction::Revert,
        ))
        .await
        .unwrap_err();
    assert!(
        matches!(error, WorkspaceError::InvalidParams(_)),
        "{error:?}"
    );
}

#[tokio::test]
async fn persisted_review_state_can_be_replayed_into_the_engine() {
    let fixture = fixture();
    fixture.write("a.txt", "one\n");
    let id = commit_text(&fixture, "a.txt", "two\n").await;

    assert!(
        fixture
            .workspace
            .apply_review_state(&id, None, None, "kept")
    );
    let stored = fixture.workspace.changeset(&id).expect("stored");
    assert_eq!(stored.state, ReviewState::Kept);

    let hunk = hunk_ids(&fixture, &id, "a.txt").remove(0);
    assert!(
        fixture
            .workspace
            .apply_review_state(&id, Some("a.txt"), Some(&hunk), "reverted")
    );
    let stored = fixture.workspace.changeset(&id).expect("stored");
    assert_eq!(stored.files[0].hunks[0].state, ReviewState::Reverted);
    assert!(!fixture.workspace.apply_review_state(
        &ChangeSetId::from("missing"),
        None,
        None,
        "kept"
    ));
}
