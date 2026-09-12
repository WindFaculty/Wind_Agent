//! `wind session ...` lifecycle, history and read commands (G02-12).
//!
//! The CLI only sends commands to the application core; it never writes SQL or
//! touches storage internals.

use crate::exit;
use crate::runtime_support::{
    exit_for_error, exit_for_receipt, open_runtime, print_json, RuntimeArgs,
};
use serde_json::{json, Map, Value};
use wind_app::{CommandKind, CommandReceipt, ReceiptDisposition, Runtime};

pub enum SessionCommand {
    Create {
        mode: String,
        idempotency_key: Option<String>,
    },
    Start {
        session_id: String,
        idempotency_key: Option<String>,
    },
    Pause {
        session_id: String,
        idempotency_key: Option<String>,
    },
    Resume {
        session_id: String,
        idempotency_key: Option<String>,
    },
    Complete {
        session_id: String,
        idempotency_key: Option<String>,
    },
    Cancel {
        session_id: String,
        idempotency_key: Option<String>,
    },
    Fork {
        session_id: String,
        idempotency_key: Option<String>,
    },
    Archive {
        session_id: String,
        idempotency_key: Option<String>,
    },
    Show {
        session_id: String,
    },
    List {
        all: bool,
    },
    History {
        session_id: String,
        after: u64,
        limit: u64,
    },
}

pub fn run(args: RuntimeArgs, command: SessionCommand) -> i32 {
    match command {
        SessionCommand::Create {
            mode,
            idempotency_key,
        } => {
            let runtime = match open_runtime(&args) {
                Ok(runtime) => runtime,
                Err(error) => return fail(args.json, &error),
            };
            let workspace_path = args.workspace_root.clone();
            let resolved = match runtime.ensure_workspace(&workspace_path) {
                Ok(resolved) => resolved,
                Err(error) => return fail(args.json, &error),
            };
            let payload = map([
                ("workspace_id", json!(resolved.workspace_id.as_str())),
                ("mode", json!(mode)),
            ]);
            execute(
                &runtime,
                CommandKind::SessionCreate,
                payload,
                idempotency_key.as_deref(),
                args.json,
                CommandKind::SessionCreate.as_str(),
            )
        }
        SessionCommand::Start {
            session_id,
            idempotency_key,
        } => lifecycle(
            &args,
            CommandKind::SessionStart,
            &session_id,
            idempotency_key.as_deref(),
        ),
        SessionCommand::Pause {
            session_id,
            idempotency_key,
        } => lifecycle(
            &args,
            CommandKind::SessionPause,
            &session_id,
            idempotency_key.as_deref(),
        ),
        SessionCommand::Resume {
            session_id,
            idempotency_key,
        } => lifecycle(
            &args,
            CommandKind::SessionResume,
            &session_id,
            idempotency_key.as_deref(),
        ),
        SessionCommand::Complete {
            session_id,
            idempotency_key,
        } => lifecycle(
            &args,
            CommandKind::SessionComplete,
            &session_id,
            idempotency_key.as_deref(),
        ),
        SessionCommand::Cancel {
            session_id,
            idempotency_key,
        } => lifecycle(
            &args,
            CommandKind::SessionCancel,
            &session_id,
            idempotency_key.as_deref(),
        ),
        SessionCommand::Fork {
            session_id,
            idempotency_key,
        } => lifecycle(
            &args,
            CommandKind::SessionFork,
            &session_id,
            idempotency_key.as_deref(),
        ),
        SessionCommand::Archive {
            session_id,
            idempotency_key,
        } => lifecycle(
            &args,
            CommandKind::SessionArchive,
            &session_id,
            idempotency_key.as_deref(),
        ),
        SessionCommand::Show { session_id } => {
            let runtime = match open_runtime(&args) {
                Ok(runtime) => runtime,
                Err(error) => return fail(args.json, &error),
            };
            let session_id = match wind_app::SessionId::new(&session_id) {
                Ok(id) => id,
                Err(error) => {
                    eprintln!("[fail] invalid session id: {error}");
                    return exit::INVALID;
                }
            };
            match runtime.session_show(&session_id) {
                Ok(view) => {
                    let ledger = runtime.session_tool_summary(&session_id).ok();
                    let mut value = session_view_json(&view);
                    if let Some(ledger) = &ledger {
                        value["tool_ledger"] = serde_json::to_value(ledger).unwrap_or(Value::Null);
                    }
                    if !args.json {
                        if let Some(ledger) = &ledger {
                            println!("Tool ledger:");
                            println!("  completed operations: {}", ledger.completed_operations);
                            println!("  failed operations:    {}", ledger.failed_operations);
                            println!("  denied operations:    {}", ledger.denied_operations);
                            println!("  unknown operations:   {}", ledger.unknown_operations);
                            println!("  waiting approval:     {}", ledger.waiting_approval);
                            println!("  pending approvals:    {}", ledger.pending_approvals);
                            println!(
                                "  verification:         {}",
                                ledger
                                    .latest_verification_state
                                    .as_deref()
                                    .unwrap_or("NOT_STARTED")
                            );
                            if ledger.unknown_operations > 0 {
                                println!(
                                    "  NOTE: unknown operations require reconciliation; they are not completed."
                                );
                            }
                        }
                    }
                    print_json(args.json, &value);
                    exit::OK
                }
                Err(error) => fail(args.json, &error),
            }
        }
        SessionCommand::List { all } => {
            let runtime = match open_runtime(&args) {
                Ok(runtime) => runtime,
                Err(error) => return fail(args.json, &error),
            };
            match runtime.session_list(all) {
                Ok(sessions) => {
                    let value = Value::Array(
                        sessions
                            .iter()
                            .map(|session| {
                                json!({
                                    "session_id": session.session_id.as_str(),
                                    "state": session.state.as_str(),
                                    "revision": session.revision,
                                    "workspace_id": session.workspace_id.as_str(),
                                    "last_sequence": session.last_sequence,
                                    "archived": session.archived_at.is_some(),
                                })
                            })
                            .collect(),
                    );
                    print_json(args.json, &value);
                    exit::OK
                }
                Err(error) => fail(args.json, &error),
            }
        }
        SessionCommand::History {
            session_id,
            after,
            limit,
        } => {
            let runtime = match open_runtime(&args) {
                Ok(runtime) => runtime,
                Err(error) => return fail(args.json, &error),
            };
            let session_id = match wind_app::SessionId::new(&session_id) {
                Ok(id) => id,
                Err(error) => {
                    eprintln!("[fail] invalid session id: {error}");
                    return exit::INVALID;
                }
            };
            match runtime.session_history(&session_id, after, limit) {
                Ok(events) => {
                    if args.json {
                        let value = Value::Array(
                            events
                                .iter()
                                .filter_map(|event| serde_json::to_value(event).ok())
                                .collect(),
                        );
                        println!("{}", serde_json::to_string_pretty(&value).unwrap());
                    } else {
                        for event in &events {
                            println!(
                                "{:>5}  {}  {}",
                                event.sequence.unwrap_or(0),
                                event.occurred_at.to_rfc3339_utc(),
                                event.kind
                            );
                        }
                    }
                    exit::OK
                }
                Err(error) => fail(args.json, &error),
            }
        }
    }
}

fn lifecycle(
    args: &RuntimeArgs,
    kind: CommandKind,
    session_id: &str,
    idempotency_key: Option<&str>,
) -> i32 {
    let runtime = match open_runtime(args) {
        Ok(runtime) => runtime,
        Err(error) => return fail(args.json, &error),
    };
    let payload = map([("session_id", json!(session_id))]);
    execute(
        &runtime,
        kind,
        payload,
        idempotency_key,
        args.json,
        kind.as_str(),
    )
}

fn execute(
    runtime: &Runtime,
    kind: CommandKind,
    payload: Map<String, Value>,
    idempotency_key: Option<&str>,
    json_output: bool,
    label: &str,
) -> i32 {
    let envelope = match runtime.build_command(kind, payload, idempotency_key) {
        Ok(envelope) => envelope,
        Err(error) => return fail(json_output, &error),
    };
    match runtime.execute(&envelope) {
        Ok(receipt) => {
            print_receipt(json_output, label, &receipt);
            exit_for_receipt(&receipt)
        }
        Err(error) => fail(json_output, &error),
    }
}

fn print_receipt(json_output: bool, label: &str, receipt: &CommandReceipt) {
    if json_output {
        println!(
            "{}",
            serde_json::to_string_pretty(receipt).unwrap_or_else(|_| "{}".to_string())
        );
        return;
    }
    match receipt.disposition {
        ReceiptDisposition::Accepted => {
            let session = receipt
                .result
                .as_ref()
                .and_then(|result| result.get("session_id"))
                .and_then(|value| value.as_str())
                .unwrap_or("?");
            let state = receipt
                .result
                .as_ref()
                .and_then(|result| result.get("state"))
                .and_then(|value| value.as_str())
                .unwrap_or("?");
            println!("[ok] {label} committed: {session} ({state})");
        }
        ReceiptDisposition::Duplicate => {
            println!("[dup] {label} was already committed; original result returned");
        }
        other => {
            let code = receipt
                .error
                .as_ref()
                .map(|error| error.code.as_str())
                .unwrap_or("?");
            eprintln!("[{}] {label}: {code}", format!("{other:?}").to_lowercase());
        }
    }
}

fn fail(json_output: bool, error: &wind_app::AppError) -> i32 {
    if json_output {
        println!(
            "{}",
            serde_json::json!({"status": "error", "error": error.to_string()})
        );
    } else {
        eprintln!("[fail] {error}");
    }
    exit_for_error(error)
}

fn session_view_json(view: &wind_app::SessionView) -> Value {
    json!({
        "session_id": view.session_id.as_str(),
        "principal_id": view.principal_id.as_str(),
        "workspace_id": view.workspace_id.as_str(),
        "state": view.state.as_str(),
        "revision": view.revision,
        "mode": view.mode.as_str(),
        "forked_from_session_id": view.forked_from_session_id.as_ref().map(|id| id.as_str()),
        "archived": view.archived_at.is_some(),
        "last_sequence": view.last_sequence,
        "nonterminal_turns": view.nonterminal_turns,
        "turns": view.turns.len(),
        "tasks": view.tasks.len(),
        "agents": view.agents.len(),
        "created_at": view.created_at.to_rfc3339_utc(),
        "updated_at": view.updated_at.to_rfc3339_utc(),
    })
}

fn map<const N: usize>(entries: [(&str, Value); N]) -> Map<String, Value> {
    let mut map = Map::new();
    for (key, value) in entries {
        map.insert(key.to_string(), value);
    }
    map
}
