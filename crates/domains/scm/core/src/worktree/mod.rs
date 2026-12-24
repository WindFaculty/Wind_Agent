//! Worktrees of a repository. A new one gets what `.windagent/worktree.toml` asks
//! for: links to ignored folders of the main checkout, copies of ignored files and
//! a setup script. Links are recorded beside the worktree and taken away before
//! its folder is deleted, so the main checkout never loses what they point to.

pub mod base;
pub mod config;
mod copy;
#[cfg(test)]
pub(crate) mod fixtures;
mod manifest;

use std::path::{Path, PathBuf};

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::repo::{lock_worktree_repo, run_git};
use crate::{CommandResult, RunStatus, Scm};
use config::{WorktreeConfigWarning, load_validated_config, read_config_file};
use copy::copy_entry;
use manifest::{
    MANIFEST_VERSION, WorktreeManifest, read_manifest_strict, unlink_manifest_links, write_manifest,
};
pub use manifest::{WorktreeMeta, load_meta, manifest_path};
use windagent_platform::link::create_dir_link;

/// Trạng thái script setup của một worktree (PH16).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupState {
    /// Không cấu hình script setup (hoặc không có tệp cấu hình).
    #[default]
    NotApplicable,
    /// Script đang chạy (ghi trong tệp trạng thái; host chết giữa chừng sẽ
    /// còn lại `running`).
    Running,
    /// Script kết thúc với mã 0.
    Succeeded,
    /// Script lỗi, quá thời hạn, bị hủy hoặc không spawn được.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptOutcome {
    pub state: SetupState,
    pub exit_code: Option<i32>,
    pub status: &'static str,
    pub log_tail: String,
    pub duration_ms: u64,
}

/// What worktrees need from the program around them.
pub trait WorktreeHost: Send + Sync {
    /// Runs a setup or archive script inside the worktree, in the command sandbox
    /// and with a time limit.
    fn run_script<'a>(
        &'a self,
        worktree_root: &'a Path,
        script: &'a str,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, ScriptOutcome>;

    fn log(&self, event: &str, data: Value);
}

/// A worktree that is on disk and set up.
#[derive(Debug)]
pub struct AddedWorktree {
    /// Commit it was created from.
    pub base_head_sha: String,
    pub setup_state: SetupState,
    pub setup_log_tail: Option<String>,
    pub warnings: Vec<WorktreeConfigWarning>,
}

fn succeeded(result: &CommandResult) -> bool {
    matches!(result.status, RunStatus::Exited { code: 0 })
}

async fn require_repository(root: &Path, cancel: CancellationToken) -> Result<(), String> {
    let inside = run_git(root, &["rev-parse", "--is-inside-work-tree"], cancel).await?;
    if succeeded(&inside) {
        return Ok(());
    }
    Err("Workspace không phải git repository; isolation=\"worktree\" cần git.".to_string())
}

/// Refuses a repository with uncommitted changes.
pub async fn require_clean(root: &Path) -> Result<(), String> {
    require_repository(root, CancellationToken::new()).await?;
    let status = run_git(root, &["status", "--porcelain"], CancellationToken::new()).await?;
    if status.head.trim().is_empty() && status.tail.trim().is_empty() {
        return Ok(());
    }
    Err(
        "Workspace có thay đổi chưa commit; hãy commit hoặc dọn trước khi dùng worktree."
            .to_string(),
    )
}

/// Adds a detached worktree at HEAD in the new folder `path` and sets it up.
/// Uncommitted changes of the main checkout stay unseen by it.
pub async fn add(
    scm: &Scm,
    host: &dyn WorktreeHost,
    main_root: &Path,
    path: &Path,
    worktree_id: &str,
    cancel: &CancellationToken,
) -> Result<AddedWorktree, String> {
    require_repository(main_root, cancel.child_token()).await?;
    // Serialize `git worktree add` per repository: concurrent adds on one
    // repo race inside git on `.git/worktrees/<id>/commondir`.
    let lock = lock_worktree_repo(scm, main_root).await;
    let target = path.to_string_lossy();
    let added = run_git(
        main_root,
        &["worktree", "add", target.as_ref(), "HEAD", "--detach"],
        cancel.child_token(),
    )
    .await?;
    drop(lock);
    if !succeeded(&added) {
        return Err(format!(
            "git worktree add thất bại: {}{}",
            added.head.trim(),
            added.tail.trim()
        ));
    }
    let applied = apply_on_create(host, main_root, path, worktree_id, &cancel.child_token()).await;
    if applied.setup_state == SetupState::Failed {
        let tail = applied.setup_log_tail.unwrap_or_default();
        let cleanup = cleanup_failed_create(scm, main_root, path).await;
        return Err(match cleanup {
            Ok(()) => format!("Worktree setup thất bại:\n{tail}"),
            Err(error) => {
                format!("Worktree setup thất bại:\n{tail}\nKhông dọn được worktree: {error}")
            }
        });
    }
    let head = run_git(path, &["rev-parse", "HEAD"], cancel.child_token()).await?;
    Ok(AddedWorktree {
        base_head_sha: head.head.trim().to_string(),
        setup_state: applied.setup_state,
        setup_log_tail: applied.setup_log_tail,
        warnings: applied.warnings,
    })
}

/// Runs the archive script, takes the links away, then unregisters and deletes the
/// worktree. A link that cannot be taken away stops the removal: deleting through
/// it would delete files of the main checkout.
pub async fn remove(
    scm: &Scm,
    host: &dyn WorktreeHost,
    path: &Path,
    cancel: CancellationToken,
) -> Result<(), String> {
    if !matches!(path.try_exists(), Ok(false)) {
        if windagent_platform::fs::is_reparse_point(path)
            || std::fs::symlink_metadata(path)
                .is_ok_and(|metadata| metadata.file_type().is_symlink())
        {
            return Err("Từ chối xóa worktree qua reparse point.".to_string());
        }
        prepare_removal(host, path, cancel).await?;
        unregister(scm, path, path).await?;
    }
    finish_removal(path);
    Ok(())
}

/// `git worktree remove --force` for `path`, then deletes what is left of it.
async fn unregister(scm: &Scm, from: &Path, path: &Path) -> Result<(), String> {
    {
        // The lock is held only around the git command, not the deletion.
        let _lock = lock_worktree_repo(scm, from).await;
        let target = path.to_string_lossy();
        let _ = run_git(
            path,
            &["worktree", "remove", "--force", target.as_ref()],
            CancellationToken::new(),
        )
        .await;
    }
    // Windows refuses while a program that just ended, or a virus scanner,
    // still has a file of the directory open.
    let mut wait = std::time::Duration::from_millis(50);
    loop {
        match std::fs::remove_dir_all(path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                if wait > std::time::Duration::from_secs(2) {
                    return Err(error.to_string());
                }
            }
            _ => return Ok(()),
        }
        tokio::time::sleep(wait).await;
        wait *= 2;
    }
}

#[derive(Debug, Clone, Default)]
struct CreateApply {
    pub setup_state: SetupState,
    pub setup_log_tail: Option<String>,
    pub warnings: Vec<WorktreeConfigWarning>,
}

fn log_warning(host: &dyn WorktreeHost, worktree_id: &str, warning: &WorktreeConfigWarning) {
    host.log(
        "worktree_config_warning",
        json!({
            "worktree_id": worktree_id,
            "code": warning.code,
            "field": warning.field,
            "path": warning.path,
            "message": warning.message,
        }),
    );
}

fn log_warnings(host: &dyn WorktreeHost, worktree_id: &str, warnings: &[WorktreeConfigWarning]) {
    for warning in warnings {
        log_warning(host, worktree_id, warning);
    }
}

fn push_warning(
    host: &dyn WorktreeHost,
    worktree_id: &str,
    warnings: &mut Vec<WorktreeConfigWarning>,
    code: &str,
    field: &str,
    path: &str,
    message: impl Into<String>,
) {
    let warning = WorktreeConfigWarning::new(code, field, path, message);
    log_warning(host, worktree_id, &warning);
    warnings.push(warning);
}

/// Áp dụng `.windagent/worktree.toml` ngay sau `git worktree add`: tạo
/// junction cho `shared`, sao chép `copy`, ghi tệp trạng thái, rồi chạy
/// `scripts.setup`. Không có tệp cấu hình → không làm gì (hành vi cũ).
async fn apply_on_create(
    host: &dyn WorktreeHost,
    main_root: &Path,
    worktree_root: &Path,
    worktree_id: &str,
    cancel: &CancellationToken,
) -> CreateApply {
    let Some(mut parsed) = load_validated_config(main_root, cancel).await else {
        return CreateApply::default();
    };
    let mut warnings = std::mem::take(&mut parsed.warnings);
    let config = parsed.config;
    log_warnings(host, worktree_id, &warnings);
    if config.is_empty() {
        return CreateApply {
            setup_state: SetupState::NotApplicable,
            setup_log_tail: None,
            warnings,
        };
    }
    let mut manifest = WorktreeManifest {
        version: MANIFEST_VERSION,
        worktree_id: worktree_id.to_string(),
        main_root: main_root.to_string_lossy().into_owned(),
        // Ghi danh sách dự kiến TRƯỚC khi tạo liên kết để host chết giữa
        // chừng vẫn gỡ được ở lần dọn sau.
        links: config.shared.clone(),
        copies: config.copy.clone(),
        setup_state: SetupState::NotApplicable,
        setup_log_tail: None,
        warnings: warnings.clone(),
    };
    if let Err(error) = write_manifest(worktree_root, &manifest) {
        push_warning(
            host,
            worktree_id,
            &mut warnings,
            "manifest_write_failed",
            "file",
            "",
            format!("Không ghi được tệp trạng thái worktree; bỏ qua cấu hình: {error}"),
        );
        return CreateApply {
            setup_state: SetupState::NotApplicable,
            setup_log_tail: None,
            warnings,
        };
    }
    let mut links = Vec::new();
    for rel in &config.shared {
        let destination = worktree_root.join(rel);
        if std::fs::symlink_metadata(&destination).is_ok() {
            push_warning(
                host,
                worktree_id,
                &mut warnings,
                "destination_exists",
                "shared",
                rel,
                "Đích đã tồn tại trong worktree; không ghi đè liên kết.",
            );
            continue;
        }
        if let Some(parent) = destination.parent()
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            push_warning(
                host,
                worktree_id,
                &mut warnings,
                "link_failed",
                "shared",
                rel,
                format!("Không tạo được thư mục cha: {error}"),
            );
            continue;
        }
        match create_dir_link(&destination, &main_root.join(rel)) {
            Ok(()) => links.push(rel.clone()),
            Err(error) => push_warning(
                host,
                worktree_id,
                &mut warnings,
                "link_failed",
                "shared",
                rel,
                format!("Không tạo được liên kết: {error}"),
            ),
        }
    }
    let mut copies = Vec::new();
    for rel in &config.copy {
        let destination = worktree_root.join(rel);
        if std::fs::symlink_metadata(&destination).is_ok() {
            push_warning(
                host,
                worktree_id,
                &mut warnings,
                "destination_exists",
                "copy",
                rel,
                "Đích đã tồn tại trong worktree; không ghi đè bản sao.",
            );
            continue;
        }
        match copy_entry(&main_root.join(rel), &destination, 0) {
            Ok(()) => copies.push(rel.clone()),
            Err(error) => {
                // Dọn phần sao chép dở (đích chưa tồn tại trước đó).
                if let Ok(metadata) = std::fs::symlink_metadata(&destination) {
                    if metadata.is_dir() {
                        let _ = std::fs::remove_dir_all(&destination);
                    } else {
                        let _ = std::fs::remove_file(&destination);
                    }
                }
                push_warning(
                    host,
                    worktree_id,
                    &mut warnings,
                    "copy_failed",
                    "copy",
                    rel,
                    format!("Sao chép thất bại: {error}"),
                );
            }
        }
    }
    manifest.links = links;
    manifest.copies = copies;
    manifest.warnings = warnings.clone();
    if let Err(error) = write_manifest(worktree_root, &manifest) {
        // Danh sách dự kiến vẫn còn trong tệp cũ nên việc gỡ liên kết vẫn an toàn.
        push_warning(
            host,
            worktree_id,
            &mut warnings,
            "manifest_write_failed",
            "file",
            "",
            format!("Không cập nhật được tệp trạng thái worktree: {error}"),
        );
    }
    let mut setup_state = SetupState::NotApplicable;
    let mut setup_log_tail = None;
    if let Some(script) = config.scripts.setup.as_deref() {
        manifest.setup_state = SetupState::Running;
        manifest.warnings = warnings.clone();
        let _ = write_manifest(worktree_root, &manifest);
        let outcome = host
            .run_script(worktree_root, script, cancel.child_token())
            .await;
        setup_state = outcome.state;
        setup_log_tail = Some(outcome.log_tail.clone());
        host.log(
            "worktree_setup",
            json!({
                "worktree_id": worktree_id,
                "state": outcome.state,
                "exit_code": outcome.exit_code,
                "status": outcome.status,
                "duration_ms": outcome.duration_ms,
                "log_tail": outcome.log_tail,
            }),
        );
        manifest.setup_state = outcome.state;
        manifest.setup_log_tail = Some(outcome.log_tail);
        manifest.warnings = warnings.clone();
        let _ = write_manifest(worktree_root, &manifest);
    }
    CreateApply {
        setup_state,
        setup_log_tail,
        warnings,
    }
}

/// Chạy `scripts.archive` (nếu có, đọc từ checkout chính) rồi gỡ mọi
/// junction/symlink đã ghi trong tệp trạng thái TRƯỚC khi cây worktree bị xóa.
/// Archive lỗi chỉ ghi log cảnh báo; lỗi gỡ liên kết trả `Err` để bên gọi
/// không xóa cây.
pub async fn prepare_removal(
    host: &dyn WorktreeHost,
    worktree_root: &Path,
    cancel: CancellationToken,
) -> Result<(), String> {
    let Some(manifest) = read_manifest_strict(worktree_root)? else {
        return Ok(());
    };
    let main_root = PathBuf::from(&manifest.main_root);
    if !manifest.main_root.is_empty()
        && main_root.is_dir()
        && worktree_root.is_dir()
        && let Some(parsed) = read_config_file(&main_root)
        && let Some(script) = parsed.config.scripts.archive.as_deref()
    {
        let outcome = host.run_script(worktree_root, script, cancel).await;
        host.log(
            "worktree_archive",
            json!({
                "worktree_id": manifest.worktree_id,
                "state": outcome.state,
                "exit_code": outcome.exit_code,
                "status": outcome.status,
                "duration_ms": outcome.duration_ms,
                "log_tail": outcome.log_tail,
            }),
        );
        if outcome.state != SetupState::Succeeded {
            host.log(
                "worktree_archive_failed",
                json!({
                    "worktree_id": manifest.worktree_id,
                    "log_tail": outcome.log_tail,
                }),
            );
        }
    }
    unlink_manifest_links(worktree_root)?;
    Ok(())
}

/// Xóa tệp trạng thái sau khi thư mục worktree đã bị xóa.
fn finish_removal(worktree_root: &Path) {
    let _ = std::fs::remove_file(manifest_path(worktree_root));
}

/// Dọn worktree vừa tạo khi script setup thất bại: gỡ liên kết trước, rồi
/// `git worktree remove --force`, rồi xóa phần còn sót.
async fn cleanup_failed_create(
    scm: &Scm,
    main_root: &Path,
    worktree_root: &Path,
) -> Result<(), String> {
    unlink_manifest_links(worktree_root)?;
    unregister(scm, main_root, worktree_root).await?;
    finish_removal(worktree_root);
    let _ = run_git(main_root, &["worktree", "prune"], CancellationToken::new()).await;
    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use super::config::WORKTREE_CONFIG_PATH;
    use super::fixtures::*;
    use super::*;

    struct NoScripts;

    impl WorktreeHost for NoScripts {
        fn run_script<'a>(
            &'a self,
            _: &'a Path,
            script: &'a str,
            _: CancellationToken,
        ) -> BoxFuture<'a, ScriptOutcome> {
            panic!("no script expected: {script}")
        }

        fn log(&self, _: &str, _: Value) {}
    }

    #[tokio::test]
    async fn copy_does_not_follow_directory_symlink() {
        let temp = tempfile::tempdir().expect("temp");
        let repo = temp.path().join("repo");
        let worktree = temp.path().join("wt");
        std::fs::create_dir_all(&worktree).expect("worktree");
        init_repo(
            &repo,
            &[
                (".gitignore", "linked-dir/\ntarget-dir/\n"),
                (WORKTREE_CONFIG_PATH, "copy = [\"linked-dir\"]\n"),
                ("target-dir/secret.txt", "external-content"),
            ],
        );
        // A directory junction (symlink) in the copy list must not be followed.
        create_dir_link(&repo.join("linked-dir"), &repo.join("target-dir"))
            .expect("source junction");
        let cancel = CancellationToken::new();
        let applied = apply_on_create(&NoScripts, &repo, &worktree, "wt", &cancel).await;
        assert!(
            applied
                .warnings
                .iter()
                .any(|warning| warning.code == "copy_failed" && warning.path == "linked-dir"),
            "{:?}",
            applied.warnings
        );
        assert!(
            std::fs::symlink_metadata(worktree.join("linked-dir")).is_err(),
            "không được tạo bản sao từ thư mục liên kết"
        );
        assert!(
            !worktree.join("target-dir").exists(),
            "nội dung đích của liên kết không được sao chép"
        );
        let _ = std::fs::remove_dir(repo.join("linked-dir"));
    }
}
