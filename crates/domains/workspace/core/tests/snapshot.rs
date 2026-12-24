mod common;

use std::fs;

use common::fixture;
use windagent_workspace::{
    ChangeSetMeta, FileChangeKind, ReviewRequest, diff, record_external_changes, snapshot,
    snapshot_with,
};
use windagent_workspace_api::{ChangeSource, ReviewAction, ReviewScope};

#[tokio::test]
async fn snapshot_diff_detects_create_update_delete_and_records_external_changes() {
    let fixture = fixture();
    fixture.write("keep.txt", "keep\n");
    fixture.write("update.txt", "v1\n");
    fixture.write("delete.txt", "gone\n");
    let pre_update = fixture.read("update.txt");
    let pre_delete = fixture.read("delete.txt");

    let before = snapshot(&fixture.workspace).expect("snapshot before");
    fixture.write("update.txt", "v2\n");
    fixture.write("create.txt", "new\n");
    fs::remove_file(fixture.path("delete.txt")).unwrap();
    let after = snapshot_with(&fixture.workspace, Some(&before)).expect("snapshot after");

    assert_eq!(
        after.files.get("keep.txt").unwrap().sha256,
        before.files.get("keep.txt").unwrap().sha256
    );
    let changes = diff(&before, &after);
    assert_eq!(changes.len(), 3);
    let kinds: Vec<(String, FileChangeKind)> = changes
        .iter()
        .map(|change| (change.path.clone(), change.kind))
        .collect();
    assert!(kinds.contains(&("create.txt".to_string(), FileChangeKind::Created)));
    assert!(kinds.contains(&("update.txt".to_string(), FileChangeKind::Updated)));
    assert!(kinds.contains(&("delete.txt".to_string(), FileChangeKind::Deleted)));

    // External agents leave their pre-images in the CAS before they run.
    fixture.workspace.objects().put_bytes(&pre_update).unwrap();
    fixture.workspace.objects().put_bytes(&pre_delete).unwrap();
    let recorded = record_external_changes(
        &fixture.workspace,
        &changes,
        ChangeSetMeta {
            source: ChangeSource::ExternalAgent,
            ..ChangeSetMeta::default()
        },
    )
    .expect("record external changes");
    assert_eq!(recorded.source, ChangeSource::ExternalAgent);
    assert_eq!(recorded.ops.len(), 3);
    // Recording never writes to disk.
    assert_eq!(fixture.text("update.txt"), "v2\n");
    assert_eq!(fixture.text("create.txt"), "new\n");
    assert!(!fixture.path("delete.txt").exists());

    fixture
        .workspace
        .review(&ReviewRequest {
            changeset_id: Some(recorded.id.clone()),
            turn_id: None,
            scope: ReviewScope::All,
            targets: Vec::new(),
            action: ReviewAction::Revert,
        })
        .await
        .expect("revert external changes");
    assert_eq!(fixture.text("update.txt"), "v1\n");
    assert_eq!(fixture.text("delete.txt"), "gone\n");
    assert!(!fixture.path("create.txt").exists());
}
