//! `wind-host` entry point.

use std::process::ExitCode;
use wind_host::{HostArgs, HostOptions};

fn main() -> ExitCode {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let parsed = match HostArgs::parse(args) {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("wind-host: {error}\nusage: wind-host --channel <name> --workspace <dir> [--offline] [--max-connections <n>] [--generation <n>]");
            return ExitCode::FAILURE;
        }
    };
    match wind_host::run(HostOptions::from_args(parsed)) {
        Ok(report) => {
            eprintln!(
                "wind-host stopped pid={} connections={}",
                report.pid, report.connections_served
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("wind-host failed: {error}");
            ExitCode::FAILURE
        }
    }
}
