//! Maintainer-only commands used by the G02 demo and crash suite. They still
//! go through the application facade; no direct database access.

use crate::exit;
use crate::runtime_support::{exit_for_error, open_runtime, RuntimeArgs};
use serde_json::json;
use wind_runtime::{AppError, SessionId};

pub enum DebugCommand {
    /// Create a durable turn/task/agent fixture for an ACTIVE session.
    SeedTurn { session_id: String },
    /// Snapshot + projection diagnostics for a session.
    Project {
        session_id: String,
        create_snapshot: bool,
    },
}

pub fn run(args: RuntimeArgs, command: DebugCommand) -> i32 {
    let runtime = match open_runtime(&args) {
        Ok(runtime) => runtime,
        Err(error) => return fail(&error),
    };
    match command {
        DebugCommand::SeedTurn { session_id } => {
            let session_id = match SessionId::new(&session_id) {
                Ok(id) => id,
                Err(error) => {
                    eprintln!("[fail] invalid session id: {error}");
                    return exit::INVALID;
                }
            };
            match runtime.sessions.seed_turn_fixture(&session_id) {
                Ok(fixture) => {
                    let value = json!({
                        "turn_id": fixture.turn_id.as_str(),
                        "task_id": fixture.task_id.as_str(),
                        "agent_id": fixture.agent_id.as_str(),
                        "events": fixture.events.iter().map(|event| json!({
                            "event_id": event.event_id.as_str(),
                            "sequence": event.sequence,
                        })).collect::<Vec<_>>(),
                    });
                    println!("{}", serde_json::to_string_pretty(&value).unwrap());
                    exit::OK
                }
                Err(error) => fail(&error),
            }
        }
        DebugCommand::Project {
            session_id,
            create_snapshot,
        } => {
            let session_id = match SessionId::new(&session_id) {
                Ok(id) => id,
                Err(error) => {
                    eprintln!("[fail] invalid session id: {error}");
                    return exit::INVALID;
                }
            };
            if create_snapshot {
                if let Err(error) = runtime.sessions.snapshot_create(&session_id) {
                    return fail(&error);
                }
            }
            match runtime.sessions.projection(&session_id) {
                Ok(report) => {
                    let value = json!({
                        "session_id": report.projection.session_id.as_str(),
                        "state": report.projection.state.as_str(),
                        "revision": report.projection.revision,
                        "last_sequence": report.projection.last_sequence,
                        "events_applied": report.projection.events_applied,
                        "snapshot_used": report.snapshot_used.as_ref().map(|id| id.as_str()),
                        "snapshot_rejected": report.snapshot_rejected,
                        "events_replayed": report.events_replayed,
                        "rebuilt_from_authority": report.rebuilt_from_authority,
                    });
                    println!("{}", serde_json::to_string_pretty(&value).unwrap());
                    exit::OK
                }
                Err(error) => fail(&error),
            }
        }
    }
}

fn fail(error: &AppError) -> i32 {
    eprintln!("[fail] {error}");
    exit_for_error(error)
}
