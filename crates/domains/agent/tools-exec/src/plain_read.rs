//! Checks on disk before a read-only Git Bash command may run without asking.
//!
//! The policy crate judges the text of a command. Git Bash runs outside the
//! restricted sandbox, so two things the text cannot show are checked here: a
//! path that is really a link to somewhere else, a repository whose
//! configuration makes Git start another program, and a change that prints the
//! content of a file with keys in it.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use windagent_policy_api::prints_changes;

/// Environment for read-only commands: Git starts no file monitor, takes no
/// optional lock (so runs no index hook) and does not enter submodules.
pub(super) const GIT_ENV: &[(&str, &str)] = &[
    ("GIT_OPTIONAL_LOCKS", "0"),
    ("GIT_NO_LAZY_FETCH", "1"),
    ("GIT_CONFIG_COUNT", "3"),
    ("GIT_CONFIG_KEY_0", "core.fsmonitor"),
    ("GIT_CONFIG_VALUE_0", "false"),
    ("GIT_CONFIG_KEY_1", "safe.bareRepository"),
    ("GIT_CONFIG_VALUE_1", "explicit"),
    ("GIT_CONFIG_KEY_2", "diff.ignoreSubmodules"),
    ("GIT_CONFIG_VALUE_2", "all"),
];

/// Keys in a repository's own configuration that make Git run a program, fetch
/// missing objects or read another directory.
const UNSAFE_KEYS: &[&str] = &[
    "fsmonitor",
    "external",
    "textconv",
    "command",
    "clean",
    "smudge",
    "process",
    "program",
    "worktree",
    "promisor",
    "partialclone",
];

/// `statements` are the words of each simple command.
pub(super) fn verify(statements: &[Vec<String>], cwd: &Path, root: &Path) -> bool {
    let Ok(real_root) = root.canonicalize() else {
        return false;
    };
    statements.iter().all(|words| {
        words.iter().skip(1).all(|word| {
            let path = cwd.join(word);
            match path.canonicalize() {
                Ok(real) => {
                    real.starts_with(&real_root) && !windagent_workspace_api::is_secret_file(&real)
                }
                // Not a file (an option, a pattern, a commit); a dangling link asks.
                Err(_) => path.symlink_metadata().is_err(),
            }
        }) && (words.first().is_none_or(|name| name != "git")
            || (git_only_reads(cwd, &real_root) && shows_no_keys(words, cwd)))
    })
}

/// `git show` and `git diff` print whole files that the command does not name,
/// so Git is asked for the names first. What cannot be told asks the user.
fn shows_no_keys(words: &[String], cwd: &Path) -> bool {
    let Some(command) = words
        .get(1)
        .filter(|name| *name == "show" || *name == "diff")
    else {
        return true;
    };
    let args = &words[2..];
    let split = args.iter().position(|arg| arg == "--");
    let before = &args[..split.unwrap_or(args.len())];
    let mut revisions: Vec<&String> = before.iter().filter(|arg| !arg.starts_with('-')).collect();
    if split.is_none() {
        // Without `--` Git reads a word as a path only when it is one.
        revisions.retain(|word| cwd.join(word).symlink_metadata().is_err());
    }
    let listed = if command == "show" {
        // A blob would print one file without its name; only a commit will do.
        let revision = match revisions.as_slice() {
            [] => "HEAD",
            [one] => one.as_str(),
            _ => return false,
        };
        let Some(commit) = resolve(cwd, revision, "commit") else {
            return false;
        };
        if only_summary(before) {
            return true;
        }
        git(
            cwd,
            &["diff-tree", "--root", "-r", "-m", "--no-commit-id"],
            &[commit],
        )
    } else {
        let ends = revisions.iter().flat_map(|range| range.split(".."));
        for end in ends {
            let end = end.trim_start_matches('.');
            if !end.is_empty() && resolve(cwd, end, "tree").is_none() {
                return false;
            }
        }
        if only_summary(before) {
            return true;
        }
        let kept: Vec<String> = args
            .iter()
            .enumerate()
            .filter(|(at, arg)| {
                split.is_some_and(|split| *at >= split)
                    || !arg.starts_with('-')
                    || matches!(arg.as_str(), "--cached" | "--staged")
            })
            .map(|(_, arg)| arg.clone())
            .collect();
        git(cwd, &["diff", "--no-relative"], &kept)
    };
    listed.is_some_and(|names| {
        names
            .split('\0')
            .all(|name| !windagent_workspace_api::is_secret_file(Path::new(name)))
    })
}

/// Names and numbers only, no lines of any file.
fn only_summary(options: &[String]) -> bool {
    !options.iter().any(|option| prints_changes(option))
        && options.iter().any(|option| {
            matches!(
                option.split('=').next().unwrap_or(""),
                "--stat"
                    | "--numstat"
                    | "--shortstat"
                    | "--summary"
                    | "--name-only"
                    | "--name-status"
                    | "--raw"
                    | "--no-patch"
                    | "-s"
            )
        })
}

/// The object a revision names when it is of this kind; a range is not one.
fn resolve(cwd: &Path, revision: &str, kind: &str) -> Option<String> {
    if revision.starts_with(['^', '-']) {
        return None;
    }
    let wanted = format!("{revision}^{{{kind}}}");
    let id = run_git(
        cwd,
        &["rev-parse", "--verify", "--quiet", "--end-of-options"],
        &[wanted],
    )?;
    let id = id.trim();
    (!id.is_empty() && id.bytes().all(|byte| byte.is_ascii_hexdigit())).then(|| id.to_owned())
}

/// Names of changed files. A renamed file counts under both names.
fn git(cwd: &Path, command: &[&str], args: &[String]) -> Option<String> {
    let command: Vec<&str> = command
        .iter()
        .copied()
        .chain(["--name-only", "--no-renames", "--no-ext-diff", "-z"])
        .collect();
    run_git(cwd, &command, args)
}

fn run_git(cwd: &Path, command: &[&str], args: &[String]) -> Option<String> {
    let mut process = Command::new("git");
    process
        .args(command)
        .args(args)
        .current_dir(cwd)
        .envs(GIT_ENV.iter().copied())
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut process, 0x0800_0000);
    let output = process.output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The repository Git would use from `cwd` is the project's own and starts no
/// program.
fn git_only_reads(cwd: &Path, real_root: &Path) -> bool {
    let Ok(mut dir) = cwd.canonicalize() else {
        return false;
    };
    loop {
        if !dir.starts_with(real_root) || dir.join("HEAD").exists() {
            return false;
        }
        let git = dir.join(".git");
        if git.symlink_metadata().is_ok() {
            return !dir.join(".gitmodules").exists()
                && config_files(&dir, &git)
                    .is_some_and(|files| files.iter().all(|file| plain_config(file)));
        }
        if !dir.pop() {
            return false;
        }
    }
}

fn config_files(dir: &Path, git: &Path) -> Option<Vec<PathBuf>> {
    let git_dir = if git.is_file() {
        let text = std::fs::read_to_string(git).ok()?;
        dir.join(text.trim().strip_prefix("gitdir:")?.trim())
    } else {
        git.to_path_buf()
    };
    let common = match std::fs::read_to_string(git_dir.join("commondir")) {
        Ok(text) => git_dir.join(text.trim()),
        Err(_) => git_dir.clone(),
    };
    Some(vec![common.join("config"), git_dir.join("config.worktree")])
}

/// Looks at section and key names only; a missing file sets nothing.
fn plain_config(file: &Path) -> bool {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text.to_ascii_lowercase(),
        Err(error) => return error.kind() == std::io::ErrorKind::NotFound,
    };
    text.trim_start_matches('\u{feff}').lines().all(|line| {
        let line = line.trim();
        // `[section "name"] key = value` may share one line.
        !line.trim_start_matches(['[', ' ']).starts_with("include")
            && line.split(']').all(|part| {
                let key = part.split('=').next().unwrap_or("").trim();
                !UNSAFE_KEYS.contains(&key)
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<Vec<String>> {
        vec![line.split(' ').map(str::to_owned).collect()]
    }

    fn repo(config: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("temp");
        std::fs::create_dir_all(dir.path().join(".git")).expect("git dir");
        std::fs::write(dir.path().join(".git/config"), config).expect("config");
        std::fs::create_dir_all(dir.path().join("sub")).expect("sub");
        dir
    }

    #[test]
    fn a_plain_repository_may_be_read() {
        let dir = repo(concat!(
            "[core]\n\tbare = false\n[remote \"origin\"]\n\turl = x\n",
            "[extensions]\n\tworktreeConfig = true\n",
            "[branch \"feat/external\"]\n\tremote = process\n",
        ));
        let root = dir.path();
        assert!(verify(&words("git status --short"), root, root));
        assert!(verify(&words("git log"), &root.join("sub"), root));
    }

    #[test]
    fn git_asks_when_the_repository_can_start_a_program() {
        for config in [
            "[core]\n\tfsmonitor = calc.exe\n",
            "[core] FSMonitor = calc.exe\n",
            "[core] fsmonitor = [calc.exe]\n",
            "[diff]\n\texternal = x\n",
            "[diff \"a\"]\n\ttextconv = x\n",
            "[diff \"a\"]\n\tcommand = x\n",
            "[filter \"a\"]\n\tclean = x\n",
            "[include]\n\tpath = ../evil\n",
            "[gpg]\n\tprogram = x\n",
            "[remote \"a\"]\n\tpromisor = true\n",
            "[core]\n\tworktree = ../x\n",
            "[core]\n\tfsmonitor\n",
        ] {
            let dir = repo(config);
            assert!(
                !verify(&words("git status"), dir.path(), dir.path()),
                "{config}"
            );
        }
    }

    #[test]
    fn git_asks_for_nested_bare_missing_or_submodule_repositories() {
        let dir = repo("");
        let root = dir.path();
        let nested = root.join("sub/.git");
        std::fs::create_dir_all(&nested).expect("nested");
        std::fs::write(nested.join("config"), "[core]\nfsmonitor=x\n").expect("config");
        assert!(!verify(&words("git status"), &root.join("sub"), root));

        let bare = root.join("bare");
        std::fs::create_dir_all(&bare).expect("bare");
        std::fs::write(bare.join("HEAD"), "ref: refs/heads/main\n").expect("head");
        assert!(!verify(&words("git status"), &bare, root));

        std::fs::write(root.join(".gitmodules"), "").expect("modules");
        assert!(!verify(&words("git status"), root, root));

        let empty = tempfile::tempdir().expect("temp");
        assert!(!verify(&words("git status"), empty.path(), empty.path()));
    }

    #[test]
    fn a_linked_worktree_reads_the_configuration_of_its_repository() {
        let main = repo("[core]\n\tfsmonitor = x\n");
        let admin = main.path().join(".git/worktrees/w");
        std::fs::create_dir_all(&admin).expect("admin");
        std::fs::write(admin.join("commondir"), "../..\n").expect("commondir");
        let tree = tempfile::tempdir().expect("temp");
        let pointer = format!("gitdir: {}\n", admin.display());
        std::fs::write(tree.path().join(".git"), pointer).expect("pointer");
        assert!(!verify(&words("git status"), tree.path(), tree.path()));
        std::fs::write(main.path().join(".git/config"), "[core]\n").expect("config");
        assert!(verify(&words("git status"), tree.path(), tree.path()));
    }

    #[test]
    fn files_must_be_inside_the_project_and_not_hold_keys() {
        let dir = repo("");
        let root = dir.path();
        std::fs::write(root.join("a.txt"), "a").expect("file");
        std::fs::write(root.join("id_rsa"), "k").expect("key");
        assert!(verify(&words("cat a.txt"), root, root));
        assert!(!verify(&words("cat id_rsa"), root, root));
        #[cfg(windows)]
        {
            let outside = tempfile::tempdir().expect("temp");
            std::fs::write(outside.path().join("b.txt"), "b").expect("file");
            let status = std::os::windows::process::CommandExt::creation_flags(
                &mut std::process::Command::new("cmd"),
                0x0800_0000,
            )
            .args(["/c", "mklink", "/J"])
            .arg(root.join("link"))
            .arg(outside.path())
            .stdout(std::process::Stdio::null())
            .status()
            .expect("mklink");
            assert!(status.success());
            assert!(!verify(&words("cat link/b.txt"), root, root));
            assert!(!verify(&words("ls link"), root, root));
        }
    }

    fn run(root: &Path, args: &[&str]) -> String {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        run_git(
            root,
            &["-c", "user.name=t", "-c", "user.email=t@example.invalid"],
            &args,
        )
        .unwrap_or_else(|| panic!("git {args:?}"))
        .trim()
        .to_owned()
    }

    /// Three commits: `a.txt`; `.env` added; `a.txt` changed.
    fn history() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("temp");
        let root = dir.path();
        run(root, &["init", "-q", "-b", "main"]);
        for (file, text) in [("a.txt", "1\n"), (".env", "KEY=x\n"), ("a.txt", "2\n")] {
            std::fs::write(root.join(file), text).expect("file");
            run(root, &["add", "-A", "-f"]);
            run(root, &["commit", "-q", "-m", file]);
        }
        dir
    }

    #[test]
    fn git_asks_before_it_prints_a_file_with_keys() {
        let dir = history();
        let root = dir.path();
        let free = |line: &str| verify(&words(line), root, root);
        for line in [
            "git show",
            "git show HEAD",
            "git show HEAD -- a.txt",
            "git show a.txt",
            "git show HEAD~2",
            "git show --stat HEAD~1",
            "git diff",
            "git diff HEAD~1 HEAD",
            "git diff HEAD~1..HEAD",
            "git diff HEAD~1...",
            "git diff HEAD~2 HEAD -- a.txt",
            "git diff --name-only HEAD~2",
            "git log --stat",
        ] {
            assert!(free(line), "{line}");
        }
        let blob = run(root, &["rev-parse", "HEAD:.env"]);
        let blob_show = format!("git show {blob}");
        let blob_stat = format!("git show --stat {blob}");
        let blob_diff = format!("git diff {blob} HEAD:a.txt");
        for line in [
            "git show HEAD~1",
            "git show --stat -p HEAD~1",
            "git show HEAD~2..HEAD",
            "git show HEAD HEAD~1",
            "git show ^HEAD",
            "git show HEAD^@",
            "git show nothing",
            "git diff HEAD~2 HEAD",
            "git diff HEAD~2",
            "git diff HEAD~2..",
            "git diff 4b825dc642cb6eb9a060e54bf8d69288fbee4904 HEAD",
            "git diff --stat -U1 HEAD~2",
            "git diff HEAD~2 -- .",
            &blob_show,
            &blob_stat,
            &blob_diff,
        ] {
            assert!(!free(line), "{line}");
        }
    }

    #[test]
    fn git_asks_when_a_key_file_was_just_edited_staged_or_renamed() {
        let dir = history();
        let root = dir.path();
        let free = |line: &str| verify(&words(line), root, root);
        std::fs::write(root.join(".env"), "KEY=y\n").expect("file");
        assert!(!free("git diff"));
        assert!(!free("git diff HEAD"));
        assert!(free("git diff --cached"));
        assert!(free("git diff --stat"));
        assert!(free("git diff -- a.txt"));
        run(root, &["add", "-A"]);
        assert!(free("git diff"));
        assert!(!free("git diff --cached"));
        assert!(!free("git diff --staged -w"));
        run(root, &["mv", ".env", "plain.txt"]);
        run(root, &["commit", "-q", "-m", "rename"]);
        assert!(!free("git show"));
        assert!(!free("git diff HEAD~1"));
    }

    #[test]
    fn git_asks_for_a_merge_that_brings_in_a_key_file() {
        let dir = history();
        let root = dir.path();
        run(root, &["checkout", "-q", "-b", "side", "HEAD~2"]);
        std::fs::write(root.join("b.txt"), "b\n").expect("file");
        run(root, &["add", "-A"]);
        run(root, &["commit", "-q", "-m", "side"]);
        run(root, &["merge", "-q", "--no-edit", "main"]);
        assert!(!verify(&words("git show"), root, root));
    }
}
