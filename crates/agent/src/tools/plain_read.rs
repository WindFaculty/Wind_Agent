//! Checks on disk before a read-only Git Bash command may run without asking.
//!
//! The policy crate judges the text of a command. Git Bash runs outside the
//! restricted sandbox, so two things the text cannot show are checked here: a
//! path that is really a link to somewhere else, and a repository whose
//! configuration makes Git start another program.

use std::path::{Path, PathBuf};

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
                    real.starts_with(&real_root) && !windagent_workspace::is_secret_file(&real)
                }
                // Not a file (an option, a pattern, a commit); a dangling link asks.
                Err(_) => path.symlink_metadata().is_err(),
            }
        }) && (words.first().is_none_or(|name| name != "git") || git_only_reads(cwd, &real_root))
    })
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
}
