//! P01 — forbidden imports (source scan, production code only).
//!
//! Target owners:
//!
//! ```text
//! SQLite   -> platform/database, adapters, wind-router (router request store)
//! reqwest  -> adapters/providers       (wind-providers until P05)
//! tokio    -> adapters/providers       (wind-providers until P05)
//! Win32    -> platform/os/windows      (does not exist yet)
//! clap     -> apps/cli                 (already correct)
//! ```
//!
//! Kernel/core crates must never import OS APIs, SQLite or HTTP clients.
//! Current users are frozen in `architecture-debt.toml`; a new `crate::`
//! pattern outside its owner set fails.

use std::collections::BTreeSet;
use std::fs;

use wind_architecture_tests::{
    debt_file_path, owning_crate, production_rs_files, repo_relative, strip_comments,
};
use wind_cli::deps::{DebtFile, ForbiddenImportDebt};

struct ImportRule {
    pattern: &'static str,
    owners: &'static [&'static str],
}

const RULES: &[ImportRule] = &[
    ImportRule {
        pattern: "rusqlite::",
        owners: &["wind-platform", "wind-adapters", "wind-router"],
    },
    ImportRule {
        pattern: "sqlx::",
        owners: &[],
    },
    ImportRule {
        pattern: "reqwest::",
        owners: &["wind-adapters", "wind-router"],
    },
    ImportRule {
        pattern: "tokio::",
        owners: &["wind-adapters", "wind-router"],
    },
    ImportRule {
        pattern: "hyper::",
        owners: &[],
    },
    ImportRule {
        pattern: "axum::",
        owners: &["wind-router"],
    },
    ImportRule {
        pattern: "ureq::",
        owners: &[],
    },
    ImportRule {
        pattern: "tauri::",
        owners: &["wind-desktop-app"],
    },
    ImportRule {
        pattern: "windows_sys::",
        owners: &["wind-platform"],
    },
    ImportRule {
        pattern: "clap::",
        owners: &["wind-cli"],
    },
];

struct ScanResult {
    scanned: usize,
    violations: Vec<String>,
    foreign_pairs: BTreeSet<(String, String)>,
}

fn scan(debt: &DebtFile) -> ScanResult {
    let mut result = ScanResult {
        scanned: 0,
        violations: Vec::new(),
        foreign_pairs: BTreeSet::new(),
    };
    for file in production_rs_files() {
        result.scanned += 1;
        let owner = owning_crate(&file);
        let text = fs::read_to_string(&file).expect("read production source");
        let code = strip_comments(&text);
        for rule in RULES {
            if !code.contains(rule.pattern) || rule.owners.contains(&owner.as_str()) {
                continue;
            }
            let pair = (owner.clone(), rule.pattern.to_string());
            result.foreign_pairs.insert(pair.clone());
            let allowlisted = debt
                .forbidden_import_debt
                .iter()
                .any(|entry| entry.crate_name == pair.0 && entry.pattern == pair.1);
            if !allowlisted {
                result.violations.push(format!(
                    "{} ({owner}) contains {:?} outside its owner set {:?}",
                    repo_relative(&file),
                    rule.pattern,
                    rule.owners
                ));
            }
        }
    }
    result
}

#[test]
fn capability_crates_do_not_import_foreign_infrastructure() {
    let debt = DebtFile::load(&debt_file_path()).expect("load architecture-debt.toml");
    let result = scan(&debt);
    assert!(
        result.scanned > 100,
        "expected production sources, scanned {}",
        result.scanned
    );
    assert!(
        result.violations.is_empty(),
        "new forbidden imports; record temporary debt in architecture-debt.toml:\n{}",
        result.violations.join("\n")
    );
}

#[test]
fn forbidden_import_debt_has_no_stale_entries() {
    let debt = DebtFile::load(&debt_file_path()).expect("load architecture-debt.toml");
    let result = scan(&debt);
    let stale: Vec<&ForbiddenImportDebt> = debt
        .forbidden_import_debt
        .iter()
        .filter(|entry| {
            !result
                .foreign_pairs
                .contains(&(entry.crate_name.clone(), entry.pattern.clone()))
        })
        .collect();
    assert!(
        stale.is_empty(),
        "stale forbidden-import debt entries must be removed:\n{stale:#?}"
    );
}
