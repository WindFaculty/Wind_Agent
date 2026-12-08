#![cfg(windows)]

mod common;

use std::fs::{self, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::Arc;

use common::{fixture, fixture_with_audit};
use windagent_store::audit::year_month_from_unix_ms;
use windagent_store::{AuditLog, ProfileRoot};
use windagent_workspace::{ChangeSetDraft, Edit, ReadResult, WorkspaceError, recover_all};

const FILE_SHARE_READ_WRITE: u32 = 0x1 | 0x2;

fn seed_crash_files(fixture: &common::Fixture) {
    for index in 0..4 {
        fixture.write(
            &format!("f{index}.txt"),
            format!("original {index}\nsecond line\n"),
        );
    }
}

fn assert_crash_files_original(fixture: &common::Fixture) {
    for index in 0..4 {
        assert_eq!(
            fixture.text(&format!("f{index}.txt")),
            format!("original {index}\nsecond line\n"),
            "f{index} was not rolled back"
        );
    }
}

fn run_crash(fixture: &common::Fixture, stage: &str) {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_wa_crash"))
        .arg(fixture.profile.root())
        .arg(fixture.workspace.root())
        .arg(stage)
        .output()
        .expect("spawn crash helper");
    assert_eq!(
        output.status.code(),
        Some(99),
        "helper did not crash at {stage}; stdout={:?} stderr={:?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn commit_applies_all_ops_and_writes_a_committed_journal() {
    let fixture = fixture();
    fixture.write("edit.txt", "old\n");
    fixture.write("delete.txt", "delete me\n");
    fixture.write("rename.txt", "rename me\n");
    let edit = fixture.read_text("edit.txt").version;
    let delete = fixture.read_text("delete.txt").version;
    let rename = fixture.read_text("rename.txt").version;

    let changeset = ChangeSetDraft::new(fixture.workspace.clone())
        .source(windagent_protocol::v3::ChangeSource::Agent)
        .create("created.txt", "created\n")
        .unwrap()
        .update("edit.txt", &edit, Edit::Text("new\n".into()))
        .unwrap()
        .delete("delete.txt", &delete)
        .unwrap()
        .rename("rename.txt", "renamed.txt", &rename)
        .unwrap()
        .build()
        .unwrap();
    let id = changeset.id.clone();
    let committed = fixture.workspace.commit(changeset).await.expect("commit");
    assert_eq!(committed.files.len(), 4);
    assert_eq!(fixture.text("created.txt"), "created\n");
    assert_eq!(fixture.text("edit.txt"), "new\n");
    assert!(!fixture.path("delete.txt").exists());
    assert_eq!(fixture.text("renamed.txt"), "rename me\n");
    assert_eq!(fixture.has_temp_files(), Vec::<std::path::PathBuf>::new());

    let journal = fixture
        .profile
        .journal_dir(fixture.workspace.id())
        .join(format!("{id}.json"));
    let journal = fs::read_to_string(journal).expect("journal exists");
    assert!(journal.contains("\"state\":\"committed\""));
    let file = committed
        .files
        .iter()
        .find(|file| file.path == "edit.txt")
        .unwrap();
    assert!(file.pre_hash.is_some());
    assert!(file.post_hash.is_some());
    assert!(file.added > 0 && file.removed > 0);
    assert!(!file.hunks.is_empty());
}

#[tokio::test]
async fn commit_time_conflict_writes_nothing() {
    let fixture = fixture();
    fixture.write("a.txt", "original\n");
    let base = fixture.read_text("a.txt").version;
    let changeset = ChangeSetDraft::new(fixture.workspace.clone())
        .update("a.txt", &base, Edit::Text("new\n".into()))
        .unwrap()
        .build()
        .unwrap();
    fixture.write("a.txt", "changed between compile and commit\n");

    let error = fixture.workspace.commit(changeset).await.unwrap_err();
    assert!(
        matches!(error, WorkspaceError::Conflict { .. }),
        "{error:?}"
    );
    assert_eq!(
        fixture.text("a.txt"),
        "changed between compile and commit\n"
    );
    assert_eq!(fixture.has_temp_files(), Vec::<std::path::PathBuf>::new());
}

#[tokio::test]
async fn sharing_violation_returns_file_locked_and_rolls_back() {
    let fixture = fixture();
    fixture.write("a.txt", "original a\n");
    fixture.write("b.txt", "original b\n");
    let a = fixture.read_text("a.txt").version;
    let b = fixture.read_text("b.txt").version;

    let held = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ_WRITE)
        .open(fixture.path("b.txt"))
        .expect("hold b.txt without FILE_SHARE_DELETE");

    let changeset = ChangeSetDraft::new(fixture.workspace.clone())
        .update("a.txt", &a, Edit::Text("new a\n".into()))
        .unwrap()
        .update("b.txt", &b, Edit::Text("new b\n".into()))
        .unwrap()
        .build()
        .unwrap();
    let error = fixture.workspace.commit(changeset).await.unwrap_err();
    match &error {
        WorkspaceError::FileLocked { path } => {
            assert_eq!(path, Path::new("b.txt"));
        }
        other => panic!("expected file_locked, got {other:?}"),
    }
    drop(held);

    assert_eq!(fixture.text("a.txt"), "original a\n");
    assert_eq!(fixture.text("b.txt"), "original b\n");
    assert_eq!(fixture.has_temp_files(), Vec::<std::path::PathBuf>::new());
    let journal = fixture.profile.journal_dir(fixture.workspace.id());
    let states = fs::read_dir(journal)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| fs::read_to_string(entry.path()).unwrap_or_default())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    assert!(states.iter().any(|text| text.contains("rolled-back")));
}

#[tokio::test]
async fn crash_at_each_commit_stage_is_rolled_back_by_recovery() {
    for stage in [
        "after-temps",
        "after-journal",
        "after-first-replace",
        "after-all-replaces",
    ] {
        let fixture = fixture();
        seed_crash_files(&fixture);
        run_crash(&fixture, stage);

        let report = fixture
            .registry
            .recover_all()
            .await
            .expect("recover workspace");
        assert!(
            report.errors.is_empty(),
            "{stage}: recovery errors {:?}",
            report.errors
        );
        assert_crash_files_original(&fixture);
        assert_eq!(
            fixture.has_temp_files(),
            Vec::<std::path::PathBuf>::new(),
            "{stage}: orphan temps"
        );
        let second = fixture
            .registry
            .recover_all()
            .await
            .expect("second recovery");
        assert_eq!(
            second.journals, 0,
            "{stage}: second recovery must be a no-op"
        );
    }
}

#[tokio::test]
async fn recover_all_finds_journals_of_workspaces_that_are_not_open() {
    let fixture = fixture();
    seed_crash_files(&fixture);
    run_crash(&fixture, "after-first-replace");

    let report = recover_all(&fixture.profile).expect("recover from profile");
    assert_eq!(report.journals, 1);
    assert_eq!(report.rolled_back, 1);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_crash_files_original(&fixture);
    assert_eq!(fixture.has_temp_files(), Vec::<std::path::PathBuf>::new());
}

#[tokio::test]
async fn commit_writes_an_audit_record() {
    let dir = tempfile::tempdir().unwrap();
    let profile = ProfileRoot::new(dir.path().join("profile"));
    let audit = Arc::new(AuditLog::open(profile.clone()).expect("audit log"));
    let fixture = fixture_with_audit(profile.clone(), Arc::clone(&audit));
    fixture.write("a.txt", "old\n");
    let base = fixture.read_text("a.txt").version;
    let changeset = ChangeSetDraft::new(fixture.workspace.clone())
        .update("a.txt", &base, Edit::Text("new\n".into()))
        .unwrap()
        .build()
        .unwrap();
    fixture.workspace.commit(changeset).await.unwrap();
    audit.flush().await.expect("flush audit");
    let (year, month) = year_month_from_unix_ms(windagent_store::now_ms() as i64);
    let path = profile.audit_path(year, month);
    let content = fs::read_to_string(&path).expect("audit file");
    assert!(content.contains("\"kind\":\"changeset\""), "{content}");
    assert!(content.contains("a.txt"));
    assert!(!content.contains("\"key\""));
}

#[test]
fn read_result_version_is_stable_across_cache_hits() {
    let fixture = fixture();
    fixture.write("a.txt", "cache me\n");
    let first = fixture.read_text("a.txt").version;
    let second = fixture.read_text("a.txt").version;
    assert_eq!(first, second);
    let path = fixture.resolve("a.txt");
    let result = windagent_workspace::read_text(&fixture.workspace, &path).unwrap();
    assert!(matches!(result, ReadResult::Text(_)));
}

#[tokio::test]
async fn workspace_lock_state_is_queryable() {
    let fixture = fixture();
    assert!(!fixture.workspace.lock_state().locked);
    let turn = windagent_protocol::v3::TurnId::from("turn-1");
    let guard = fixture.workspace.acquire(Some(&turn)).await;
    let state = fixture.workspace.lock_state();
    assert!(state.locked);
    assert_eq!(
        state.by_turn_id.as_ref().map(|turn| turn.as_str()),
        Some("turn-1")
    );
    drop(guard);
    let state = fixture.workspace.lock_state();
    assert!(!state.locked);
    assert!(state.by_turn_id.is_none());
}
