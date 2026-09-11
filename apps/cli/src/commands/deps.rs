//! `wind deps check` — thin command wrapper over [`crate::deps`].

use crate::deps::{self, DepsArgs};
use crate::exit;

pub fn run(args: DepsArgs) -> i32 {
    let _ = args;
    let report = match deps::check_from_options(&args) {
        Ok(report) => report,
        Err(error) => {
            eprintln!("[fail] dependency check could not run: {error}");
            return exit::INTERNAL;
        }
    };

    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report.to_json()).unwrap()
        );
    } else if report.violations.is_empty() {
        println!(
            "[pass] {} package(s) checked; no forbidden dependency or cycle",
            report.packages_checked
        );
    } else {
        eprintln!(
            "[fail] {} dependency violation(s):",
            report.violations.len()
        );
        for violation in &report.violations {
            eprintln!("  - {}", violation.message);
        }
    }

    if report.violations.is_empty() {
        exit::OK
    } else {
        exit::INVALID
    }
}
