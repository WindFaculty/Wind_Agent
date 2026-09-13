//! P01 — dependency direction.
//!
//! Target graph (P02+):
//!
//! ```text
//! apps
//!  -> runtime
//!  -> core
//!  -> kernel
//!
//! adapters --implements--> core ports
//! platform -/-> core business implementation
//! ```
//!
//! At P01 the workspace is still the flat G04 layout, so the enforceable rule
//! is the per-crate policy table inside `wind-cli` (`deps::POLICIES`) evaluated
//! against real `cargo metadata`. Existing violations must be recorded in
//! `architecture-debt.toml`; anything else fails, and cycles/missing policies
//! can never be allowlisted.

use wind_architecture_tests::{debt_file_path, workspace_members, workspace_root};
use wind_cli::deps::{self, DebtFile, DepsArgs, Report};

fn raw_report() -> Report {
    let report = deps::check_from_options(&DepsArgs {
        json: true,
        metadata: None,
        manifest_dir: Some(workspace_root()),
        debt: None,
    })
    .expect("run cargo metadata and check dependency direction");
    assert_eq!(
        report.packages_checked,
        workspace_members().len(),
        "every workspace member must be checked against a dependency policy"
    );
    report
}

#[test]
fn no_new_dependency_violations_beyond_recorded_debt() {
    let debt = DebtFile::load(&debt_file_path()).expect("load architecture-debt.toml");
    let (remaining, allowed) = raw_report().partition(&debt);
    for violation in &allowed {
        println!("[debt] {}", violation.message);
    }
    assert!(
        remaining.violations.is_empty(),
        "new dependency violations; add an entry to architecture-debt.toml only with a remove_by_phase:\n{:#?}",
        remaining.violations
    );
}

#[test]
fn dependency_debt_has_no_stale_entries() {
    let debt = DebtFile::load(&debt_file_path()).expect("load architecture-debt.toml");
    let report = raw_report();
    let stale = deps::stale_dependency_debt(&debt, &report.violations);
    assert!(
        stale.is_empty(),
        "stale dependency debt entries must be removed from architecture-debt.toml:\n{stale:#?}"
    );
}
