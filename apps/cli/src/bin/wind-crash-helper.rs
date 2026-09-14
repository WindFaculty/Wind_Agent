//! Crash-injection helper for the G02-13 suite (test tooling only).
//!
//! The helper opens the same durable runtime as `wind`, sets
//! `WIND_FAULT_POINT` immediately before the mutation under test and lets the
//! runtime abort at the named boundary. Tests then reopen storage and assert
//! the all-or-nothing outcome.

use clap::{Parser, Subcommand};
use std::path::PathBuf;
use wind_runtime::{
    CancelToken, CommandReceipt, ConsumeOutcome, GatewayConsumer, LoggingMode, ModelStreamEvent,
    PrincipalId, ProviderError, RuntimeOptions, SessionId, WindRuntime, FAULT_ENV,
};

#[derive(Parser)]
#[command(name = "wind-crash-helper", disable_help_subcommand = true)]
struct Cli {
    #[arg(long, value_name = "DIR")]
    workspace: PathBuf,
    /// Principal used for the helper runtime (defaults to host principal).
    #[arg(long, value_name = "PRINCIPAL")]
    principal: Option<String>,
    #[command(subcommand)]
    command: HelperCommand,
}

#[derive(Subcommand)]
enum HelperCommand {
    /// Create a session then abort at the given fault point.
    CreateSession {
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        #[arg(long, value_name = "POINT")]
        fault: Option<String>,
    },
    /// Apply a lifecycle verb then abort at the given fault point.
    Lifecycle {
        session_id: String,
        verb: String,
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        #[arg(long, value_name = "POINT")]
        fault: Option<String>,
    },
    /// Write an artifact then abort at the given fault point.
    Artifact {
        session_id: String,
        #[arg(long, value_name = "POINT")]
        fault: String,
    },
    /// Hold writer ownership for a bounded time (concurrency tests). Writes
    /// `--signal` once ownership is acquired so tests need no sleeps.
    HoldLock {
        #[arg(long, default_value_t = 1500)]
        ms: u64,
        #[arg(long, value_name = "FILE")]
        signal: Option<PathBuf>,
    },
    /// G03: run one chat turn, aborting at the configured fault point.
    Chat {
        session_id: String,
        prompt: String,
        #[arg(long, value_name = "POINT")]
        fault: String,
    },
}

struct HelperSink;

impl GatewayConsumer for HelperSink {
    fn on_event(&mut self, _event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError> {
        Ok(ConsumeOutcome::Continue)
    }
}

fn main() {
    let cli = Cli::parse();
    let mut options = RuntimeOptions::new(&cli.workspace);
    options.logging_mode = LoggingMode::External;
    options.artifact_grace = Some(std::time::Duration::from_millis(0));
    if let Some(principal) = &cli.principal {
        options.principal_id =
            Some(PrincipalId::new(principal).expect("helper principal must be canonical"));
    }
    let runtime = match WindRuntime::open(options) {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("helper: runtime open failed: {error}");
            std::process::exit(2);
        }
    };

    match cli.command {
        HelperCommand::CreateSession {
            idempotency_key,
            fault,
        } => {
            let resolved = runtime
                .sessions
                .ensure_workspace(&cli.workspace)
                .expect("helper workspace resolves");
            arm_fault(fault.as_deref());
            report(
                runtime
                    .sessions
                    .create(&resolved.workspace_id, "new", Some(&idempotency_key)),
            );
        }
        HelperCommand::Lifecycle {
            session_id,
            verb,
            idempotency_key,
            fault,
        } => {
            let session_id =
                SessionId::new(session_id).expect("helper session id must be canonical");
            arm_fault(fault.as_deref());
            let key = Some(idempotency_key.as_str());
            let result = match verb.as_str() {
                "start" => runtime.sessions.start(&session_id, key),
                "pause" => runtime.sessions.pause(&session_id, key),
                "resume" => runtime.sessions.resume(&session_id, key),
                "complete" => runtime.sessions.complete(&session_id, key),
                "cancel" => runtime.sessions.cancel(&session_id, key),
                "archive" => runtime.sessions.archive(&session_id, key),
                "fork" => runtime.sessions.fork(&session_id, key),
                other => {
                    eprintln!("helper: unknown verb {other}");
                    std::process::exit(2);
                }
            };
            report(result);
        }
        HelperCommand::Artifact { session_id, fault } => {
            arm_fault(Some(&fault));
            let session_id = SessionId::new(session_id).expect("helper session id");
            let bytes = b"crash-helper artifact".to_vec();
            match runtime
                .artifacts
                .put(&session_id, None, "test", None, None, bytes)
            {
                Ok(view) => println!("{}", serde_json::to_string(&view).unwrap()),
                Err(error) => {
                    eprintln!("helper: artifact write failed: {error}");
                    std::process::exit(3);
                }
            }
        }
        HelperCommand::HoldLock { ms, signal } => {
            if let Some(signal) = signal {
                std::fs::write(signal, b"locked").expect("helper writes signal");
            }
            std::thread::sleep(std::time::Duration::from_millis(ms));
        }
        HelperCommand::Chat {
            session_id,
            prompt,
            fault,
        } => {
            let session_id =
                SessionId::new(session_id).expect("helper session id must be canonical");
            arm_fault(Some(&fault));
            let cancel = CancelToken::new();
            let mut sink = HelperSink;
            match runtime
                .agents
                .chat(&session_id, &prompt, None, &mut sink, &cancel)
            {
                Ok(outcome) => {
                    println!(
                        "{}",
                        serde_json::json!({
                            "outcome": format!("{:?}", outcome.report.outcome),
                            "turn_id": outcome.report.turn_id.as_str(),
                        })
                    );
                }
                Err(error) => {
                    eprintln!("helper: chat failed: {error}");
                    std::process::exit(3);
                }
            }
        }
    }
}

fn report(result: Result<CommandReceipt, wind_runtime::AppError>) {
    match result {
        Ok(receipt) => {
            println!("{}", serde_json::to_string(&receipt).unwrap());
        }
        Err(error) => {
            eprintln!("helper: command failed: {error}");
            std::process::exit(3);
        }
    }
}

fn arm_fault(point: Option<&str>) {
    if let Some(point) = point {
        std::env::set_var(FAULT_ENV, point);
    }
}
