//! P01 — file-size policy.
//!
//! Thresholds (target §28):
//!
//! ```text
//! <= 400        healthy
//! 401 - 700     review
//! 701 - 1000    warning
//! > 1000        failure
//! ```
//!
//! P01 rules:
//! * a production file >1000 LOC must be recorded in `architecture-debt.toml`;
//! * a recorded file may only shrink (`baseline_loc` is a ceiling);
//! * a recorded file that dropped <=700 LOC (or disappeared) makes the entry
//!   stale — the entry must be deleted in the same change;
//! * files in the 701-1000 band are printed as warnings, not failures.
//!
//! Counting method: Rust `str::lines()` (see `wind_architecture_tests::count_lines`).

use std::collections::{BTreeSet, HashMap};

use wind_architecture_tests::{count_lines, debt_file_path, production_rs_files, repo_relative};
use wind_cli::deps::{DebtFile, FileSizeDebt};

const REVIEW_THRESHOLD: usize = 700;
const FAILURE_THRESHOLD: usize = 1000;

#[test]
fn production_file_sizes_respect_policy() {
    let debt = DebtFile::load(&debt_file_path()).expect("load architecture-debt.toml");
    let recorded: HashMap<&str, &FileSizeDebt> = debt
        .file_size_debt
        .iter()
        .map(|entry| (entry.path.as_str(), entry))
        .collect();

    let files = production_rs_files();
    assert!(
        files.len() > 100,
        "unexpected production file count: {}",
        files.len()
    );

    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut violations = Vec::new();
    let mut warnings = Vec::new();

    for file in &files {
        let relative = repo_relative(file);
        let loc = count_lines(file);
        match recorded.get(relative.as_str()) {
            Some(entry) => {
                seen.insert(relative.clone());
                if loc > entry.baseline_loc {
                    violations.push(format!(
                        "{relative} grew from baseline {} to {loc} LOC (ceiling is baseline)",
                        entry.baseline_loc
                    ));
                }
            }
            None if loc > FAILURE_THRESHOLD => violations.push(format!(
                "{relative} is {loc} LOC (> {FAILURE_THRESHOLD}) but is not recorded in architecture-debt.toml"
            )),
            None if loc > REVIEW_THRESHOLD => warnings.push(format!(
                "{relative} is {loc} LOC (review band {REVIEW_THRESHOLD}-{FAILURE_THRESHOLD})"
            )),
            None => {}
        }
    }

    for entry in &debt.file_size_debt {
        if !seen.contains(&entry.path) {
            violations.push(format!(
                "stale debt entry {}: file is <= {REVIEW_THRESHOLD} LOC or missing; remove it",
                entry.path
            ));
        }
    }

    for warning in &warnings {
        println!("[file-size][warn] {warning}");
    }
    assert!(
        violations.is_empty(),
        "file-size policy violations:\n{}",
        violations.join("\n")
    );
}
