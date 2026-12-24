//! What a worker in a worktree changed comes back as one change set.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio_util::sync::CancellationToken;
use windagent_host_core::state::HostState;
use windagent_host_sessions::subagents::*;
use windagent_workspace::Workspace;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x01binary-one\xff";
const PNG_TWO: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x02binary-two\xfe";
const PYC: &[u8] = b"\xcb\x0d\x0d\x0a\x00\x00\x00\x00\xe3\x01";

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    state: Arc<HostState>,
    main: Arc<Workspace>,
    worktree: Worktree,
}

fn git(root: &Path, args: &[&str]) {
    windagent_testkit::git::run_with_config(
        root,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "core.autocrlf=false",
        ],
        args,
    );
}

fn write(root: &Path, relative: &str, bytes: &[u8]) {
    let target = root.join(relative);
    std::fs::create_dir_all(target.parent().expect("parent")).expect("mkdir");
    std::fs::write(target, bytes).expect("write");
}

async fn fixture(files: &[(&str, &[u8])]) -> Fixture {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().join("repo");
    for (relative, bytes) in files {
        write(&root, relative, bytes);
    }
    git(&root, &["init", "--quiet", "-b", "main"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    git(&root, &["add", "-f", "."]);
    git(&root, &["commit", "--quiet", "-m", "init"]);
    let paths = windagent_host_base::base::paths::HostPaths::from_root(
        windagent_types::Profile::Dev,
        &temp.path().join("profile"),
    )
    .expect("host paths");
    let state = HostState::new(paths).expect("HostState");
    let main = state.registry.open(&root).expect("open workspace");
    let worktree = create_worktree_from_head(
        &state,
        &main,
        &uuid::Uuid::new_v4().to_string(),
        &CancellationToken::new(),
    )
    .await
    .expect("worktree");
    Fixture {
        _temp: temp,
        root,
        state,
        main,
        worktree,
    }
}

async fn merge(fixture: &Fixture) -> Result<MergedWorktree, String> {
    merge_worktree_changes(
        &fixture.state,
        &fixture.main,
        &fixture.worktree,
        windagent_workspace::ChangeSetMeta::default(),
    )
    .await
}

#[tokio::test]
async fn merge_keeps_new_binary_files_and_leaves_python_caches_behind() {
    let fixture = fixture(&[("readme.txt", b"hello\n")]).await;
    let work = &fixture.worktree.path;
    write(work, "solution.py", b"print('ok')\n");
    write(work, "__pycache__/solution.cpython-312.pyc", PYC);
    write(work, "pkg/__pycache__/mod.cpython-312.pyc", PYC);
    write(work, "stray.pyc", PYC);
    write(work, "chart.png", PNG);
    let merged = merge(&fixture).await.expect("merge");
    assert_eq!(merged.paths, ["chart.png", "solution.py"]);
    assert_eq!(std::fs::read(fixture.root.join("chart.png")).unwrap(), PNG);
    assert!(fixture.root.join("solution.py").exists());
    assert!(!fixture.root.join("__pycache__").exists());
    assert!(!fixture.root.join("pkg").exists());
    assert!(!fixture.root.join("stray.pyc").exists());
}

#[tokio::test]
async fn merge_with_only_caches_records_no_changeset() {
    let fixture = fixture(&[("readme.txt", b"hello\n")]).await;
    write(&fixture.worktree.path, "__pycache__/a.cpython-312.pyc", PYC);
    let merged = merge(&fixture).await.expect("merge");
    assert!(merged.changeset.is_none());
}

#[tokio::test]
async fn binary_update_and_delete_merge_and_revert_restores_bytes() {
    let fixture = fixture(&[
        ("logo.png", PNG),
        ("old.bin", PYC),
        ("readme.txt", b"a\r\n"),
    ])
    .await;
    let work = &fixture.worktree.path;
    write(work, "logo.png", PNG_TWO);
    std::fs::remove_file(work.join("old.bin")).unwrap();
    write(work, "report.docx", PNG);
    write(work, "readme.txt", b"b\n");
    let merged = merge(&fixture).await.expect("merge");
    assert_eq!(
        merged.paths,
        ["logo.png", "old.bin", "readme.txt", "report.docx"]
    );
    // Tệp văn bản vẫn giữ kiểu xuống dòng của workspace chính.
    assert_eq!(
        std::fs::read(fixture.root.join("readme.txt")).unwrap(),
        b"b\r\n"
    );
    assert_eq!(
        std::fs::read(fixture.root.join("logo.png")).unwrap(),
        PNG_TWO
    );
    assert!(!fixture.root.join("old.bin").exists());

    let id = merged.changeset.expect("changeset").id;
    revert_changeset(&fixture.state, &fixture.main, &id)
        .await
        .expect("revert");
    assert_eq!(std::fs::read(fixture.root.join("logo.png")).unwrap(), PNG);
    assert_eq!(std::fs::read(fixture.root.join("old.bin")).unwrap(), PYC);
    assert!(!fixture.root.join("report.docx").exists());
    assert_eq!(
        std::fs::read(fixture.root.join("readme.txt")).unwrap(),
        b"a\r\n"
    );
}

#[tokio::test]
async fn tracked_cache_files_are_merged_like_any_other_file() {
    let fixture = fixture(&[("__pycache__/kept.cpython-312.pyc", PYC)]).await;
    let work = &fixture.worktree.path;
    write(work, "__pycache__/kept.cpython-312.pyc", PNG);
    write(work, "__pycache__/fresh.cpython-312.pyc", PYC);
    let merged = merge(&fixture).await.expect("merge");
    assert_eq!(merged.paths, ["__pycache__/kept.cpython-312.pyc"]);
    assert_eq!(
        std::fs::read(fixture.root.join("__pycache__/kept.cpython-312.pyc")).unwrap(),
        PNG
    );
}

#[tokio::test]
async fn binary_changed_on_both_sides_is_a_conflict_and_nothing_is_merged() {
    let fixture = fixture(&[("logo.png", PNG), ("readme.txt", b"a\n")]).await;
    let work = &fixture.worktree.path;
    write(work, "logo.png", PNG_TWO);
    write(work, "solution.py", b"print('ok')\n");
    write(&fixture.root, "logo.png", PYC);
    let Err(error) = merge(&fixture).await else {
        panic!("expected a conflict");
    };
    assert!(error.contains("Xung đột: logo.png"), "{error}");
    assert_eq!(std::fs::read(fixture.root.join("logo.png")).unwrap(), PYC);
    assert!(!fixture.root.join("solution.py").exists());
    assert!(work.join("solution.py").exists());
}
