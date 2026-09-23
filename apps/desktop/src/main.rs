//! `wind-desktop` entry point (WP04).
//!
//! Two modes:
//!
//! * `--probe` runs the bounded onboarding dependency probe and prints the
//!   first-run view (optionally for a `--workspace`), without touching the
//!   host;
//! * the default mode connects to a running host over its named pipe, renders
//!   health and the task list, and exits.
//!
//! The process only holds a typed control client: no database, no provider key
//! and no unrestricted shell are reachable from here.

use std::path::PathBuf;
use std::process::ExitCode;
use wind_desktop::{DesktopShell, LocalDependencyProbe, OnboardingFlow, SecretInput, SecretSink};
use wind_runtime::control::{
    Backoff, ControlClient, ControlClientError, PipeOptions, PipeTransport,
};

const USAGE: &str =
    "usage: wind-desktop [--channel <name>] [--workspace <dir>] [--probe] [--json] [--list]";

#[derive(Debug)]
struct Args {
    channel: String,
    workspace: Option<PathBuf>,
    probe: bool,
    json: bool,
    list: bool,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            channel: "default".to_string(),
            workspace: None,
            probe: false,
            json: false,
            list: false,
        }
    }
}

fn parse(args: impl IntoIterator<Item = String>) -> Result<Args, String> {
    let mut parsed = Args::default();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--channel" => {
                parsed.channel = iter.next().ok_or("--channel requires a value")?;
            }
            "--workspace" => {
                parsed.workspace = Some(PathBuf::from(
                    iter.next().ok_or("--workspace requires a value")?,
                ));
            }
            "--probe" => parsed.probe = true,
            "--json" => parsed.json = true,
            "--list" => parsed.list = true,
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(parsed)
}

/// A sink that discards secrets. The real desktop hands them to the OS
/// credential store; the probe mode configures nothing.
struct DiscardSink;

impl SecretSink for DiscardSink {
    fn store(&mut self, _name: &str, _secret: SecretInput) -> Result<(), String> {
        Ok(())
    }
}

fn main() -> ExitCode {
    let args = match parse(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(error) => {
            eprintln!("wind-desktop: {error}\n{USAGE}");
            return ExitCode::FAILURE;
        }
    };
    if args.probe {
        run_probe(&args)
    } else {
        run_control(&args)
    }
}

fn run_probe(args: &Args) -> ExitCode {
    let mut flow = OnboardingFlow::new(LocalDependencyProbe::new(), DiscardSink);
    if let Some(workspace) = &args.workspace {
        if let Err(error) = flow.select_workspace(workspace) {
            eprintln!("wind-desktop: {error}");
            return ExitCode::FAILURE;
        }
    }
    if let Err(error) = flow.run_probe() {
        eprintln!("wind-desktop: {error}");
        return ExitCode::FAILURE;
    }
    let view = flow.view();
    let encoded = serde_json::to_string_pretty(&view)
        .unwrap_or_else(|_| "{\"error\":\"encode\"}".to_string());
    println!("{encoded}");
    ExitCode::SUCCESS
}

fn run_control(args: &Args) -> ExitCode {
    let transport = match PipeTransport::connect(&args.channel, PipeOptions::default()) {
        Ok(transport) => transport,
        Err(error) => {
            eprintln!(
                "wind-desktop: host is not reachable on channel {:?}: {error}",
                args.channel
            );
            return ExitCode::FAILURE;
        }
    };
    let client = ControlClient::new(transport).with_backoff(Backoff::default());
    let mut shell = DesktopShell::new(client);
    match shell.health() {
        Ok(health) => {
            let value = serde_json::to_value(&health).unwrap_or(serde_json::Value::Null);
            println!("{}", render(args.json, &value));
        }
        Err(error) => {
            report(&error);
            return ExitCode::FAILURE;
        }
    }
    if args.list {
        match shell.list_tasks(false) {
            Ok(tasks) => {
                let value = serde_json::Value::Array(tasks);
                println!("{}", render(args.json, &value));
            }
            Err(error) => {
                report(&error);
                return ExitCode::FAILURE;
            }
        }
    }
    ExitCode::SUCCESS
}

fn render(json: bool, value: &serde_json::Value) -> String {
    if json {
        value.to_string()
    } else {
        serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
    }
}

fn report(error: &ControlClientError) {
    eprintln!("wind-desktop: {error}");
}
