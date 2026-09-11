//! Crash-injection helper for the G02-13 suite (test tooling only).
//!
//! The helper opens the same durable runtime as `wind`, sets
//! `WIND_FAULT_POINT` immediately before the mutation under test and lets the
//! runtime abort at the named boundary. Tests then reopen storage and assert
//! the all-or-nothing outcome.

use clap::{Parser, Subcommand};
use std::path::PathBuf;
use wind_app::{CommandKind, Runtime, RuntimeOptions, FAULT_ENV};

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

impl wind_app::GatewayConsumer for HelperSink {
    fn on_event(
        &mut self,
        _event: &wind_contracts::model::ModelStreamEvent,
    ) -> Result<wind_app::ConsumeOutcome, wind_contracts::model::ProviderError> {
        Ok(wind_app::ConsumeOutcome::Continue)
    }
}

fn main() {
    let cli = Cli::parse();
    let mut options = RuntimeOptions::new(&cli.workspace);
    options.logging_mode = wind_app::LoggingMode::External;
    options.artifact_grace = Some(std::time::Duration::from_millis(0));
    if let Some(principal) = &cli.principal {
        options.principal_id = Some(
            wind_app::PrincipalId::new(principal).expect("helper principal must be canonical"),
        );
    }
    let runtime = match Runtime::open(options) {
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
                .ensure_workspace(&cli.workspace)
                .expect("helper workspace resolves");
            arm_fault(fault.as_deref());
            let payload = serde_json::Map::from_iter([
                (
                    "workspace_id".to_string(),
                    serde_json::json!(resolved.workspace_id.as_str()),
                ),
                ("mode".to_string(), serde_json::json!("new")),
            ]);
            let envelope = runtime
                .build_command(CommandKind::SessionCreate, payload, Some(&idempotency_key))
                .expect("helper command builds");
            match runtime.execute(&envelope) {
                Ok(receipt) => {
                    println!("{}", serde_json::to_string(&receipt).unwrap());
                }
                Err(error) => {
                    eprintln!("helper: command failed: {error}");
                    std::process::exit(3);
                }
            }
        }
        HelperCommand::Lifecycle {
            session_id,
            verb,
            idempotency_key,
            fault,
        } => {
            let kind = match verb.as_str() {
                "start" => CommandKind::SessionStart,
                "pause" => CommandKind::SessionPause,
                "resume" => CommandKind::SessionResume,
                "complete" => CommandKind::SessionComplete,
                "cancel" => CommandKind::SessionCancel,
                "archive" => CommandKind::SessionArchive,
                "fork" => CommandKind::SessionFork,
                other => {
                    eprintln!("helper: unknown verb {other}");
                    std::process::exit(2);
                }
            };
            arm_fault(fault.as_deref());
            let payload = serde_json::Map::from_iter([(
                "session_id".to_string(),
                serde_json::json!(session_id),
            )]);
            let envelope = runtime
                .build_command(kind, payload, Some(&idempotency_key))
                .expect("helper command builds");
            match runtime.execute(&envelope) {
                Ok(receipt) => {
                    println!("{}", serde_json::to_string(&receipt).unwrap());
                }
                Err(error) => {
                    eprintln!("helper: command failed: {error}");
                    std::process::exit(3);
                }
            }
        }
        HelperCommand::Artifact { session_id, fault } => {
            arm_fault(Some(&fault));
            let session_id = wind_app::SessionId::new(session_id).expect("helper session id");
            let bytes = b"crash-helper artifact".to_vec();
            match runtime.artifact_put(&session_id, None, "test", None, None, bytes) {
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
                wind_app::SessionId::new(session_id).expect("helper session id must be canonical");
            arm_fault(Some(&fault));
            let cancel = wind_app::CancelToken::new();
            let mut sink = HelperSink;
            match runtime.chat(&session_id, &prompt, None, &mut sink, &cancel) {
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

fn arm_fault(point: Option<&str>) {
    if let Some(point) = point {
        std::env::set_var(FAULT_ENV, point);
    }
}
