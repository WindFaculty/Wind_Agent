//! `wind deps check` — thin command wrapper over [`crate::deps`].

use crate::deps::{self, DepsArgs};
use crate::exit;

pub fn run(args: DepsArgs) -> i32 {
    let report = match deps::check(&args) {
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
    } else if report.ok() {
        println!(
            "[pass] {} package(s) checked; no new forbidden dependency or cycle",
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

    if !args.json {
        for violation in &report.allowed {
            println!("  [debt] {}", violation.message);
        }
        for entry in &report.stale_debt {
            println!("  [debt][stale] {entry} no longer violates; remove the allowlist entry");
        }
    }

    if report.ok() {
        exit::OK
    } else {
        exit::INVALID
    }
}
