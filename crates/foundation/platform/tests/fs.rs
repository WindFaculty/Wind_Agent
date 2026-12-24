#![cfg(windows)]

mod common;

use std::{fs, os::windows::fs::OpenOptionsExt, process::Command};

use common::TempDir;
use windagent_platform::fs::{
    delete_file, final_path_display, is_device_name, is_reparse_point, move_file, replace_file,
};

#[test]
fn replace_move_and_delete_work() {
    let directory = TempDir::with_prefix("fs-happy");
    let target = directory.path().join("target.txt");
    let replacement = directory.path().join("replacement.txt");
    fs::write(&target, "old").unwrap();
    fs::write(&replacement, "new").unwrap();

    replace_file(&target, &replacement).unwrap();
    assert_eq!(fs::read_to_string(&target).unwrap(), "new");
    assert!(!replacement.exists());

    let moved = directory.path().join("moved.txt");
    move_file(&target, &moved, false).unwrap();
    assert_eq!(fs::read_to_string(&moved).unwrap(), "new");

    let overwritten = directory.path().join("overwritten.txt");
    fs::write(&overwritten, "stale").unwrap();
    move_file(&moved, &overwritten, true).unwrap();
    assert_eq!(fs::read_to_string(&overwritten).unwrap(), "new");

    delete_file(&overwritten).unwrap();
    assert!(!overwritten.exists());
}

#[test]
fn delete_file_reports_sharing_violation_32() {
    let directory = TempDir::with_prefix("fs-sharing");
    let path = directory.path().join("held.txt");
    fs::write(&path, "held").unwrap();
    // FILE_SHARE_READ | FILE_SHARE_WRITE, but deliberately not FILE_SHARE_DELETE.
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0x1 | 0x2)
        .open(&path)
        .unwrap();

    let error = delete_file(&path).expect_err("delete must fail while the file is held");
    assert_eq!(error.win32_code(), Some(32), "{error}");

    drop(held);
    delete_file(&path).unwrap();
}

#[test]
fn final_path_resolves_a_junction_to_its_target() {
    let directory = TempDir::with_prefix("fs-junction");
    let target = directory.path().join("target-dir");
    let link = directory.path().join("link-dir");
    fs::create_dir_all(&target).unwrap();

    let status = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(&link)
        .arg(&target)
        .status()
        .unwrap();
    assert!(status.success(), "mklink /J failed");
    assert!(is_reparse_point(&link));
    assert!(!is_reparse_point(&target));

    let resolved = final_path_display(&link).unwrap();
    let expected = final_path_display(&target).unwrap();
    assert_eq!(
        resolved.to_string_lossy().to_lowercase(),
        expected.to_string_lossy().to_lowercase()
    );

    fs::remove_dir(&link).unwrap();
}

#[test]
fn reserved_device_names_are_detected() {
    for name in ["CON", "nul", "COM1", "LPT9", "con.txt"] {
        assert!(is_device_name(name), "{name}");
    }
    for name in ["COM0", "COM10", "console", "null.txt"] {
        assert!(!is_device_name(name), "{name}");
    }
}
