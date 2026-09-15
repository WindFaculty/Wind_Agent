//! P32 — release packaging (`wind_agent_v4.md`, PHASE 15).
//!
//! The MVP distribution is a ZIP + PowerShell installer rather than an MSI:
//! `scripts/package.ps1` builds `dist/wind-windows-x64.zip` (containing
//! `wind.exe`), copies `install.ps1`/`uninstall.ps1` next to it and writes a
//! `SHA256SUMS` manifest. A user extracts the package and runs `.\install.ps1`.
//!
//! These tests exercise the real packaging script against the binary Cargo just
//! compiled, then verify the archive is complete, the checksum manifest is
//! correct and the packaged executable reports the release version.

use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Repository root, derived from the CLI crate manifest directory.
fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("apps/cli lives two levels below the repository root")
        .to_path_buf()
}

fn script() -> PathBuf {
    repo_root().join("scripts").join("package.ps1")
}

/// Run the packaging script into `out_dir`, packaging the freshly built CLI.
///
/// `-Binary` points at the binary Cargo compiled for this test run so the test
/// does not depend on a pre-existing `target/release/wind.exe`; the packaging
/// path itself is identical.
fn package_into(out_dir: &Path) -> Output {
    Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(script())
        .args(["-OutDir"])
        .arg(out_dir)
        .args(["-Binary", env!("CARGO_BIN_EXE_wind")])
        .arg("-SkipBuild")
        .current_dir(repo_root())
        .output()
        .expect("run scripts/package.ps1")
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "package.ps1 failed (exit {:?})\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn sha256_hex(path: &Path) -> String {
    let bytes = fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    format!("{:x}", Sha256::digest(&bytes))
}

/// Extract the digest recorded for `name` from a `sha256sum`-style manifest.
fn digest_from_sums(sums: &str, name: &str) -> String {
    for line in sums.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() == 2 && fields[1] == name {
            return fields[0].to_string();
        }
    }
    panic!("no digest for {name} in SHA256SUMS:\n{sums}");
}

/// PHASE 15: the packaging script emits the full distribution set.
#[test]
fn package_produces_release_artifacts() {
    let out = tempfile::tempdir().unwrap();
    assert_success(&package_into(out.path()));

    for name in [
        "wind-windows-x64.zip",
        "wind.exe",
        "install.ps1",
        "uninstall.ps1",
        "SHA256SUMS",
    ] {
        let path = out.path().join(name);
        assert!(
            path.is_file(),
            "missing packaged artifact: {}",
            path.display()
        );
    }
}

/// PHASE 15: `SHA256SUMS` records the real digests of the archive and binary.
#[test]
fn checksum_manifest_matches_artifacts() {
    let out = tempfile::tempdir().unwrap();
    assert_success(&package_into(out.path()));

    let sums = fs::read_to_string(out.path().join("SHA256SUMS")).expect("SHA256SUMS");
    let zip = out.path().join("wind-windows-x64.zip");
    let exe = out.path().join("wind.exe");

    assert_eq!(
        digest_from_sums(&sums, "wind-windows-x64.zip"),
        sha256_hex(&zip),
        "zip digest mismatch:\n{sums}"
    );
    assert_eq!(
        digest_from_sums(&sums, "wind.exe"),
        sha256_hex(&exe),
        "exe digest mismatch:\n{sums}"
    );
}

/// PHASE 15: the archive is self-contained and the packed binary runs.
#[test]
fn archive_unpacks_and_reports_release_version() {
    let out = tempfile::tempdir().unwrap();
    assert_success(&package_into(out.path()));

    let extract = tempfile::tempdir().unwrap();
    let zip = out.path().join("wind-windows-x64.zip");
    let expanded = Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command"])
        .arg(format!(
            "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
            zip.display(),
            extract.path().display()
        ))
        .output()
        .expect("expand archive");
    assert!(
        expanded.status.success(),
        "Expand-Archive failed: {}",
        String::from_utf8_lossy(&expanded.stderr)
    );

    let unpacked = extract.path().join("wind.exe");
    assert!(unpacked.is_file(), "wind.exe must sit at the ZIP root");

    let output = Command::new(&unpacked)
        .arg("--version")
        .output()
        .expect("run unpacked wind.exe");
    assert!(output.status.success(), "wind --version failed");
    let version = String::from_utf8_lossy(&output.stdout);
    assert!(
        version.contains("0.1.0"),
        "packaged binary must report the release version: {version}"
    );
}
