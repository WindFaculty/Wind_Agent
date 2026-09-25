//! Shared helpers for the `tests/architecture` suites (P01 guardrails).
//!
//! The six suites live at the repository root (`tests/architecture/*.rs`) as
//! required by the target architecture, and are registered as integration-test
//! targets of this dev-only crate so `cargo test --workspace` runs them.
//!
//! Helpers only inspect the repository layout: workspace root discovery,
//! workspace member enumeration, production source discovery, the single
//! line-counting method used by the file-size policy, and comment stripping
//! for source-pattern scans.

use std::fs;
use std::path::{Path, PathBuf};

/// Repository root (`wind-agent`), found by walking up to the workspace manifest.
///
/// Ancestor-walking instead of a fixed parent count, so relocating this crate
/// does not silently resolve the wrong directory.
pub fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .find(|dir| {
            fs::read_to_string(dir.join("Cargo.toml"))
                .map(|text| text.contains("[workspace]"))
                .unwrap_or(false)
        })
        .expect("crate lives inside the workspace")
        .to_path_buf()
}

/// Workspace member directories declared in the root `Cargo.toml`.
pub fn workspace_members() -> Vec<PathBuf> {
    let manifest = workspace_root().join("Cargo.toml");
    let text = fs::read_to_string(&manifest).expect("read workspace Cargo.toml");
    let mut members = Vec::new();
    let mut in_members = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with("members") && line.contains('[') {
            in_members = true;
            continue;
        }
        if in_members {
            if line.starts_with(']') {
                break;
            }
            if let Some(start) = line.find('"') {
                if let Some(end) = line[start + 1..].find('"') {
                    members.push(workspace_root().join(&line[start + 1..start + 1 + end]));
                }
            }
        }
    }
    assert!(!members.is_empty(), "no [workspace].members found");
    members
}

/// Production Rust sources: `*/src/**/*.rs` of every workspace member.
///
/// Tests, benches and fixtures under `*/tests/` are intentionally excluded:
/// the policies apply to shipped code.
pub fn production_rs_files() -> Vec<PathBuf> {
    let mut files = Vec::new();
    for member in workspace_members() {
        collect_rs_files(&member.join("src"), &mut files);
    }
    files.sort();
    files
}

/// The single line-counting method for the file-size policy: Rust `str::lines()`.
pub fn count_lines(path: &Path) -> usize {
    fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
        .lines()
        .count()
}

/// Repository-relative path with forward slashes (`crates/wind-x/src/lib.rs`).
pub fn repo_relative(path: &Path) -> String {
    let root = workspace_root();
    let relative = path.strip_prefix(&root).unwrap_or(path);
    relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// Owning workspace crate for a production file, resolved from the member
/// directory declared in the root `Cargo.toml` (`crates/wind-x`, `apps/cli`,
/// `core/kernel/wind-kernel`, ...).
pub fn owning_crate(path: &Path) -> String {
    let mut best: Option<(usize, PathBuf)> = None;
    for member in workspace_members() {
        if !path.starts_with(&member) {
            continue;
        }
        let depth = member.components().count();
        if best
            .as_ref()
            .is_none_or(|(best_depth, _)| depth > *best_depth)
        {
            best = Some((depth, member));
        }
    }
    let member = best
        .unwrap_or_else(|| panic!("{} is not inside a workspace member", path.display()))
        .1;
    member_package_name(&member)
}

fn member_package_name(member: &Path) -> String {
    let manifest = member.join("Cargo.toml");
    let text = fs::read_to_string(&manifest)
        .unwrap_or_else(|error| panic!("read {}: {error}", manifest.display()));
    let mut in_package = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_package = line == "[package]";
            continue;
        }
        if !in_package {
            continue;
        }
        if let Some(value) = line.strip_prefix("name") {
            let name = value
                .trim_start()
                .trim_start_matches('=')
                .trim()
                .trim_matches('"');
            if !name.is_empty() {
                return name.to_string();
            }
        }
    }
    panic!("no [package].name in {}", manifest.display())
}

/// Strip `//`-style line comments (`//`, `///`, `//!`) so scans never match
/// documentation. Best effort: block comments and string literals are kept.
pub fn strip_comments(text: &str) -> String {
    text.lines()
        .map(|line| line.split("//").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The `architecture-debt.toml` allowlist shared by every suite.
pub fn debt_file_path() -> PathBuf {
    workspace_root().join("architecture-debt.toml")
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}
