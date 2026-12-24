//! Session-scoped Git command guard (PH19, TASK-ORCH-019).
//!
//! AI sessions created for fixing a failed commit hook (`HookFix`) or
//! resolving merge/rebase conflicts (`ConflictResolve`) carry a
//! [`GitGuard`] in their policy [`Rules`]. The guard is enforced in
//! [`crate::decision::evaluate`] before any ask/allow decision, including
//! nested shells, assignments and transparent wrappers, so prompt wording is
//! not the only barrier.

use crate::action::{Action, Shell, normalize_path};
use crate::command::{canonical_command_name, parsed_commands};

/// Session-scoped Git policy enforced by [`crate::decision::evaluate`] for AI Git sessions
/// (TASK-ORCH-019). `None` keeps ordinary sessions unchanged.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GitGuard {
    #[default]
    None,
    /// Hook-fix sessions: no hook bypass, no commit/push, no destructive cleanup.
    HookFix,
    /// Company workers: same rule set as [`GitGuard::HookFix`] (no hook bypass,
    /// no commit/push, no protected hook path writes) with company wording.
    CompanyWorker,
    /// Conflict-resolution sessions: inspect and `git add`/`git rm` only; the
    /// user clicks Continue themselves.
    ConflictResolve,
}

/// A parsed `git` invocation: global `-c` config overrides, the subcommand and
/// the remaining arguments. `subcommand` is `None` for malformed/global-only
/// invocations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitInvocation {
    pub global_config: Vec<String>,
    pub subcommand: Option<String>,
    pub args: Vec<String>,
}

const HOOK_FIX_DENIED_SUBCOMMANDS: &[&str] = &[
    "commit",
    "commit-tree",
    "push",
    "pull",
    "merge",
    "rebase",
    "cherry-pick",
    "revert",
    "am",
    "reset",
    "checkout",
    "restore",
    "switch",
    "clean",
    "stash",
    "config",
    "update-ref",
    "replace",
    "filter-branch",
    "gc",
    "branch",
    "tag",
    "notes",
];

const CONFLICT_RESOLVE_ALLOWED_SUBCOMMANDS: &[&str] = &[
    "add",
    "rm",
    "status",
    "diff",
    "diff-files",
    "diff-index",
    "diff-tree",
    "log",
    "show",
    "rev-parse",
    "ls-files",
    "ls-tree",
    "grep",
    "blame",
    "cat-file",
    "merge-base",
    "name-rev",
    "describe",
    "shortlog",
    "reflog",
    "check-ignore",
    "check-attr",
    "show-ref",
    "for-each-ref",
];

const CONFLICT_RESOLVE_DENIED_ARGS: &[&str] = &["--continue", "--skip", "--abort", "--quit"];

/// Parses one effective `git <global opts> <subcommand> <args>` command.
/// Returns `None` when `words` is not a `git` invocation.
#[must_use]
pub fn parse_git_invocation(words: &[String], shell: Shell) -> Option<GitInvocation> {
    let (name, rest) = words.split_first()?;
    if canonical_command_name(name, shell) != "git" {
        return None;
    }
    let mut global_config = Vec::new();
    let mut index = 0usize;
    while index < rest.len() {
        let token = &rest[index];
        if token == "--" {
            index += 1;
            break;
        }
        if !token.starts_with('-') || token == "-" {
            break;
        }
        if token == "-c" || token == "-C" {
            let value = rest.get(index + 1);
            if token == "-c"
                && let Some(value) = value
            {
                global_config.push(value.clone());
            }
            index += if value.is_some() { 2 } else { 1 };
            continue;
        }
        if let Some(value) = token.strip_prefix("-c")
            && !value.is_empty()
        {
            global_config.push(value.to_string());
            index += 1;
            continue;
        }
        if let Some(value) = token.strip_prefix("--config-env=") {
            global_config.push(value.to_string());
            index += 1;
            continue;
        }
        if matches!(
            token.as_str(),
            "--git-dir"
                | "--work-tree"
                | "--namespace"
                | "--config-env"
                | "--super-prefix"
                | "--attr-source"
        ) {
            index += if rest.get(index + 1).is_some() { 2 } else { 1 };
            continue;
        }
        // Long option with attached value or a flag without a value.
        index += 1;
    }
    let subcommand = rest
        .get(index)
        .map(|token| token.to_ascii_lowercase())
        .filter(|token| !token.is_empty());
    let args = if subcommand.is_some() {
        rest.get(index + 1..).unwrap_or(&[]).to_vec()
    } else {
        Vec::new()
    };
    Some(GitInvocation {
        global_config,
        subcommand,
        args,
    })
}

/// All `git` invocations of a shell command line (including nested shells,
/// wrappers, assignments and command substitutions).
#[must_use]
pub fn git_invocations(command_line: &str, shell: Shell) -> Vec<GitInvocation> {
    parsed_commands(command_line, shell)
        .iter()
        .filter_map(|parsed| parse_git_invocation(&parsed.words, shell))
        .collect()
}

/// Environment assignments before the command that disable or redirect hooks.
fn hook_env_override(prefix: &[String]) -> Option<String> {
    for word in prefix {
        let Some((key, value)) = word.split_once('=') else {
            continue;
        };
        let key_upper = key.trim().trim_end_matches('+').to_ascii_uppercase();
        if (key_upper == "HUSKY" && value.trim() == "0")
            || key_upper.starts_with("HUSKY_SKIP_HOOKS")
            || key_upper.starts_with("GIT_CONFIG_")
        {
            return Some(word.clone());
        }
    }
    None
}

fn config_key_is_hooks_path(entry: &str) -> bool {
    let key = entry.split_once('=').map_or(entry, |(key, _)| key);
    key.trim().eq_ignore_ascii_case("core.hookspath")
}

fn short_flag_cluster_has_n(flag: &str) -> bool {
    flag.starts_with('-')
        && !flag.starts_with("--")
        && flag.len() > 1
        && flag[1..].chars().any(|ch| ch == 'n')
}

#[derive(Clone, Copy)]
struct HookFixLabel {
    actor: &'static str,
    policy: &'static str,
}

const HOOK_FIX_LABEL: HookFixLabel = HookFixLabel {
    actor: "Phiên sửa hook",
    policy: "chính sách PH19",
};

const COMPANY_WORKER_LABEL: HookFixLabel = HookFixLabel {
    actor: "Worker công ty",
    policy: "chính sách worker công ty",
};

fn hook_fix_violation(command_line: &str, shell: Shell) -> Option<String> {
    hook_fix_violation_labeled(command_line, shell, HOOK_FIX_LABEL)
}

fn company_worker_violation(command_line: &str, shell: Shell) -> Option<String> {
    hook_fix_violation_labeled(command_line, shell, COMPANY_WORKER_LABEL)
}

fn hook_fix_violation_labeled(
    command_line: &str,
    shell: Shell,
    label: HookFixLabel,
) -> Option<String> {
    let actor = label.actor;
    let policy = label.policy;
    for parsed in parsed_commands(command_line, shell) {
        let Some(invocation) = parse_git_invocation(&parsed.words, shell) else {
            continue;
        };
        if let Some(prefix_hit) = hook_env_override(&parsed.prefix) {
            return Some(format!(
                "{actor} không được dùng biến môi trường `{prefix_hit}` để bỏ qua hoặc đổi hook ({policy})."
            ));
        }
        if invocation
            .global_config
            .iter()
            .any(|entry| config_key_is_hooks_path(entry))
        {
            return Some(format!("{actor} không được đổi core.hooksPath ({policy})."));
        }
        let Some(subcommand) = invocation.subcommand.as_deref() else {
            continue;
        };
        if HOOK_FIX_DENIED_SUBCOMMANDS.contains(&subcommand) {
            return Some(format!(
                "{actor} không được chạy `git {subcommand}` ({policy}: không bỏ qua hook, không commit, không push)."
            ));
        }
        if invocation
            .args
            .iter()
            .any(|arg| arg.eq_ignore_ascii_case("--no-verify"))
        {
            return Some(format!("{actor} không được dùng --no-verify ({policy})."));
        }
        if subcommand == "commit"
            && invocation
                .args
                .iter()
                .any(|arg| arg == "-n" || short_flag_cluster_has_n(arg))
        {
            return Some(format!(
                "{actor} không được dùng cờ -n của git để bỏ qua hook ({policy})."
            ));
        }
    }
    None
}

fn conflict_resolve_violation(command_line: &str, shell: Shell) -> Option<String> {
    for invocation in git_invocations(command_line, shell) {
        let Some(subcommand) = invocation.subcommand.as_deref() else {
            continue;
        };
        if !CONFLICT_RESOLVE_ALLOWED_SUBCOMMANDS.contains(&subcommand) {
            return Some(format!(
                "Phiên giải xung đột chỉ được chỉnh tệp và stage bằng git add/git rm; không được chạy `git {subcommand}` — người dùng tự bấm Tiếp tục (chính sách PH19)."
            ));
        }
        if invocation
            .args
            .iter()
            .any(|arg| CONFLICT_RESOLVE_DENIED_ARGS.contains(&arg.as_str()))
        {
            return Some(format!(
                "Phiên giải xung đột không được chạy bước continue/skip/abort của `git {subcommand}` — người dùng tự bấm Tiếp tục (chính sách PH19)."
            ));
        }
    }
    None
}

/// Returns a denial reason when `command_line` violates `guard`.
#[must_use]
pub fn git_guard_violation(command_line: &str, shell: Shell, guard: GitGuard) -> Option<String> {
    match guard {
        GitGuard::None => None,
        GitGuard::HookFix => hook_fix_violation(command_line, shell),
        GitGuard::CompanyWorker => company_worker_violation(command_line, shell),
        GitGuard::ConflictResolve => conflict_resolve_violation(command_line, shell),
    }
}

fn normalized_forbidden(path: &str) -> Option<String> {
    let normalized = normalize_path(path).trim_end_matches('\\').to_string();
    if normalized.is_empty() {
        None
    } else {
        Some(normalized)
    }
}

fn path_starts_with_forbidden(path: &str, forbidden: &str) -> bool {
    let path = normalize_path(path);
    let path = path.strip_prefix(".\\").unwrap_or(&path);
    let Some(forbidden) = normalized_forbidden(forbidden) else {
        return false;
    };
    if path == forbidden
        || path
            .strip_prefix(&forbidden)
            .is_some_and(|rest| rest.starts_with('\\'))
    {
        return true;
    }
    // Relative protected paths (`.git`, `.husky`, a relative `core.hooksPath`)
    // also match inside a linked worktree whose absolute root differs from the
    // coordinator workspace root.
    let absolute = forbidden.starts_with('\\') || forbidden.as_bytes().get(1) == Some(&b':');
    if absolute {
        return false;
    }
    let needle = format!("\\{forbidden}\\");
    path.contains(&needle) || path.ends_with(&format!("\\{forbidden}"))
}

/// True when `path` equals or lies under any protected hook path.
#[must_use]
pub fn git_guard_path_blocked(path: &str, forbidden_paths: &[String]) -> bool {
    forbidden_paths
        .iter()
        .any(|forbidden| path_starts_with_forbidden(path, forbidden))
}

fn guard_name(guard: GitGuard) -> &'static str {
    match guard {
        GitGuard::HookFix => "Phiên sửa hook",
        GitGuard::CompanyWorker => "Worker công ty",
        GitGuard::ConflictResolve => "Phiên giải xung đột",
        GitGuard::None => "Phiên Git AI",
    }
}

fn path_guard_reason(guard: GitGuard, path: &str) -> String {
    format!(
        "{} không được ghi/sửa/xóa tệp dưới đường dẫn bảo vệ hook `{path}` (chính sách PH19).",
        guard_name(guard)
    )
}

fn is_mutating_file_command(name: &str) -> bool {
    matches!(
        name,
        "rm" | "del"
            | "erase"
            | "rmdir"
            | "remove-item"
            | "ri"
            | "mv"
            | "move"
            | "move-item"
            | "mi"
            | "cp"
            | "copy"
            | "copy-item"
            | "cpi"
            | "new-item"
            | "ni"
            | "set-content"
            | "sc"
            | "add-content"
            | "ac"
            | "out-file"
            | "clear-content"
            | "tee"
            | "ln"
            | "touch"
            | "truncate"
            | "chmod"
            | "chown"
            | "sed"
            | "perl"
            | "patch"
    )
}

/// Combined PH19 guard for one action: command rules plus write/delete
/// protection for `.git`, configured `core.hooksPath` and `.husky` paths.
#[must_use]
pub fn git_guard_action_violation(
    action: &Action,
    guard: GitGuard,
    forbidden_paths: &[String],
) -> Option<String> {
    match action {
        Action::WriteFile { path, .. } | Action::DeleteFile { path, .. } => {
            let protected = forbidden_paths
                .iter()
                .find(|forbidden| path_starts_with_forbidden(path.as_str(), forbidden));
            protected.map(|forbidden| path_guard_reason(guard, forbidden))
        }
        Action::RunCommand {
            command_line,
            shell,
            ..
        } => git_guard_violation(command_line, *shell, guard).or_else(|| {
            command_writes_forbidden_path(command_line, *shell, guard, forbidden_paths)
        }),
        _ => None,
    }
}

fn command_writes_forbidden_path(
    command_line: &str,
    shell: Shell,
    guard: GitGuard,
    forbidden_paths: &[String],
) -> Option<String> {
    if forbidden_paths.is_empty() {
        return None;
    }
    for parsed in parsed_commands(command_line, shell) {
        let Some(first) = parsed.words.first() else {
            continue;
        };
        let name = canonical_command_name(first, shell);
        let mutating = if matches!(name.as_str(), "sed" | "perl") {
            parsed
                .words
                .iter()
                .any(|word| word == "-i" || word.starts_with("-i") || word == "-pi")
        } else {
            is_mutating_file_command(&name)
        };
        if !mutating {
            continue;
        }
        for token in parsed.words.iter().skip(1).chain(parsed.prefix.iter()) {
            if let Some(forbidden) = forbidden_paths
                .iter()
                .find(|forbidden| path_starts_with_forbidden(token, forbidden))
            {
                return Some(path_guard_reason(guard, forbidden));
            }
        }
    }
    let normalized_line = normalize_path(command_line);
    for forbidden in forbidden_paths {
        let Some(forbidden_norm) = normalized_forbidden(forbidden) else {
            continue;
        };
        let mut search_from = 0usize;
        while let Some(offset) = normalized_line[search_from..].find(&forbidden_norm) {
            let start = search_from + offset;
            let end = start + forbidden_norm.len();
            let before_ok = start == 0
                || normalized_line[..start]
                    .chars()
                    .next_back()
                    .is_some_and(|ch| {
                        ch.is_whitespace()
                            || matches!(ch, '"' | '\'' | '=' | '(' | ';' | '&' | '|' | '>')
                    });
            let after_ok = end == normalized_line.len()
                || normalized_line[end..].chars().next().is_some_and(|ch| {
                    ch.is_whitespace()
                        || matches!(ch, '"' | '\'' | ')' | ';' | '&' | '|' | '>' | '\\')
                });
            if before_ok && after_ok {
                let prefix = normalized_line[..start].trim_end();
                if prefix.ends_with('>') {
                    return Some(path_guard_reason(guard, forbidden));
                }
            }
            search_from = start + forbidden_norm.len().max(1);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn denied_hook_fix(command: &str) -> bool {
        git_guard_violation(command, Shell::Bash, GitGuard::HookFix).is_some()
    }

    fn allowed_hook_fix(command: &str) -> bool {
        git_guard_violation(command, Shell::Bash, GitGuard::HookFix).is_none()
    }

    fn denied_conflict(command: &str) -> bool {
        git_guard_violation(command, Shell::Bash, GitGuard::ConflictResolve).is_some()
    }

    fn allowed_conflict(command: &str) -> bool {
        git_guard_violation(command, Shell::Bash, GitGuard::ConflictResolve).is_none()
    }

    #[test]
    fn hook_fix_blocks_commit_push_bypass_and_nested_forms() {
        for command in [
            "git commit -m x",
            "git push",
            "git commit --no-verify -m x",
            "git commit -n -m x",
            "git commit -an -m x",
            "git -c core.hooksPath=/dev/null commit -m x",
            "git -c core.hooksPath=/dev/null status",
            "git -C repo -c core.hooksPath=C:/tmp commit -m x",
            "HUSKY=0 git commit -m x",
            "HUSKY_SKIP_HOOKS=1 git commit -m x",
            "env GIT_CONFIG_COUNT=1 git -c core.hooksPath=x commit -m x",
            "git config core.hooksPath x",
            "git config --unset core.hooksPath",
            "git reset --hard",
            "git clean -fd",
            "git stash",
            "git checkout .",
            "git switch main",
            "git merge origin/main",
            "git rebase main",
            "bash -c 'git commit -m x'",
            "bash -lc \"git push\"",
            "pwsh -Command \"git push\"",
            "cmd /c \"git commit -m x\"",
            "rtk proxy git push",
            "timeout 5 git push",
            "sudo env HUSKY=0 git commit -m x",
            "echo \"$(git commit -m x)\"",
            "echo `git push`",
            "if true; then git commit -m x; fi",
            "find . -exec git commit -m x \\;",
        ] {
            assert!(denied_hook_fix(command), "must deny: {command}");
        }
        for command in [
            "git add a.txt",
            "git status",
            "git diff --cached",
            "git log -1",
            "npm test",
            "echo git",
            "grep -r 'git commit' src",
        ] {
            assert!(allowed_hook_fix(command), "must allow: {command}");
        }
        // PowerShell without wrappers and Cmd shell both parse git directly.
        assert!(git_guard_violation("git commit -m x", Shell::Pwsh, GitGuard::HookFix).is_some());
        assert!(git_guard_violation("git commit -m x", Shell::Cmd, GitGuard::HookFix).is_some());
    }

    #[test]
    fn conflict_resolve_only_allows_inspection_and_staging() {
        for command in [
            "git merge --continue",
            "git rebase --continue",
            "git cherry-pick --continue",
            "git rebase --skip",
            "git merge --abort",
            "git cherry-pick --abort",
            "git am --continue",
            "git commit -m x",
            "git push",
            "git reset --hard",
            "git checkout --ours a.txt",
            "git restore a.txt",
            "git stash",
            "git switch main",
            "bash -c 'git rebase --continue'",
            "pwsh -Command \"git push\"",
            "echo \"$(git merge --abort)\"",
            "git add --continue",
        ] {
            assert!(denied_conflict(command), "must deny: {command}");
        }
        for command in [
            "git add a.txt",
            "git rm deleted.txt",
            "git status",
            "git diff",
            "git log --oneline",
            "git show HEAD",
            "npm test",
            "cargo test",
        ] {
            assert!(allowed_conflict(command), "must allow: {command}");
        }
    }

    #[test]
    fn parse_git_invocation_handles_global_options() {
        let words: Vec<String> = [
            "git",
            "-C",
            "repo",
            "-c",
            "core.hooksPath=x",
            "commit",
            "-m",
            "hi",
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
        let parsed = parse_git_invocation(&words, Shell::Bash).expect("git");
        assert_eq!(parsed.global_config, vec!["core.hooksPath=x".to_string()]);
        assert_eq!(parsed.subcommand.as_deref(), Some("commit"));
        assert_eq!(parsed.args, vec!["-m".to_string(), "hi".to_string()]);
        assert!(parse_git_invocation(&["echo".to_string()], Shell::Bash).is_none());
    }

    #[test]
    fn guard_none_never_blocks() {
        assert!(git_guard_violation("git commit -m x", Shell::Bash, GitGuard::None).is_none());
    }
    fn protected_facts() -> crate::action::PathFacts {
        crate::action::PathFacts {
            inside_workspace: true,
            is_secret: false,
            is_protected: false,
        }
    }

    fn write_action(path: &str) -> Action {
        Action::WriteFile {
            path: crate::action::CanonicalPath::new(path),
            facts: protected_facts(),
        }
    }

    fn delete_action(path: &str) -> Action {
        Action::DeleteFile {
            path: crate::action::CanonicalPath::new(path),
            facts: protected_facts(),
        }
    }

    fn run_action(command: &str) -> Action {
        Action::RunCommand {
            command_line: command.to_string(),
            shell: Shell::Bash,
            cwd: protected_facts(),
            workspace_root: crate::action::CanonicalPath::new(r"C:\repo"),
            secret_dirs: Vec::new(),
            network: false,
            checked_read: false,
        }
    }

    fn guarded_rules(guard: GitGuard) -> crate::decision::Rules {
        crate::decision::Rules {
            git_guard: guard,
            git_guard_paths: vec![
                r"C:\repo\.git".to_string(),
                ".git".to_string(),
                r"C:\repo\.husky".to_string(),
                ".husky".to_string(),
                r"C:\repo\custom-hooks".to_string(),
                "custom-hooks".to_string(),
            ],
            ..Default::default()
        }
    }

    fn is_hook_path_deny(decision: &crate::decision::Decision) -> bool {
        matches!(
            decision,
            crate::decision::Decision::Deny { reason }
                if reason.contains("đường dẫn bảo vệ hook")
        )
    }

    #[test]
    fn file_tools_cannot_write_or_delete_git_hooks_husky_or_hooks_path() {
        for guard in [
            GitGuard::HookFix,
            GitGuard::CompanyWorker,
            GitGuard::ConflictResolve,
        ] {
            let rules = guarded_rules(guard);
            for path in [
                r"C:\repo\.git\hooks\pre-commit",
                r"C:\repo\.git\config",
                r"C:\repo\.git",
                r"C:\repo\.husky\pre-commit",
                r"C:\repo\custom-hooks\pre-commit",
                r"C:\profile\worktrees\wt1\.husky\pre-commit",
                r"C:\profile\worktrees\wt1\.git\config",
                ".git/hooks/pre-commit",
                ".husky/commit-msg",
                "custom-hooks/pre-commit",
            ] {
                for action in [write_action(path), delete_action(path)] {
                    let decision = crate::decision::evaluate(&action, &rules);
                    assert!(is_hook_path_deny(&decision), "{path}: {decision:?}");
                }
            }
            for path in [
                r"C:\repo\src\app.ts",
                r"C:\repo\.gitignore",
                r"C:\repo\.husky-extra\file",
                r"C:\repo\custom-hooks-notes\file",
            ] {
                let decision = crate::decision::evaluate(&write_action(path), &rules);
                assert!(
                    !is_hook_path_deny(&decision),
                    "must not be hook-path blocked: {path}: {decision:?}"
                );
            }
            let read_git_config = Action::ReadFile {
                path: crate::action::CanonicalPath::new(r"C:\repo\.git\config"),
                facts: protected_facts(),
            };
            let decision = crate::decision::evaluate(&read_git_config, &rules);
            assert!(!is_hook_path_deny(&decision), "reads must stay allowed");
        }
    }

    #[test]
    fn shell_redirection_and_mutating_commands_cannot_touch_protected_paths() {
        let rules = guarded_rules(GitGuard::HookFix);
        for command in [
            "echo hacked > .git/hooks/pre-commit",
            "echo hacked >> .husky/pre-commit",
            "rm -f .git/hooks/pre-commit",
            "Remove-Item -Force .husky/pre-commit",
            "Set-Content -Path custom-hooks/pre-commit -Value hacked",
            "tee custom-hooks/pre-commit < payload",
            "sed -i s/a/b/ .git/config",
            "bash -c 'echo x > .git/hooks/pre-commit'",
        ] {
            let decision = crate::decision::evaluate(&run_action(command), &rules);
            assert!(is_hook_path_deny(&decision), "{command}: {decision:?}");
        }
        for command in [
            "cat .git/config",
            "git status",
            "git diff -- .husky/pre-commit",
            "echo hello > src/out.txt",
        ] {
            let decision = crate::decision::evaluate(&run_action(command), &rules);
            assert!(!is_hook_path_deny(&decision), "{command}: {decision:?}");
        }
    }

    #[test]
    fn company_worker_reuses_hook_fix_rules_with_company_wording() {
        for command in [
            "git commit -m x",
            "git push",
            "git reset --hard",
            "git checkout .",
            "git config core.hooksPath x",
            "HUSKY=0 git commit -m x",
            "git commit --no-verify -m x",
        ] {
            for guard in [GitGuard::HookFix, GitGuard::CompanyWorker] {
                assert!(
                    git_guard_violation(command, Shell::Bash, guard).is_some(),
                    "{guard:?}: {command}"
                );
            }
        }
        for command in ["git add a.txt", "git status", "git diff --cached"] {
            assert!(
                git_guard_violation(command, Shell::Bash, GitGuard::CompanyWorker).is_none(),
                "{command}"
            );
        }
        let company = git_guard_violation("git push", Shell::Bash, GitGuard::CompanyWorker)
            .expect("company worker git push denied");
        assert!(company.contains("Worker công ty"), "{company}");
        assert!(!company.contains("Phiên sửa hook"), "{company}");
        let hook = git_guard_violation("git push", Shell::Bash, GitGuard::HookFix)
            .expect("hook fix git push denied");
        assert!(hook.contains("Phiên sửa hook"), "{hook}");
        // The protected path rules apply to CompanyWorker with its wording.
        let rules = guarded_rules(GitGuard::CompanyWorker);
        let decision = crate::decision::evaluate(&write_action(r"C:\repo\.git\config"), &rules);
        match decision {
            crate::decision::Decision::Deny { reason } => {
                assert!(reason.contains("Worker công ty"), "{reason}");
            }
            other => panic!("expected deny, got {other:?}"),
        }
    }
}
