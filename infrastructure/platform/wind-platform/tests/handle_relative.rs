//! P09 — filesystem mechanics evidence on Windows: component validation,
//! handle-relative round trip and the validate-then-replace (TOCTOU) race.

use std::path::Path;
use std::process::Command;

use wind_platform::filesystem::{
    read_relative, split_relative, write_atomic, write_atomic_relative, FileOperationError,
};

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

#[test]
fn relative_components_reject_traversal_and_devices() {
    assert!(split_relative("a/b.txt").is_ok());
    assert!(matches!(
        split_relative("../a"),
        Err(FileOperationError::ParentTraversal(_))
    ));
    assert!(matches!(
        split_relative("a/../b"),
        Err(FileOperationError::ParentTraversal(_))
    ));
    assert!(matches!(
        split_relative("C:/a"),
        Err(FileOperationError::DevicePath(_))
    ));
    assert!(matches!(
        split_relative("a\\b"),
        Err(FileOperationError::DevicePath(_))
    ));
    assert!(split_relative("").is_err());
}

#[test]
fn handle_relative_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    assert!(read_relative(dir.path(), "src/new.txt").unwrap().is_none());
    write_atomic_relative(dir.path(), "src/new.txt", b"hello").unwrap();
    assert_eq!(
        read_relative(dir.path(), "src/new.txt").unwrap().unwrap(),
        b"hello".to_vec()
    );
    write_atomic_relative(dir.path(), "src/new.txt", b"replaced").unwrap();
    assert_eq!(
        read_relative(dir.path(), "src/new.txt").unwrap().unwrap(),
        b"replaced".to_vec()
    );
}

#[test]
fn atomic_write_replaces_content() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("out.txt");
    write_atomic(&target, b"first").unwrap();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "first");
    write_atomic(&target, b"second").unwrap();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "second");
}

#[cfg(windows)]
#[test]
fn handle_relative_write_refuses_a_junction_swapped_after_validation() {
    let workspace = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let dir = workspace.path().join("safe");
    std::fs::create_dir_all(&dir).unwrap();

    // The path was validated, then the directory is replaced with a junction
    // before the write executes. Handle-relative resolution must observe the
    // reparse point and refuse instead of following it.
    std::fs::remove_dir_all(&dir).unwrap();
    if !make_junction(&dir, outside.path()) {
        eprintln!("SKIP: junction creation unavailable");
        return;
    }
    let error = write_atomic_relative(workspace.path(), "safe/new.txt", b"x").unwrap_err();
    assert!(
        matches!(
            error,
            FileOperationError::OutsideScope(_) | FileOperationError::Io(_)
        ),
        "expected a safe failure, got {error:?}"
    );
    assert!(
        !outside.path().join("new.txt").exists(),
        "the write must never reach outside the workspace"
    );

    // Reads of a swapped final component are refused too.
    let read = read_relative(workspace.path(), "safe/new.txt");
    assert!(read.is_err() || read.unwrap().is_none());
}
