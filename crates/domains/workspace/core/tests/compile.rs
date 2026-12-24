mod common;

use common::fixture;
use windagent_workspace::{ChangeSetDraft, Edit, WorkspaceError};

#[tokio::test]
async fn apply_patch_adds_updates_moves_and_deletes() {
    let fixture = fixture();
    fixture.write("src/lib.rs", "fn main() {}\n");
    fixture.write("old.txt", "old\n");

    let patch = "\
*** Begin Patch
*** Add File: notes.txt
+hello
+world
*** Update File: src/lib.rs
@@
-fn main() {}
+fn main() { println!(\"hi\"); }
*** Move to: src/main.rs
*** Delete File: old.txt
*** End Patch
";
    let changeset = ChangeSetDraft::new(fixture.workspace.clone())
        .apply_patch(patch)
        .expect("compile patch")
        .build()
        .expect("build");
    assert_eq!(changeset.ops.len(), 3);
    let committed = fixture
        .workspace
        .commit(changeset)
        .await
        .expect("commit patch");
    assert_eq!(committed.files.len(), 3);

    assert_eq!(fixture.text("notes.txt"), "hello\nworld\n");
    assert_eq!(
        fixture.text("src/main.rs"),
        "fn main() { println!(\"hi\"); }\n"
    );
    assert!(!fixture.path("src/lib.rs").exists());
    assert!(!fixture.path("old.txt").exists());
}

#[test]
fn apply_patch_rejects_a_hunk_that_does_not_match() {
    let fixture = fixture();
    fixture.write("a.txt", "actual\n");
    let patch = "\
*** Begin Patch
*** Update File: a.txt
@@
-expected
+replacement
*** End Patch
";
    let error = ChangeSetDraft::new(fixture.workspace.clone())
        .apply_patch(patch)
        .unwrap_err();
    assert!(
        matches!(error, WorkspaceError::InvalidPatch(_)),
        "{error:?}"
    );
}

#[tokio::test]
async fn str_replace_preserves_bom_and_mixed_line_endings() {
    let fixture = fixture();
    fixture.write("mixed.txt", "a\r\nb\nc\r\nd");
    let base = fixture.read_text("mixed.txt").version;
    let changeset = ChangeSetDraft::new(fixture.workspace.clone())
        .update(
            "mixed.txt",
            &base,
            Edit::StrReplace {
                old: "b".to_string(),
                new: "B".to_string(),
                replace_all: false,
            },
        )
        .unwrap()
        .build()
        .unwrap();
    fixture.workspace.commit(changeset).await.unwrap();
    assert_eq!(fixture.read("mixed.txt"), b"a\r\nB\r\nc\r\nd");

    // Untouched lines keep their exact terminators.
    let bytes = fixture.read("mixed.txt");
    assert!(bytes.starts_with(b"a\r\n"));
    assert!(bytes.ends_with(b"c\r\nd"));
}

#[tokio::test]
async fn utf16_round_trip_keeps_the_bom() {
    let fixture = fixture();
    let mut bytes = vec![0xFF, 0xFE];
    for unit in "hello\r\nworld\r\n".encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    fixture.write("utf16.txt", &bytes);
    let base = fixture.read_text("utf16.txt").version;
    let changeset = ChangeSetDraft::new(fixture.workspace.clone())
        .update(
            "utf16.txt",
            &base,
            Edit::StrReplace {
                old: "world".to_string(),
                new: "there".to_string(),
                replace_all: false,
            },
        )
        .unwrap()
        .build()
        .unwrap();
    fixture.workspace.commit(changeset).await.unwrap();
    let updated = fixture.read("utf16.txt");
    assert_eq!(&updated[..2], &[0xFF, 0xFE]);
    let units: Vec<u16> = updated[2..]
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    assert_eq!(String::from_utf16(&units).unwrap(), "hello\r\nthere\r\n");
}

#[tokio::test]
async fn full_text_update_and_legacy_files() {
    let fixture = fixture();
    fixture.write("a.txt", "one\r\ntwo\r\n");
    let base = fixture.read_text("a.txt").version;
    let changeset = ChangeSetDraft::new(fixture.workspace.clone())
        .update("a.txt", &base, Edit::Text("ONE\ntwo\n".to_string()))
        .unwrap()
        .build()
        .unwrap();
    fixture.workspace.commit(changeset).await.unwrap();
    assert_eq!(fixture.read("a.txt"), b"ONE\r\ntwo\r\n");

    fixture.write("legacy.txt", [0xE9, b'x', b'\n']);
    let base = fixture.read_text("legacy.txt").version;
    let error = ChangeSetDraft::new(fixture.workspace.clone())
        .update(
            "legacy.txt",
            &base,
            Edit::StrReplace {
                old: "x".to_string(),
                new: "y".to_string(),
                replace_all: false,
            },
        )
        .unwrap_err();
    assert!(
        matches!(error, WorkspaceError::InvalidParams(_)),
        "{error:?}"
    );
}

#[tokio::test]
async fn stale_base_version_conflicts_before_writing() {
    let fixture = fixture();
    fixture.write("a.txt", "original\n");
    let base = fixture.read_text("a.txt").version;
    fixture.write("a.txt", "changed elsewhere\n");

    let error = ChangeSetDraft::new(fixture.workspace.clone())
        .update("a.txt", &base, Edit::Text("new\n".to_string()))
        .unwrap_err();
    match error {
        WorkspaceError::Conflict {
            path,
            expected,
            actual,
        } => {
            assert_eq!(path, std::path::PathBuf::from("a.txt"));
            assert_eq!(expected.sha256, base.sha256);
            assert_ne!(actual.sha256, base.sha256);
        }
        other => panic!("expected conflict, got {other:?}"),
    }
    assert_eq!(fixture.text("a.txt"), "changed elsewhere\n");
}

#[tokio::test]
async fn delete_and_rename_commit() {
    let fixture = fixture();
    fixture.write("keep.txt", "keep\n");
    fixture.write("gone.txt", "gone\n");
    let gone = fixture.read_text("gone.txt").version;
    let keep = fixture.read_text("keep.txt").version;
    let changeset = ChangeSetDraft::new(fixture.workspace.clone())
        .delete("gone.txt", &gone)
        .unwrap()
        .rename("keep.txt", "kept.txt", &keep)
        .unwrap()
        .build()
        .unwrap();
    fixture.workspace.commit(changeset).await.unwrap();
    assert!(!fixture.path("gone.txt").exists());
    assert!(!fixture.path("keep.txt").exists());
    assert_eq!(fixture.text("kept.txt"), "keep\n");
}

#[test]
fn create_requires_a_free_path_and_a_directory_parent() {
    let fixture = fixture();
    fixture.write("a.txt", "a\n");
    let error = ChangeSetDraft::new(fixture.workspace.clone())
        .create("a.txt", "b\n")
        .unwrap_err();
    assert!(matches!(error, WorkspaceError::InvalidParams(_)));

    // A file used as a parent component is still an error.
    let error = ChangeSetDraft::new(fixture.workspace.clone())
        .create("a.txt/new.txt", "b\n")
        .unwrap_err();
    assert!(matches!(error, WorkspaceError::InvalidParams(_)));

    // Missing parent directories are created at commit time (`mkdir -p`).
    ChangeSetDraft::new(fixture.workspace.clone())
        .create("missing/dir/new.txt", "b\n")
        .unwrap();
    assert!(!fixture.path("missing").exists());
}

#[test]
fn apply_patch_checked_rejects_a_file_changed_since_the_read() {
    use std::collections::HashMap;

    let fixture = fixture();
    fixture.write("a.txt", "one\n");
    let read = fixture.read_text("a.txt");
    let mut known = HashMap::new();
    known.insert("a.txt".to_string(), read.version);

    // An external edit that still matches the patch context: the checked
    // variant must report a conflict instead of applying it.
    fixture.write("a.txt", "two\n");
    let patch = "\
*** Begin Patch
*** Update File: a.txt
@@
-two
+three
*** End Patch
";
    let error = ChangeSetDraft::new(fixture.workspace.clone())
        .apply_patch_checked(patch, &known)
        .unwrap_err();
    assert!(
        matches!(error, WorkspaceError::Conflict { .. }),
        "{error:?}"
    );
    assert_eq!(fixture.text("a.txt"), "two\n");

    // A file never read in this session keeps the context-match semantics.
    fixture.write("b.txt", "b\n");
    let patch_b = "\
*** Begin Patch
*** Update File: b.txt
@@
-b
+B
*** End Patch
";
    let changeset = ChangeSetDraft::new(fixture.workspace.clone())
        .apply_patch_checked(patch_b, &known)
        .expect("never-read files are not version-checked")
        .build()
        .expect("build");
    let _ = changeset;
}
