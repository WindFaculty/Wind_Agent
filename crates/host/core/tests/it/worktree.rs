//! Worktrees that a real host makes and removes.

use std::sync::Arc;

use std::path::Path;

use tokio_util::sync::CancellationToken;
use windagent_host_base::base::Base;
use windagent_scm::worktree::config::{WORKTREE_CONFIG_PATH, WorktreeConfigWarning};
use windagent_scm::worktree::{SetupState, manifest_path};
use windagent_types::Profile;

use windagent_host_base::base::paths::HostPaths;
use windagent_host_core::state::HostState;
use windagent_host_sessions::subagents::{create_worktree_from_head, remove_worktree};

fn warning_codes(warnings: &[WorktreeConfigWarning], field: &str, path: &str) -> Vec<String> {
    warnings
        .iter()
        .filter(|warning| warning.field == field && warning.path == path)
        .map(|warning| warning.code.clone())
        .collect()
}

fn git_ok(repo: &Path, args: &[&str]) -> String {
    windagent_testkit::git::stdout(repo, args)
}

fn write_file(root: &Path, relative: &str, content: &str) {
    let target = root.join(relative);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).expect("create parent");
    }
    std::fs::write(target, content).expect("write fixture");
}

fn init_repo(root: &Path, files: &[(&str, &str)]) {
    for (relative, content) in files {
        write_file(root, relative, content);
    }
    git_ok(root, &["init", "--quiet", "-b", "main"]);
    git_ok(root, &["add", "."]);
    git_ok(root, &["commit", "--quiet", "-m", "init"]);
}

fn open_state(base: &Path) -> Arc<HostState> {
    let paths = HostPaths::from_root(Profile::Dev, &base.join("profile")).expect("host paths");
    HostState::new(paths).expect("HostState")
}

fn worktree_list(repo: &Path) -> String {
    git_ok(repo, &["worktree", "list"])
}

#[tokio::test]
async fn f16_worktree_shares_junction_copies_env_and_removal_keeps_main_content() {
    let temp = tempfile::tempdir().expect("temp");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).expect("repo");
    init_repo(
        &repo,
        &[
            (".gitignore", "node_modules/\n.env\n"),
            ("tracked.txt", "tracked-main"),
            (
                WORKTREE_CONFIG_PATH,
                "shared = [\"node_modules\", \"tracked.txt\"]\ncopy = [\".env\"]\n",
            ),
            ("node_modules/a.txt", "shared-content"),
            (".env", "SECRET=main"),
        ],
    );
    let state = open_state(temp.path());
    let workspace = state.registry.open(&repo).expect("open workspace");
    let cancel = CancellationToken::new();
    let created = create_worktree_from_head(&state, &workspace, "wt-f16", &cancel)
        .await
        .expect("create worktree");
    assert_eq!(created.setup_state, SetupState::NotApplicable);
    assert_eq!(
        warning_codes(&created.config_warnings, "shared", "tracked.txt"),
        vec!["tracked"]
    );

    let wt = created.path.clone();
    // node_modules là junction (reparse point) tới checkout chính.
    let shared_meta = std::fs::symlink_metadata(wt.join("node_modules")).expect("meta");
    assert!(
        shared_meta.file_type().is_symlink(),
        "node_modules phải là liên kết"
    );
    assert!(
        windagent_platform::fs::is_reparse_point(&wt.join("node_modules")),
        "node_modules phải là reparse point (junction)"
    );
    assert_eq!(
        std::fs::read_to_string(wt.join("node_modules/a.txt")).expect("read shared"),
        "shared-content"
    );

    // .env là bản sao độc lập: sửa bản sao không đổi bản gốc và ngược lại.
    let env_meta = std::fs::symlink_metadata(wt.join(".env")).expect("env meta");
    assert!(
        !env_meta.file_type().is_symlink(),
        ".env phải là tệp thường"
    );
    assert!(!windagent_platform::fs::is_reparse_point(&wt.join(".env")));
    assert_eq!(
        std::fs::read_to_string(wt.join(".env")).expect("read env"),
        "SECRET=main"
    );
    std::fs::write(wt.join(".env"), "SECRET=worktree").expect("write wt env");
    assert_eq!(
        std::fs::read_to_string(repo.join(".env")).expect("read main env"),
        "SECRET=main"
    );
    std::fs::write(repo.join(".env"), "SECRET=main-2").expect("write main env");
    assert_eq!(
        std::fs::read_to_string(wt.join(".env")).expect("read wt env"),
        "SECRET=worktree"
    );

    // Đường được Git theo dõi bị bỏ qua: không phải liên kết.
    let tracked_meta = std::fs::symlink_metadata(wt.join("tracked.txt")).expect("tracked");
    assert!(!tracked_meta.file_type().is_symlink());
    assert!(!windagent_platform::fs::is_reparse_point(
        &wt.join("tracked.txt")
    ));
    assert_eq!(
        std::fs::read_to_string(wt.join("tracked.txt")).expect("read tracked"),
        "tracked-main"
    );

    let manifest = manifest_path(&wt);
    assert!(manifest.is_file(), "phải có tệp trạng thái worktree");

    remove_worktree(&state, &wt, &created.workspace_id)
        .await
        .expect("remove worktree");
    assert!(!wt.exists(), "worktree phải bị xóa");
    assert!(!manifest.exists(), "tệp trạng thái phải bị xóa");
    // Bất biến an toàn: nội dung đích của junction ở checkout chính còn nguyên.
    assert_eq!(
        std::fs::read_to_string(repo.join("node_modules/a.txt")).expect("main shared kept"),
        "shared-content"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join(".env")).expect("main env kept"),
        "SECRET=main-2"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("tracked.txt")).expect("main tracked kept"),
        "tracked-main"
    );
    assert!(
        !worktree_list(&repo).contains("wt-f16"),
        "git worktree list không được còn wt-f16"
    );
}

#[tokio::test]
async fn f16_setup_failure_returns_log_tail_and_removes_worktree() {
    let temp = tempfile::tempdir().expect("temp");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).expect("repo");
    init_repo(
        &repo,
        &[
            (".gitignore", "node_modules/\n"),
            (
                WORKTREE_CONFIG_PATH,
                "shared = [\"node_modules\"]\n[scripts]\nsetup = \"Write-Output 'boom-setup-tail'; exit 1\"\n",
            ),
            ("node_modules/a.txt", "shared-content"),
        ],
    );
    let state = open_state(temp.path());
    let workspace = state.registry.open(&repo).expect("open workspace");
    let error = create_worktree_from_head(
        &state,
        &workspace,
        "wt-setup-fail",
        &CancellationToken::new(),
    )
    .await
    .err()
    .expect("setup failure must fail creation");
    assert!(
        error.contains("boom-setup-tail"),
        "lỗi phải kèm đuôi log: {error}"
    );
    let wt = state
        .profile_root
        .root()
        .join("worktrees")
        .join("wt-setup-fail");
    assert!(!wt.exists(), "worktree lỗi setup phải bị dọn");
    assert!(!manifest_path(&wt).exists(), "tệp trạng thái phải bị dọn");
    assert_eq!(
        std::fs::read_to_string(repo.join("node_modules/a.txt")).expect("main shared kept"),
        "shared-content"
    );
    assert!(
        !worktree_list(&repo).contains("wt-setup-fail"),
        "git worktree list không được còn wt-setup-fail"
    );
}

#[tokio::test]
async fn f16_archive_runs_before_removal_and_failure_only_warns() {
    let temp = tempfile::tempdir().expect("temp");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).expect("repo");
    init_repo(
        &repo,
        &[
            (".gitignore", "node_modules/\n"),
            (
                WORKTREE_CONFIG_PATH,
                "[scripts]\narchive = \"Set-Content -Path 'archive-marker.txt' -Value archived\"\n",
            ),
        ],
    );
    let state = open_state(temp.path());
    let workspace = state.registry.open(&repo).expect("open workspace");
    let cancel = CancellationToken::new();
    let created = create_worktree_from_head(&state, &workspace, "wt-archive", &cancel)
        .await
        .expect("create worktree");
    assert!(
        !created.path.join("archive-marker.txt").exists(),
        "archive chỉ chạy khi xóa"
    );
    // Archive chạy trong thư mục worktree, trước khi cây bị xóa.
    let host: &Base = &state;
    windagent_scm::worktree::prepare_removal(host, &created.path, cancel.child_token())
        .await
        .expect("prepare removal");
    assert_eq!(
        std::fs::read_to_string(created.path.join("archive-marker.txt"))
            .expect("archive marker")
            .trim(),
        "archived"
    );
    remove_worktree(&state, &created.path, &created.workspace_id)
        .await
        .expect("remove worktree");
    assert!(!created.path.exists());
    assert!(
        !worktree_list(&repo).contains("wt-archive"),
        "git worktree list không được còn wt-archive"
    );

    // Archive lỗi: chỉ cảnh báo, vẫn xóa worktree.
    write_file(
        &repo,
        WORKTREE_CONFIG_PATH,
        "[scripts]\narchive = \"Write-Output 'archive-fail'; exit 1\"\n",
    );
    let created = create_worktree_from_head(&state, &workspace, "wt-archive-fail", &cancel)
        .await
        .expect("create worktree");
    remove_worktree(&state, &created.path, &created.workspace_id)
        .await
        .expect("archive failure must not block removal");
    assert!(!created.path.exists(), "worktree vẫn phải bị xóa");
    assert!(
        !worktree_list(&repo).contains("wt-archive-fail"),
        "git worktree list không được còn wt-archive-fail"
    );
    // Có log cảnh báo archive lỗi trong HostLog.
    let logs = std::fs::read_dir(state.profile_root.logs_dir())
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    assert!(
        logs.contains("worktree_archive_failed"),
        "phải ghi log worktree_archive_failed: {logs}"
    );
}

#[tokio::test]
async fn no_config_file_keeps_legacy_behaviour() {
    let temp = tempfile::tempdir().expect("temp");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).expect("repo");
    init_repo(&repo, &[("a.txt", "a")]);
    let state = open_state(temp.path());
    let workspace = state.registry.open(&repo).expect("open workspace");
    let created =
        create_worktree_from_head(&state, &workspace, "wt-plain", &CancellationToken::new())
            .await
            .expect("create worktree");
    assert!(created.config_warnings.is_empty());
    assert_eq!(created.setup_state, SetupState::NotApplicable);
    assert!(
        !manifest_path(&created.path).exists(),
        "không có tệp cấu hình thì không ghi tệp trạng thái"
    );
    remove_worktree(&state, &created.path, &created.workspace_id)
        .await
        .expect("remove worktree");
    assert!(!created.path.exists());
}
#[tokio::test]
async fn corrupt_manifest_stops_removal_and_keeps_worktree() {
    let temp = tempfile::tempdir().expect("temp");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).expect("repo");
    init_repo(
        &repo,
        &[
            (".gitignore", "node_modules/\n"),
            (WORKTREE_CONFIG_PATH, "shared = [\"node_modules\"]\n"),
            ("node_modules/a.txt", "shared-content"),
        ],
    );
    let state = open_state(temp.path());
    let workspace = state.registry.open(&repo).expect("open workspace");
    let created = create_worktree_from_head(
        &state,
        &workspace,
        "wt-corrupt-manifest",
        &CancellationToken::new(),
    )
    .await
    .expect("create worktree");
    let manifest_file = manifest_path(&created.path);
    let good = std::fs::read_to_string(&manifest_file).expect("manifest");
    std::fs::write(&manifest_file, "not-json").expect("corrupt manifest");

    let error = remove_worktree(&state, &created.path, &created.workspace_id)
        .await
        .expect_err("corrupt manifest must stop removal");
    assert!(
        error.contains("hỏng") || error.contains("trạng thái"),
        "{error}"
    );
    assert!(created.path.is_dir(), "worktree phải còn nguyên");
    assert!(manifest_file.is_file(), "manifest hỏng phải được giữ lại");
    assert_eq!(
        std::fs::read_to_string(repo.join("node_modules/a.txt")).expect("main shared kept"),
        "shared-content"
    );

    // Restoring a valid manifest lets the removal finish safely.
    std::fs::write(&manifest_file, good).expect("restore manifest");
    remove_worktree(&state, &created.path, &created.workspace_id)
        .await
        .expect("remove worktree after restore");
    assert!(!created.path.exists());
    assert_eq!(
        std::fs::read_to_string(repo.join("node_modules/a.txt")).expect("main shared kept"),
        "shared-content"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_worktree_creates_and_removes_are_serialized() {
    let temp = tempfile::tempdir().expect("temp");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).expect("repo");
    init_repo(&repo, &[("README.md", "base\n")]);
    let state = open_state(temp.path());
    let workspace = state.registry.open(&repo).expect("open workspace");
    let cancel = CancellationToken::new();

    // The main checkout and a linked worktree resolve to the same lock key.
    let probe = create_worktree_from_head(&state, &workspace, "wt-key-probe", &cancel)
        .await
        .expect("probe worktree");
    let repo_key = windagent_scm::repo::worktree_repo_key(&repo).await;
    assert_eq!(
        repo_key,
        windagent_scm::repo::worktree_repo_key(&probe.path).await
    );
    // The worktree key is the common `.git` dir, distinct from the
    // workspace-root key used by commit/push: holding the root lock must
    // not block worktree creation (and there is no reentrant deadlock).
    assert_ne!(repo_key, repo.canonicalize().expect("canonical repo root"));
    let root_guard = state
        .git
        .lock_root(&repo.canonicalize().expect("canonical repo root"))
        .await;
    let unlocked = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        create_worktree_from_head(&state, &workspace, "wt-root-lock", &cancel),
    )
    .await
    .expect("root lock must not block worktree creation")
    .expect("create with root lock held");
    drop(root_guard);
    remove_worktree(&state, &unlocked.path, &unlocked.workspace_id)
        .await
        .expect("remove root-lock probe");
    remove_worktree(&state, &probe.path, &probe.workspace_id)
        .await
        .expect("remove probe");

    // Concurrent worktree creation on one repo used to fail with git's
    // `failed to read .git/worktrees/<id>/commondir` race; the per-repo
    // lock serializes the admin commands.
    let mut handles = Vec::new();
    for index in 0..8 {
        let state = Arc::clone(&state);
        let workspace = Arc::clone(&workspace);
        handles.push(tokio::spawn(async move {
            let id = format!("wt-par-{index}");
            let created =
                create_worktree_from_head(&state, &workspace, &id, &CancellationToken::new()).await;
            (
                id,
                created.map(|worktree| (worktree.path, worktree.workspace_id)),
            )
        }));
    }
    let mut created = Vec::new();
    for handle in handles {
        let (id, result) = handle.await.expect("join create");
        let (path, workspace_id) = result.unwrap_or_else(|error| panic!("{id}: {error}"));
        created.push((path, workspace_id));
    }
    let list = worktree_list(&repo);
    for index in 0..8 {
        assert!(
            list.contains(&format!("wt-par-{index}")),
            "missing wt-par-{index} in {list}"
        );
    }

    let mut removals = Vec::new();
    for (path, workspace_id) in created {
        let state = Arc::clone(&state);
        removals.push(tokio::spawn(async move {
            remove_worktree(&state, &path, &workspace_id).await
        }));
    }
    for handle in removals {
        handle
            .await
            .expect("join remove")
            .expect("concurrent remove worktree");
    }
    let list = worktree_list(&repo);
    assert!(!list.contains("wt-par-"), "worktrees remain: {list}");
}
