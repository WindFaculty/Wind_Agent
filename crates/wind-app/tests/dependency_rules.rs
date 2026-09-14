//! P12 bridge guard: `wind-app` is compatibility-only.
//!
//! The composition root moved to `runtime/wind-runtime`; this crate must stay a
//! pure explicit re-export surface until P13 deletes it.

use std::fs;
use std::path::{Path, PathBuf};

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read_dir") {
        let entry = entry.expect("entry");
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn bridge_depends_only_on_the_runtime() {
    let manifest = fs::read_to_string(manifest_dir().join("Cargo.toml")).unwrap();
    let mut in_dependencies = false;
    for line in manifest.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_dependencies = line == "[dependencies]";
            continue;
        }
        if !in_dependencies || line.is_empty() || line.starts_with('#') {
            continue;
        }
        let name = line.split('.').next().unwrap_or_default().trim();
        assert_eq!(
            name, "wind-runtime",
            "wind-app must only depend on wind-runtime, found {name:?}"
        );
    }
}

#[test]
fn bridge_has_no_glob_reexports_or_logic() {
    let src = manifest_dir().join("src");
    let mut files = Vec::new();
    collect_rs_files(&src, &mut files);
    let mut violations = Vec::new();
    for file in files {
        let text = fs::read_to_string(&file).unwrap();
        for (index, line) in text.lines().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            if code.contains("pub use wind_") && code.contains("::*") {
                violations.push(format!("{}:{} glob re-export", file.display(), index + 1));
            }
            if code.contains("impl ") {
                violations.push(format!(
                    "{}:{} implementation lives in the bridge",
                    file.display(),
                    index + 1
                ));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "wind-app must stay compatibility-only: {violations:#?}"
    );
}
