//! G04-02 path authority evidence on Windows: traversal, absolute/UNC/device
//! paths, ADS, junction/reparse escapes, protected paths and the
//! validate-then-replace race.

use std::path::{Path, PathBuf};
use std::process::Command;

use wind_domain::{PrincipalId, Timestamp, WorkspaceId};
use wind_workspace::authority::{resolve_context, WorkspaceContextOptions};
use wind_workspace::path::{PathError, PathResolver};
use wind_workspace::ResolvedWorkspace;

fn canonical_string(path: &Path) -> String {
    std::fs::canonicalize(path).unwrap().display().to_string()
}

fn fixture(root: &Path) -> PathResolver<'static> {
    let context = Box::leak(Box::new(context(root)));
    PathResolver::new(context)
}

fn context(root: &Path) -> wind_workspace::ResolvedWorkspaceContext {
    let resolved = ResolvedWorkspace {
        workspace_id: WorkspaceId::new("wsp_path").unwrap(),
        principal_id: PrincipalId::new("prn_path").unwrap(),
        canonical_root: canonical_string(root),
        resolved_at: Timestamp::from_unix_seconds(0).unwrap(),
    };
    resolve_context(&resolved, WorkspaceContextOptions::default(), 1).unwrap()
}

fn make_junction(link: &Path, target: &Path) -> bool {
    Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(link)
        .arg(target)
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

fn workspace() -> (tempfile::TempDir, tempfile::TempDir) {
    let workspace = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("file.txt"), "inside").unwrap();
    std::fs::write(outside.path().join("secret.txt"), "outside").unwrap();
    (workspace, outside)
}

#[test]
fn workspace_relative_file_passes() {
    let (workspace, _outside) = workspace();
    let resolver = fixture(workspace.path());
    let resolved = resolver.resolve_read("file.txt").unwrap();
    assert!(resolved.exists);
    assert_eq!(resolved.relative, "file.txt");
    assert!(resolved
        .canonical
        .starts_with(std::fs::canonicalize(workspace.path()).unwrap()));
}

#[test]
fn traversal_and_absolute_inputs_are_denied() {
    let (workspace, _outside) = workspace();
    let resolver = fixture(workspace.path());
    assert!(matches!(
        resolver.resolve_read("../secret.txt"),
        Err(PathError::ParentTraversal(_))
    ));
    assert!(matches!(
        resolver.resolve_read("dir/../../secret.txt"),
        Err(PathError::ParentTraversal(_))
    ));
    assert!(matches!(
        resolver.resolve_read(r"C:\Users\public\outside.txt"),
        Err(PathError::AbsoluteOrRooted(_))
    ));
    assert!(matches!(
        resolver.resolve_read(r"C:relative.txt"),
        Err(PathError::AbsoluteOrRooted(_))
    ));
    assert!(matches!(
        resolver.resolve_read(r"\\server\share\file.txt"),
        Err(PathError::AbsoluteOrRooted(_))
    ));
    assert!(matches!(
        resolver.resolve_read(r"\\?\C:\Users\public\outside.txt"),
        Err(PathError::AbsoluteOrRooted(_))
    ));
    assert!(matches!(
        resolver.resolve_read(r"\rooted.txt"),
        Err(PathError::AbsoluteOrRooted(_))
    ));
    assert!(matches!(
        resolver.resolve_read("file.txt:secret"),
        Err(PathError::AlternateDataStream(_))
    ));
}

#[cfg(windows)]
#[test]
fn junction_to_outside_is_denied() {
    let (workspace, outside) = workspace();
    let link = workspace.path().join("link");
    if !make_junction(&link, outside.path()) {
        eprintln!("SKIP: junction creation unavailable");
        return;
    }
    let resolver = fixture(workspace.path());
    let error = resolver.resolve_read("link/secret.txt").unwrap_err();
    match error {
        PathError::OutsideScope(_) => {}
        other => panic!("expected OutsideScope, got {other:?}"),
    }
    // A write through the junction is denied before any filesystem change.
    let error = resolver.resolve_write("link/new.txt").unwrap_err();
    assert!(matches!(
        error,
        PathError::OutsideScope(_) | PathError::Io(_)
    ));
    assert!(!outside.path().join("new.txt").exists());
}

#[test]
fn protected_paths_are_denied_for_write() {
    let (workspace, _outside) = workspace();
    std::fs::create_dir_all(workspace.path().join(".wind")).unwrap();
    let resolver = fixture(workspace.path());
    assert!(matches!(
        resolver.resolve_write(".wind/db.sqlite"),
        Err(PathError::Protected(_))
    ));
    assert!(matches!(
        resolver.resolve_write(".wind/../file.txt"),
        Err(PathError::ParentTraversal(_))
    ));
    std::fs::create_dir_all(workspace.path().join("src")).unwrap();
    assert!(resolver.resolve_write("src/new.txt").is_ok());
}

#[test]
fn missing_file_is_not_found_for_read_and_allowed_for_write() {
    let (workspace, _outside) = workspace();
    let resolver = fixture(workspace.path());
    assert!(matches!(
        resolver.resolve_read("missing.txt"),
        Err(PathError::NotFound(_))
    ));
    let planned = resolver.resolve_write("missing.txt").unwrap();
    assert!(!planned.exists);
    assert_eq!(planned.relative, "missing.txt");
    let fresh_dir = workspace.path().join("src");
    std::fs::create_dir_all(&fresh_dir).unwrap();
    let nested = resolver.resolve_write("src/new.txt").unwrap();
    assert!(nested.canonical.ends_with("new.txt"));
    assert!(matches!(
        resolver.resolve_write("src/deep/new.txt"),
        Err(PathError::Io(_))
    ));
}

#[cfg(windows)]
#[test]
fn race_directory_replaced_by_junction_is_detected() {
    let (workspace, outside) = workspace();
    let dir = workspace.path().join("safe");
    std::fs::create_dir_all(&dir).unwrap();
    let resolver = fixture(workspace.path());
    let validated = resolver.resolve_write("safe/new.txt").unwrap();
    assert!(validated
        .canonical
        .starts_with(std::fs::canonicalize(workspace.path()).unwrap()));

    // Replace the validated directory with a junction pointing outside.
    std::fs::remove_dir_all(&dir).unwrap();
    if !make_junction(&dir, outside.path()) {
        eprintln!("SKIP: junction creation unavailable");
        return;
    }
    let error = resolver.revalidate(&validated).unwrap_err();
    assert!(
        !outside.path().join("new.txt").exists(),
        "no write may reach outside the workspace"
    );
    match error {
        PathError::OutsideScope(_) | PathError::PreconditionChanged(_) | PathError::Io(_) => {}
        other => panic!("expected safe failure, got {other:?}"),
    }
}

#[cfg(windows)]
#[test]
fn handle_relative_write_refuses_a_junction_swapped_after_validation() {
    let (workspace, outside) = workspace();
    let dir = workspace.path().join("safe");
    std::fs::create_dir_all(&dir).unwrap();
    let context = context(workspace.path());
    let validated = context.resolve_write("safe/new.txt").unwrap();

    // The path was validated, then the directory is replaced with a junction
    // before the write executes. Handle-relative resolution must observe the
    // reparse point and refuse instead of following it.
    std::fs::remove_dir_all(&dir).unwrap();
    if !make_junction(&dir, outside.path()) {
        eprintln!("SKIP: junction creation unavailable");
        return;
    }
    let error =
        wind_workspace::write_atomic_relative(&context.canonical_root, &validated.relative, b"x")
            .unwrap_err();
    assert!(
        matches!(error, PathError::OutsideScope(_) | PathError::Io(_)),
        "expected a safe failure, got {error:?}"
    );
    assert!(
        !outside.path().join("new.txt").exists(),
        "the write must never reach outside the workspace"
    );

    // Reads of a swapped final component are refused too.
    let read = wind_workspace::read_relative(&context.canonical_root, "safe/new.txt");
    assert!(read.is_err() || read.unwrap().is_none());
}

#[test]
fn atomic_write_replaces_and_hashes() {
    let (workspace, _outside) = workspace();
    let resolver = fixture(workspace.path());
    let target: PathBuf = workspace.path().join("out.txt");
    let resolved = resolver.resolve_write("out.txt").unwrap();
    wind_workspace::write_atomic(&resolved.canonical, b"first").unwrap();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "first");
    let hash = wind_workspace::hash_file(&target).unwrap().unwrap();
    wind_workspace::write_atomic(&resolved.canonical, b"second").unwrap();
    let new_hash = wind_workspace::hash_file(&target).unwrap().unwrap();
    assert_ne!(hash, new_hash);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "second");
}
