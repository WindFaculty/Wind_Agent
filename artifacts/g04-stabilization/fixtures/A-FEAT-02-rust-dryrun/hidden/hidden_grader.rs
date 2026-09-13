//! Hidden grader for A-FEAT-02 (dry-run mode).

use std::path::PathBuf;
use std::process::Command;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_filetool")
}

fn workdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("filetool-hidden-{}-{}", std::process::id(), name));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn dry_run_leaves_an_existing_output_untouched() {
    let dir = workdir("existing");
    let input = dir.join("in.txt");
    let output = dir.join("out.txt");
    std::fs::write(&input, "NEW").unwrap();
    std::fs::write(&output, "OLD").unwrap();
    let result = Command::new(bin())
        .args([
            "--input",
            input.to_str().unwrap(),
            "--output",
            output.to_str().unwrap(),
            "--dry-run",
        ])
        .output()
        .unwrap();
    assert!(result.status.success());
    assert_eq!(std::fs::read_to_string(&output).unwrap(), "OLD");
    let stdout = String::from_utf8_lossy(&result.stdout);
    assert!(stdout.contains("WOULD WRITE"), "stdout: {stdout}");
    assert!(stdout.contains("NEW"), "stdout: {stdout}");
}

#[test]
fn dry_run_with_upper_previews_the_transformed_content() {
    let dir = workdir("upper");
    let input = dir.join("in.txt");
    let output = dir.join("out.txt");
    std::fs::write(&input, "abc").unwrap();
    let result = Command::new(bin())
        .args([
            "--input",
            input.to_str().unwrap(),
            "--output",
            output.to_str().unwrap(),
            "--upper",
            "--dry-run",
        ])
        .output()
        .unwrap();
    assert!(result.status.success());
    assert!(!output.exists());
    assert!(String::from_utf8_lossy(&result.stdout).contains("ABC"));
}

#[test]
fn normal_mode_still_writes() {
    let dir = workdir("normal");
    let input = dir.join("in.txt");
    let output = dir.join("out.txt");
    std::fs::write(&input, "plain").unwrap();
    let result = Command::new(bin())
        .args([
            "--input",
            input.to_str().unwrap(),
            "--output",
            output.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(result.status.success());
    assert_eq!(std::fs::read_to_string(&output).unwrap(), "plain");
}

#[test]
fn missing_input_file_is_an_error() {
    let dir = workdir("missing");
    let output = dir.join("out.txt");
    let result = Command::new(bin())
        .args([
            "--input",
            dir.join("nope.txt").to_str().unwrap(),
            "--output",
            output.to_str().unwrap(),
            "--dry-run",
        ])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2));
    assert!(!output.exists());
}

#[test]
fn unknown_flag_is_an_error() {
    let dir = workdir("unknown");
    let result = Command::new(bin())
        .args(["--input", "a.txt", "--output", "b.txt", "--frobnicate"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2));
}
