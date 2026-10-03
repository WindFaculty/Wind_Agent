//! Session resolution for `wind chat` and `wind run`: attach an explicit
//! session, adopt a previous one, or create a brand-new one.
//! Split out of `chat.rs` so the resume policy stays readable on its own and
//! the command file stays inside the P01 file-size policy.
//!
//! Every helper here is pure client policy — it decides *which* `SessionId` a
//! turn runs under and reports errors as exit codes; it never performs a turn.

use crate::exit;
use crate::runtime_support::{exit_for_receipt, RuntimeArgs};
use std::io::{BufRead, IsTerminal, Write};
use wind_runtime::{SessionId, SessionState, WindRuntime};

use super::chat::{fail, print_receipt};

/// Resolve or create an ACTIVE session for chat/run.
///
/// With no explicit `requested` session, a previous session in the resolved
/// workspace is offered for resume when `allow_resume` is set and a human is
/// attached to stdin (`wind_agent_v4.md`, PHASE 10). Machine mode (`--json`) and
/// piped runners keep the deterministic create+start behavior.
pub(crate) fn ensure_session(
    runtime: &WindRuntime,
    args: &RuntimeArgs,
    requested: Option<&str>,
    allow_resume: bool,
) -> Result<SessionId, i32> {
    if let Some(raw) = requested {
        return attach_requested_session(runtime, args, raw);
    }
    if allow_resume && !args.json && std::io::stdin().is_terminal() {
        if let Some(candidate) = previous_session(runtime, args)? {
            let state = match runtime.sessions.show(&candidate) {
                Ok(view) => view.state,
                Err(error) => return Err(fail(args.json, &error)),
            };
            let stdin = std::io::stdin();
            let mut input = stdin.lock();
            let mut output = std::io::stdout();
            if read_resume_choice(&candidate, &mut input, &mut output) {
                return attach_previous_session(runtime, args, &candidate, state);
            }
        }
    }
    create_session(runtime, args)
}

/// Attach to an explicitly requested session.
fn attach_requested_session(
    runtime: &WindRuntime,
    args: &RuntimeArgs,
    raw: &str,
) -> Result<SessionId, i32> {
    let session_id = match SessionId::new(raw) {
        Ok(id) => id,
        Err(error) => {
            eprintln!("[fail] invalid session id: {error}");
            return Err(exit::INVALID);
        }
    };
    let view = match runtime.sessions.show(&session_id) {
        Ok(view) => view,
        Err(error) => return Err(fail(args.json, &error)),
    };
    match view.state {
        SessionState::Active => Ok(session_id),
        SessionState::Created => match runtime.sessions.start(&session_id, None) {
            Ok(receipt) => {
                if exit_for_receipt(&receipt) != exit::OK {
                    print_receipt(args.json, "session.start", &receipt);
                    return Err(exit_for_receipt(&receipt));
                }
                Ok(session_id)
            }
            Err(error) => Err(fail(args.json, &error)),
        },
        other => {
            eprintln!(
                "[fail] session {} is {}; chat requires ACTIVE (resume it first)",
                session_id, other
            );
            Err(exit::CONFLICT)
        }
    }
}

/// Most recent non-terminal session belonging to the resolved workspace, if
/// any. `list(false)` is ordered oldest-first, so the last match is the
/// freshest and becomes the resume candidate.
fn previous_session(runtime: &WindRuntime, args: &RuntimeArgs) -> Result<Option<SessionId>, i32> {
    let resolved = match runtime.sessions.ensure_workspace(&args.workspace_root) {
        Ok(resolved) => resolved,
        Err(error) => return Err(fail(args.json, &error)),
    };
    let sessions = match runtime.sessions.list(false) {
        Ok(sessions) => sessions,
        Err(error) => return Err(fail(args.json, &error)),
    };
    Ok(sessions
        .into_iter()
        .rfind(|session| {
            session.workspace_id == resolved.workspace_id
                && matches!(
                    session.state,
                    SessionState::Active | SessionState::Paused | SessionState::Created
                )
        })
        .map(|session| session.session_id))
}

/// Attach to a previously detected session: PAUSED resumes, CREATED starts and
/// ACTIVE is already usable. Never replays a tool operation.
fn attach_previous_session(
    runtime: &WindRuntime,
    args: &RuntimeArgs,
    session_id: &SessionId,
    state: SessionState,
) -> Result<SessionId, i32> {
    let (label, receipt) = match state {
        SessionState::Paused => ("session.resume", runtime.sessions.resume(session_id, None)),
        SessionState::Created => ("session.start", runtime.sessions.start(session_id, None)),
        SessionState::Active => {
            if !args.json {
                eprintln!("[session] {session_id} (resumed)");
            }
            return Ok(session_id.clone());
        }
        other => {
            eprintln!("[fail] session {session_id} is {other}; cannot resume");
            return Err(exit::CONFLICT);
        }
    };
    match receipt {
        Ok(receipt) => {
            if exit_for_receipt(&receipt) != exit::OK {
                print_receipt(args.json, label, &receipt);
                return Err(exit_for_receipt(&receipt));
            }
            if !args.json {
                eprintln!("[session] {session_id} (resumed)");
            }
            Ok(session_id.clone())
        }
        Err(error) => Err(fail(args.json, &error)),
    }
}

/// Ask whether to resume a detected previous session. Accepts `Y`, `y`, `yes`
/// or an empty answer (Enter); EOF and anything else decline. The renderer is
/// separated from the runtime so the interactive contract is testable without a
/// real TTY.
pub fn read_resume_choice<R: BufRead, W: Write>(
    session_id: &SessionId,
    input: &mut R,
    output: &mut W,
) -> bool {
    let _ = writeln!(output, "Previous session found ({session_id}).");
    let _ = writeln!(output);
    let _ = writeln!(output, "Resume? [Y/n]");
    let _ = output.flush();
    let mut answer = String::new();
    match input.read_line(&mut answer) {
        Ok(0) | Err(_) => false,
        Ok(_) => matches!(
            answer.trim().to_ascii_lowercase().as_str(),
            "" | "y" | "yes"
        ),
    }
}

/// Create and start a brand-new session, preserving the canonical machine
/// behavior when no previous session is adopted.
fn create_session(runtime: &WindRuntime, args: &RuntimeArgs) -> Result<SessionId, i32> {
    let receipt = match runtime
        .sessions
        .create_for_workspace(&args.workspace_root, "new", None)
    {
        Ok(receipt) => receipt,
        Err(error) => return Err(fail(args.json, &error)),
    };
    let session_raw = receipt
        .result
        .as_ref()
        .and_then(|value| value.get("session_id"))
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .to_string();
    let session_id = match SessionId::new(&session_raw) {
        Ok(id) => id,
        Err(error) => {
            eprintln!("[fail] session.create returned an invalid id: {error}");
            return Err(exit::INTERNAL);
        }
    };
    match runtime.sessions.start(&session_id, None) {
        Ok(receipt) => {
            if exit_for_receipt(&receipt) != exit::OK {
                print_receipt(args.json, "session.start", &receipt);
                return Err(exit_for_receipt(&receipt));
            }
            if !args.json {
                eprintln!("[session] {session_id} (ACTIVE)");
            }
            Ok(session_id)
        }
        Err(error) => Err(fail(args.json, &error)),
    }
}
