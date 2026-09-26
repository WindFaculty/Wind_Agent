//! `wind doctor` (CLI-002..006). Read-only diagnostics through the runtime
//! facade; never mutates storage or configuration.

use crate::exit;
use std::path::PathBuf;
use wind_runtime::{init_diagnostics_logging, run_doctor, DoctorOptions};

pub struct DoctorArgs {
    pub json: bool,
    pub workspace_root: PathBuf,
    pub profile: Option<String>,
    /// Explain why one provider host or endpoint URL is refused.
    pub why_denied: Option<String>,
}

pub fn run(args: DoctorArgs) -> i32 {
    let _ = init_diagnostics_logging();

    let mut options = DoctorOptions::new(&args.workspace_root, env!("CARGO_PKG_VERSION"));
    options.profile = args.profile;
    options.logging_initialized = true;
    options.why_denied = args.why_denied;

    let report = run_doctor(&options);
    let machine = report.to_json();

    if args.json {
        println!("{}", serde_json::to_string_pretty(&machine).unwrap());
    } else {
        // PHASE 11: `wind doctor` is the primary deployment gate. The human
        // renderer is a deterministic check list closed by READY/FAILED.
        println!("Wind Doctor");
        println!();
        for (name, check) in &report.checks {
            println!(
                "[{}] {name}: {}",
                check.status.as_str().to_uppercase(),
                check.detail
            );
        }
        println!();
        if report.is_ok() {
            println!("READY");
        } else {
            println!("FAILED");
            eprintln!("doctor failed; no configuration was mutated");
        }
    }

    if report.is_ok() {
        exit::OK
    } else {
        exit::INVALID
    }
}
