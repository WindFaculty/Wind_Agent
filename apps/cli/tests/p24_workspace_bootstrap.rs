//! P24 — runtime/workspace bootstrap (`wind_agent_v4.md`, PHASE 3).
//!
//! Verifies the product contract for starting `wind` in an arbitrary
//! repository: workspace discovery from a nested subdirectory up to the Git
//! root, explicit `--workspace` override, the eight-directory runtime layout
//! under `.wind/`, and isolation (nothing is written outside `.wind`).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;
mod support;

fn wind() -> Command {
    Command::new(env!("CARGO_BIN_EXE_wind"))
}

fn run(command: &mut Command) -> Output {
    command.output().expect("run wind binary")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

const VALID_CONFIG: &str = r#"
config_version = 1

[runtime]
runtime_root = ".wind"
shutdown_deadline_ms = 5000

[queue]
writer_queue_size = 1024
enqueue_timeout_ms = 250
"#;

/// A temporary repository with a `.git` marker, a config and a nested
/// `sub/deep/dir` directory to run from.
fn repo_with_nested_dir() -> (TempDir, PathBuf) {
    let repo = tempfile::tempdir().unwrap();
    fs::create_dir_all(repo.path().join(".git")).unwrap();
    fs::create_dir_all(repo.path().join("config")).unwrap();
    fs::write(repo.path().join("config/wind.toml"), VALID_CONFIG).unwrap();
    support::configured_workspace(repo.path());
    let nested = repo.path().join("sub").join("deep").join("dir");
    fs::create_dir_all(&nested).unwrap();
    (repo, nested)
}

/// Normalize a path exactly like the resolver (canonicalize + verbatim strip).
fn normalized(path: &Path) -> PathBuf {
    wind_cli::workspace::resolve_workspace_root(Some(path.to_path_buf()))
}

fn doctor_workspace(output: &Output) -> String {
    let value: serde_json::Value = serde_json::from_str(&stdout(output)).expect("doctor JSON");
    value["details"]["workspace"]
        .as_str()
        .expect("doctor workspace detail")
        .to_string()
}

fn top_level_entries(dir: &Path) -> BTreeSet<String> {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .collect()
}

#[test]
fn discovery_from_nested_subdirectory_finds_git_root() {
    let (repo, nested) = repo_with_nested_dir();

    // Pure resolver: walking up from the nested directory lands on the root.
    assert_eq!(
        wind_cli::workspace::discover_from(&nested),
        normalized(repo.path())
    );

    // End-to-end: `wind doctor` run from the nested directory reports the root.
    let output = run(wind().current_dir(&nested).args(["--json", "doctor"]));
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let reported = doctor_workspace(&output);
    let expected = normalized(repo.path()).display().to_string();
    assert!(
        reported.ends_with(&expected),
        "doctor must report the Git root {expected:?}, got {reported:?}"
    );
    assert!(
        !nested.join(".wind").exists(),
        "discovery must not create a runtime root in the nested directory"
    );
}

#[test]
fn explicit_workspace_overrides_discovery() {
    let (repo, nested) = repo_with_nested_dir();
    let other = tempfile::tempdir().unwrap();
    support::configured_workspace(other.path());

    // Resolver: the explicit path wins regardless of the process CWD.
    let resolved = wind_cli::workspace::resolve_workspace_root(Some(other.path().to_path_buf()));
    assert_eq!(resolved, normalized(other.path()));

    // End-to-end: running inside `repo` but passing `--workspace other` reports
    // the explicit workspace, not the discovered Git root.
    let output = run(wind().current_dir(&nested).args([
        "--json",
        "--workspace",
        other.path().to_str().unwrap(),
        "doctor",
    ]));
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let reported = doctor_workspace(&output);
    let expected = normalized(other.path()).display().to_string();
    assert!(
        reported.ends_with(&expected),
        "explicit --workspace must override discovery: got {reported:?}"
    );
    assert!(
        !nested.join(".wind").exists(),
        "override must not touch the discovered repository"
    );
    let _ = repo;
}

#[test]
fn runtime_root_creates_all_eight_directories() {
    let (repo, _nested) = repo_with_nested_dir();

    // Exercise discovery from the repository root: no `--workspace` is passed.
    let output = run(wind()
        .current_dir(repo.path())
        .args(["--json", "session", "create"]));
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));

    let runtime = repo.path().join(".wind");
    for name in [
        "state",
        "intelligence",
        "artifacts",
        "snapshots",
        "backups",
        "quarantine",
        "runtime",
        "tmp",
    ] {
        assert!(
            runtime.join(name).is_dir(),
            "runtime layout is missing .wind/{name}"
        );
    }
}

#[test]
fn bootstrap_is_isolated_to_the_wind_directory() {
    let (repo, nested) = repo_with_nested_dir();
    let before = top_level_entries(repo.path());

    // Run from a nested directory: discovery resolves to the repository root,
    // and every runtime artifact stays under <root>/.wind.
    let output = run(wind()
        .current_dir(&nested)
        .args(["--json", "session", "create"]));
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));

    let after = top_level_entries(repo.path());
    let created: Vec<String> = after.difference(&before).cloned().collect();
    assert_eq!(
        created,
        vec![".wind".to_string()],
        "only .wind may be created at the workspace root, got {created:?}"
    );
    assert!(
        !nested.join(".wind").exists(),
        "no runtime artifacts may be written outside the workspace root"
    );
}
