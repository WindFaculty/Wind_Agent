//! `wind-supervisor` entry point.

use std::process::ExitCode;
use wind_supervisor::SupervisorArgs;

fn main() -> ExitCode {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let parsed = match SupervisorArgs::parse(args) {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!(
                "wind-supervisor: {error}\nusage: wind-supervisor [--channel <name>] [--workspace <dir>] [--host <path>] [--max-restarts <n>] [--base-backoff-ms <n>] [--max-backoff-ms <n>] [--offline] [--max-connections <n>]"
            );
            return ExitCode::FAILURE;
        }
    };
    let options = match parsed.into_options() {
        Ok(options) => options,
        Err(error) => {
            eprintln!("wind-supervisor: {error}");
            return ExitCode::FAILURE;
        }
    };
    match wind_supervisor::run(options) {
        Ok(report) => {
            if report.gave_up {
                eprintln!(
                    "wind-supervisor: gave up after {} restart(s); the host is not healthy",
                    report.restarts
                );
                ExitCode::FAILURE
            } else {
                eprintln!(
                    "wind-supervisor: host exited cleanly after {} spawn(s)",
                    report.spawns
                );
                ExitCode::SUCCESS
            }
        }
        Err(error) => {
            eprintln!("wind-supervisor failed: {error}");
            ExitCode::FAILURE
        }
    }
}
