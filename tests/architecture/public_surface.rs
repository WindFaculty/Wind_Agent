//! P01 — public surface.
//!
//! Rules (target §30/§31):
//! 1. No cross-crate glob re-export (`pub use wind_x::*`): a compatibility
//!    bridge must re-export explicitly (P04/P13).
//! 2. No public re-export of hostile infrastructure namespaces
//!    (`pub use rusqlite::...`, `pub use reqwest::...`, ...).
//! 3. No externally visible `pub` declaration mentioning a hostile
//!    infrastructure type on the same line (best effort; the P13 snapshot is
//!    the full check). `pub(crate)`/`pub(super)` internals are not surface.
//!
//! Current leaks are frozen in `public_surface_debt`; at P01 the list is empty.

use std::collections::BTreeSet;
use std::fs;

use wind_architecture_tests::{debt_file_path, production_rs_files, repo_relative, strip_comments};
use wind_cli::deps::{DebtFile, PublicSurfaceDebt};

const HOSTILE_INFRA: &[&str] = &[
    "rusqlite",
    "sqlx",
    "reqwest",
    "tokio",
    "hyper",
    "axum",
    "ureq",
    "tauri",
    "windows_sys",
    "clap",
];

fn is_public_surface_line(line: &str) -> bool {
    if !line.contains("pub ") {
        return false;
    }
    !(line.contains("pub(crate)")
        || line.contains("pub(super)")
        || line.contains("pub(in ")
        || line.contains("pub(self)"))
}

struct ScanResult {
    found: BTreeSet<(String, String)>,
}

fn scan() -> ScanResult {
    let mut result = ScanResult {
        found: BTreeSet::new(),
    };
    for file in production_rs_files() {
        let relative = repo_relative(&file);
        let text = fs::read_to_string(&file).expect("read production source");
        let code = strip_comments(&text);
        for line in code.lines() {
            if line.contains("pub use wind_") && line.contains("::*") {
                result
                    .found
                    .insert((relative.clone(), "cross_crate_glob_reexport".to_string()));
            }
            for infra in HOSTILE_INFRA {
                let namespace = format!("{infra}::");
                if line.contains("pub use ") && line.contains(&namespace) {
                    result
                        .found
                        .insert((relative.clone(), format!("{infra}_reexport")));
                } else if is_public_surface_line(line) && line.contains(&namespace) {
                    result
                        .found
                        .insert((relative.clone(), format!("{infra}_public_signature")));
                }
            }
        }
    }
    result
}

fn allows(entry: &PublicSurfaceDebt, relative: &str, pattern: &str) -> bool {
    entry.path == relative
        && entry
            .pattern
            .as_deref()
            .is_none_or(|value| value == pattern)
}

#[test]
fn public_surface_has_no_new_leaks() {
    let debt = DebtFile::load(&debt_file_path()).expect("load architecture-debt.toml");
    let result = scan();
    let violations: Vec<String> = result
        .found
        .iter()
        .filter(|(relative, pattern)| {
            !debt
                .public_surface_debt
                .iter()
                .any(|entry| allows(entry, relative, pattern))
        })
        .map(|(relative, pattern)| format!("{relative}: {pattern}"))
        .collect();
    for violation in &violations {
        eprintln!("[public-surface] {violation}");
    }
    assert!(
        violations.is_empty(),
        "public-surface violations; expose an owned type or record temporary debt"
    );
}

#[test]
fn public_surface_debt_has_no_stale_entries() {
    let debt = DebtFile::load(&debt_file_path()).expect("load architecture-debt.toml");
    let result = scan();
    let stale: Vec<&PublicSurfaceDebt> = debt
        .public_surface_debt
        .iter()
        .filter(|entry| {
            !result
                .found
                .iter()
                .any(|(relative, pattern)| allows(entry, relative, pattern))
        })
        .collect();
    assert!(
        stale.is_empty(),
        "stale public-surface debt entries must be removed:\n{stale:#?}"
    );
}
