use std::path::PathBuf;
use std::process::Command;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_filetool")
}

fn workdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("filetool-visible-{}-{}", std::process::id(), name));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn converts_a_file() {
    let dir = workdir("convert");
    let input = dir.join("in.txt");
    let output = dir.join("out.txt");
    std::fs::write(&input, "hello\n").unwrap();
    let status = Command::new(bin())
        .args([
            "--input",
            input.to_str().unwrap(),
            "--output",
            output.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(std::fs::read_to_string(&output).unwrap(), "hello\n");
}

#[test]
fn upper_writes_uppercase_content() {
    let dir = workdir("upper");
    let input = dir.join("in.txt");
    let output = dir.join("out.txt");
    std::fs::write(&input, "abc").unwrap();
    let status = Command::new(bin())
        .args([
            "--input",
            input.to_str().unwrap(),
            "--output",
            output.to_str().unwrap(),
            "--upper",
        ])
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(std::fs::read_to_string(&output).unwrap(), "ABC");
}

#[test]
fn dry_run_does_not_write_and_prints_the_preview() {
    let dir = workdir("dry-run");
    let input = dir.join("in.txt");
    let output = dir.join("out.txt");
    std::fs::write(&input, "preview").unwrap();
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
    assert!(result.status.success(), "dry-run must succeed");
    assert!(!output.exists(), "dry-run must not create the output file");
    let stdout = String::from_utf8_lossy(&result.stdout);
    assert!(
        stdout.contains("WOULD WRITE") && stdout.contains("preview"),
        "stdout: {stdout}"
    );
}
