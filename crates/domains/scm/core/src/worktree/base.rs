//! How far a worktree is behind the base of its repository, read from local refs.

use std::path::Path;

use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use super::config::read_config_file;
use crate::repo::run_git;
use crate::{CommandResult, RunStatus};

/// Số tiêu đề commit gần nhất ở cảnh báo base tụt.
pub const BASE_BEHIND_SUBJECT_LIMIT: usize = 5;

fn command_stdout(result: &CommandResult) -> String {
    let mut text = result.head.clone();
    if result.truncated {
        text.push_str(&result.tail);
    }
    text
}

async fn git_stdout(root: &Path, args: &[&str], cancel: &CancellationToken) -> Option<String> {
    let result = run_git(root, args, cancel.child_token()).await.ok()?;
    matches!(result.status, RunStatus::Exited { code: 0 }).then(|| command_stdout(&result))
}

/// Kết quả tính base tụt của một worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaseBehind {
    /// Ref nền (upstream hoặc `base` cấu hình).
    pub base: String,
    /// Số commit worktree HEAD đứng sau base.
    pub behind: u64,
    /// Tối đa 5 tiêu đề commit gần nhất trên base mà worktree chưa có.
    pub subjects: Vec<String>,
}

/// Hàm thuần: dựng [`BaseBehind`] từ số commit và tiêu đề; trả `None` khi
/// không tụt (`behind == 0`). Tiêu đề rỗng bị bỏ, tối đa
/// [`BASE_BEHIND_SUBJECT_LIMIT`] tiêu đề.
pub fn base_behind_from_parts(behind: u64, base: &str, subjects: &[String]) -> Option<BaseBehind> {
    if behind == 0 {
        return None;
    }
    let base = base.trim();
    if base.is_empty() {
        return None;
    }
    let subjects = subjects
        .iter()
        .map(|subject| subject.trim())
        .filter(|subject| !subject.is_empty())
        .take(BASE_BEHIND_SUBJECT_LIMIT)
        .map(str::to_string)
        .collect();
    Some(BaseBehind {
        base: base.to_string(),
        behind,
        subjects,
    })
}

/// Hàm thuần: câu cảnh báo preamble theo mẫu DES-ORCH-013 mục 12; `None` khi
/// không tụt.
pub fn base_behind_warning(info: &BaseBehind) -> Option<String> {
    if info.behind == 0 {
        return None;
    }
    let subjects = if info.subjects.is_empty() {
        "(none)".to_string()
    } else {
        info.subjects.join("; ")
    };
    Some(format!(
        "Your worktree HEAD is {} commits behind {}. The 5 most recent subjects on {} not in your worktree: {}. If any look relevant to your task, either pull them in or escalate to the coordinator before starting.",
        info.behind, info.base, info.base, subjects
    ))
}

fn is_hex_sha(value: &str) -> bool {
    value.len() >= 7 && value.chars().all(|c| c.is_ascii_hexdigit())
}

/// Tính base tụt bằng Git (chỉ đọc ref cục bộ, KHÔNG gọi mạng/fetch).
///
/// `configured_base` là `base` trong `.windagent/worktree.toml`; `None` thì
/// dùng upstream của nhánh hiện tại ở checkout chính, không có upstream thì
/// trả `None`. Trả `None` khi worktree không tụt hoặc không xác định được
/// base/HEAD.
pub async fn worktree_base_behind(
    main_root: &Path,
    worktree_path: &Path,
    configured_base: Option<&str>,
    cancel: &CancellationToken,
) -> Option<BaseBehind> {
    let configured = configured_base
        .map(str::trim)
        .filter(|base| !base.is_empty());
    if configured.is_some_and(|base| base.starts_with('-')) {
        return None;
    }
    let base_label = match configured {
        Some(base) => base.to_string(),
        None => {
            let upstream = git_stdout(
                main_root,
                &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
                cancel,
            )
            .await?;
            let name = upstream.trim().to_string();
            if name.is_empty() {
                return None;
            }
            name
        }
    };
    let base_sha = git_stdout(
        main_root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{base_label}^{{commit}}"),
        ],
        cancel,
    )
    .await?;
    let base_sha = base_sha.trim();
    if !is_hex_sha(base_sha) {
        return None;
    }
    let head_sha = git_stdout(
        worktree_path,
        &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
        cancel,
    )
    .await?;
    let head_sha = head_sha.trim();
    if !is_hex_sha(head_sha) {
        return None;
    }
    let range = format!("{head_sha}..{base_sha}");
    let count_text = git_stdout(main_root, &["rev-list", "--count", &range], cancel).await?;
    let behind: u64 = count_text.trim().parse().ok()?;
    if behind == 0 {
        return None;
    }
    let log_text = git_stdout(
        main_root,
        &[
            "--no-pager",
            "log",
            "--no-color",
            "--format=%s",
            "-n",
            "5",
            &range,
        ],
        cancel,
    )
    .await?;
    let subjects: Vec<String> = log_text
        .lines()
        .map(|line| line.trim_end_matches('\r').trim().to_string())
        .filter(|line| !line.is_empty())
        .take(BASE_BEHIND_SUBJECT_LIMIT)
        .collect();
    base_behind_from_parts(behind, &base_label, &subjects)
}

/// Tiện ích cho PH08: dùng `base` trong `.windagent/worktree.toml` (nếu có),
/// không có thì upstream của nhánh hiện tại ở checkout chính.
pub async fn worktree_base_behind_configured(
    main_root: &Path,
    worktree_path: &Path,
    cancel: &CancellationToken,
) -> Option<BaseBehind> {
    let base = read_config_file(main_root).and_then(|parsed| parsed.config.base);
    worktree_base_behind(main_root, worktree_path, base.as_deref(), cancel).await
}

#[cfg(test)]
mod tests {
    use super::super::config::WORKTREE_CONFIG_PATH;
    use super::super::fixtures::*;
    use super::*;

    #[test]
    fn base_behind_pure_summary_is_none_when_not_behind_and_caps_subjects() {
        assert!(base_behind_from_parts(0, "origin/main", &["x".to_string()]).is_none());
        let subjects: Vec<String> = (1..=7).map(|index| format!("subject {index}")).collect();
        let summary = base_behind_from_parts(3, "origin/main", &subjects).expect("behind");
        assert_eq!(summary.behind, 3);
        assert_eq!(summary.base, "origin/main");
        assert_eq!(summary.subjects.len(), 5);
        assert_eq!(summary.subjects[0], "subject 1");
        assert_eq!(summary.subjects[4], "subject 5");
        let warning = base_behind_warning(&summary).expect("warning");
        assert_eq!(
            warning,
            "Your worktree HEAD is 3 commits behind origin/main. The 5 most recent subjects on origin/main not in your worktree: subject 1; subject 2; subject 3; subject 4; subject 5. If any look relevant to your task, either pull them in or escalate to the coordinator before starting."
        );
        // Không tụt thì không bao giờ có cảnh báo.
        assert!(
            base_behind_warning(&BaseBehind {
                base: "main".to_string(),
                behind: 0,
                subjects: vec!["x".to_string()],
            })
            .is_none()
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn base_behind_git_counts_commits_and_subjects() {
        let temp = tempfile::tempdir().expect("temp");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        init_repo(&repo, &[("a.txt", "0")]);
        let first = git_ok(&repo, &["rev-parse", "HEAD"]).trim().to_string();
        let old_worktree = temp.path().join("wt-old");
        git_ok(
            &repo,
            &[
                "worktree",
                "add",
                "--detach",
                old_worktree.to_string_lossy().as_ref(),
                &first,
            ],
        );
        for (index, subject) in ["fix one", "fix two", "fix three"].iter().enumerate() {
            write_file(&repo, "a.txt", &format!("change {index}"));
            git_ok(&repo, &["commit", "--quiet", "-am", subject]);
        }
        let cancel = CancellationToken::new();
        let behind = worktree_base_behind(&repo, &old_worktree, Some("main"), &cancel)
            .await
            .expect("worktree is behind main");
        assert_eq!(behind.base, "main");
        assert_eq!(behind.behind, 3);
        assert_eq!(behind.subjects, vec!["fix three", "fix two", "fix one"]);

        // Không có `base` cấu hình và nhánh chính không có upstream → bỏ qua.
        assert!(
            worktree_base_behind(&repo, &old_worktree, None, &cancel)
                .await
                .is_none()
        );
        // Có upstream cục bộ (không mạng) → dùng upstream làm base.
        git_ok(&repo, &["branch", "base-ref", "main"]);
        git_ok(&repo, &["branch", "--set-upstream-to=base-ref", "main"]);
        let behind = worktree_base_behind(&repo, &old_worktree, None, &cancel)
            .await
            .expect("worktree is behind upstream");
        assert_eq!(behind.base, "base-ref");
        assert_eq!(behind.behind, 3);

        // `base` cấu hình trong .windagent/worktree.toml được dùng khi có.
        write_file(&repo, WORKTREE_CONFIG_PATH, "base = \"base-ref\"\n");
        let behind = worktree_base_behind_configured(&repo, &old_worktree, &cancel)
            .await
            .expect("worktree is behind configured base");
        assert_eq!(behind.base, "base-ref");
        assert_eq!(behind.behind, 3);

        // Worktree ở đúng đầu base → None (không bao giờ cảnh báo khi N = 0).
        let tip_worktree = temp.path().join("wt-tip");
        git_ok(
            &repo,
            &[
                "worktree",
                "add",
                "--detach",
                tip_worktree.to_string_lossy().as_ref(),
                "main",
            ],
        );
        assert!(
            worktree_base_behind(&repo, &tip_worktree, Some("main"), &cancel)
                .await
                .is_none()
        );
    }
}
