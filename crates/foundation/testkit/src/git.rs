use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};

/// Windows `CREATE_NO_WINDOW`: Git must never flash a console or open a GUI.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Windowless, non-interactive Git command with test author identity.
pub fn command(cwd: &Path) -> Command {
    let mut command = Command::new("git");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
        .current_dir(cwd)
        .stdin(Stdio::null())
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PAGER", "cat")
        .env("GCM_INTERACTIVE", "never");
    command
}

/// Runs Git with windowless stdio and returns its raw output.
pub fn output(cwd: &Path, args: &[&str]) -> Output {
    command(cwd).args(args).output().expect("run git")
}

/// Runs Git, asserting success, with optional leading `-c` configuration args.
pub fn output_with_config(cwd: &Path, config: &[&str], args: &[&str]) -> Output {
    command(cwd)
        .args(config)
        .args(args)
        .output()
        .expect("run git")
}

fn assert_success(output: Output, label: &str) -> Output {
    assert!(
        output.status.success(),
        "{label} failed: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

/// Runs Git, asserts success and returns trimmed stdout.
pub fn stdout(cwd: &Path, args: &[&str]) -> String {
    let output = assert_success(output(cwd, args), &format!("git {args:?}"));
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// Runs Git with leading config args, asserts success and returns trimmed stdout.
pub fn stdout_with_config(cwd: &Path, config: &[&str], args: &[&str]) -> String {
    let output = assert_success(
        output_with_config(cwd, config, args),
        &format!("git {args:?}"),
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// Runs Git, asserting success and discarding stdout.
pub fn run(cwd: &Path, args: &[&str]) {
    assert_success(output(cwd, args), &format!("git {args:?}"));
}

/// Runs Git with leading config args, asserting success and discarding stdout.
pub fn run_with_config(cwd: &Path, config: &[&str], args: &[&str]) {
    assert_success(
        output_with_config(cwd, config, args),
        &format!("git {args:?}"),
    );
}

fn write_files(root: &Path, files: &[(&str, &str)]) {
    for (path, content) in files {
        let target = root.join(path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).expect("fixture dir");
        }
        fs::write(&target, content).expect("fixture file");
    }
}

/// Temp repo with `files`, a single `init` commit and the default branch.
pub fn git_repo(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("repo temp");
    write_files(dir.path(), files);
    run(dir.path(), &["init", "-q"]);
    run(dir.path(), &["add", "-A"]);
    run(dir.path(), &["commit", "-q", "-m", "init"]);
    dir
}

/// Temp repo with `files`, `init`, optional `git config` pairs, then the initial commit.
pub fn git_repo_with_config(files: &[(&str, &str)], config: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("repo temp");
    write_files(dir.path(), files);
    run(dir.path(), &["init", "-q"]);
    for (key, value) in config {
        run(dir.path(), &["config", key, value]);
    }
    run(dir.path(), &["add", "-A"]);
    run(dir.path(), &["commit", "-q", "-m", "init"]);
    dir
}

/// Temp repo whose branch is explicitly named `main` (and identity configured locally).
pub fn git_repo_on_main(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("repo temp");
    write_files(dir.path(), files);
    run(dir.path(), &["init", "--quiet"]);
    run(dir.path(), &["config", "user.name", "Test"]);
    run(dir.path(), &["config", "user.email", "test@example.com"]);
    run(dir.path(), &["branch", "-M", "main"]);
    run(dir.path(), &["add", "."]);
    run(dir.path(), &["commit", "--quiet", "-m", "init"]);
    dir
}
