//! Fixtures of the worktree tests.

use std::path::Path;

pub fn git_ok(repo: &Path, args: &[&str]) -> String {
    windagent_testkit::git::stdout(repo, args)
}

#[cfg(windows)]
pub fn write_file(root: &Path, relative: &str, content: &str) {
    let target = root.join(relative);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).expect("create parent");
    }
    std::fs::write(target, content).expect("write fixture");
}

#[cfg(windows)]
pub fn init_repo(root: &Path, files: &[(&str, &str)]) {
    for (relative, content) in files {
        write_file(root, relative, content);
    }
    git_ok(root, &["init", "--quiet", "-b", "main"]);
    git_ok(root, &["add", "."]);
    git_ok(root, &["commit", "--quiet", "-m", "init"]);
}
