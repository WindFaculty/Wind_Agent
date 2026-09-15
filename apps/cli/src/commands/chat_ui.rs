//! Human-facing REPL rendering: the startup banner (P6), the crash-recovery
//! summary (P10), the `/`-command handlers and the shared option formatter.
//! Split out of `chat.rs` so the status additions stay inside the P01
//! file-size policy.

use crate::runtime_support::RuntimeArgs;
use std::io::Write;
use wind_runtime::{SessionId, WindRuntime};

/// Result of a REPL slash command: keep reading input or leave the loop.
pub(super) enum SlashOutcome {
    Continue,
    Exit,
}

const SLASH_HELP: &str = "\
Available commands:
  /help      Show this help message
  /status    Show session and runtime status
  /model     Show configured model and providers
  /session   Show active session ID
  /clear     Clear the terminal screen
  /context   Show workspace context summary
  /tools     List tools available to the agent
  /usage     Show token and cost usage for this session
  /cancel    Cancel current action
  /exit      Exit the interactive session (aliases: /quit)";

pub(super) fn option_display<T: std::fmt::Display>(value: Option<T>) -> String {
    value
        .map(|value| value.to_string())
        .unwrap_or_else(|| "UNKNOWN".to_string())
}

/// Human-mode crash-recovery summary (`wind_agent_v4.md`, PHASE 10).
///
/// Recovery never replays a side effect: the durable tool ledger and state
/// transitions guarantee that unsafe operations become `OUTCOME_UNKNOWN`, so
/// the replayed count is always exactly zero.
fn print_recovery_summary(runtime: &WindRuntime) {
    let recovery = runtime.recovery();
    if recovery.recovery_events == 0 {
        return;
    }
    println!("Recovered previous session.");
    println!(
        "{} interrupted model request(s) detected.",
        runtime.interrupted_requests()
    );
    println!("{} recovery event(s) reconciled.", recovery.recovery_events);
    println!("0 unsafe tool operations replayed.");
    println!();
}

/// Human-mode startup banner (`wind_agent_v4.md`, PHASE 6). Never dumped in
/// `--json` mode so machine output stays deterministic.
pub(super) fn print_startup_banner(
    args: &RuntimeArgs,
    runtime: &WindRuntime,
    session_id: &SessionId,
) {
    print_recovery_summary(runtime);
    let model = runtime.models.selected_model().unwrap_or("<none>");
    println!("Wind Agent {}", env!("CARGO_PKG_VERSION"));
    println!();
    println!("Workspace : {}", args.workspace_root.display());
    println!("Model     : {model}");
    println!("Session   : {session_id}");
    println!("Context   : {}", context_summary(args, runtime));
    println!("Policy    : {}", runtime.tools.policy_summary());
    println!();
    println!("Type /help for available commands.");
}

/// P9 status: the in-memory index size, falling back to the persisted marker
/// when the current process has not scanned anything yet.
fn context_summary(args: &RuntimeArgs, runtime: &WindRuntime) -> String {
    let indexed = runtime.tools.indexed_files();
    if indexed > 0 {
        return format!("indexed ({indexed} files)");
    }
    match wind_runtime::read_index_metadata(&args.workspace_root) {
        Some(metadata) => format!("index present ({})", metadata.files),
        None => "not indexed".to_string(),
    }
}

/// `/status`: workspace, session state, selected model/provider and storage
/// readiness, all read through the runtime facade.
fn print_status(args: &RuntimeArgs, runtime: &WindRuntime, session_id: &SessionId) {
    let state = runtime
        .sessions
        .show(session_id)
        .map(|view| view.state.to_string())
        .unwrap_or_else(|_| "UNKNOWN".to_string());
    let model = runtime.models.selected_model().unwrap_or("<none>");
    let provider = runtime
        .models
        .providers_config()
        .resolved_default_instance()
        .map(|instance| instance.provider.clone())
        .unwrap_or_else(|| "<none>".to_string());
    let runtime_dir = args.workspace_root.join(".wind");
    let storage = if runtime_dir.is_dir() {
        "ready"
    } else {
        "missing"
    };
    println!("Workspace  : {}", args.workspace_root.display());
    println!("Session    : {session_id} ({state})");
    println!("Model      : {model}");
    println!("Provider   : {provider}");
    println!("Storage    : {} ({storage})", runtime_dir.display());
}

/// `/model`: selected model plus every configured provider instance.
fn print_model(runtime: &WindRuntime) {
    let selected = runtime.models.selected_model().unwrap_or("<none>");
    println!("Selected model : {selected}");
    let config = runtime.models.providers_config();
    if config.instances.is_empty() {
        println!("No provider instances configured; run: wind setup");
        return;
    }
    println!("Provider instances ({}):", config.instances.len());
    for instance in &config.instances {
        let credential = match runtime.models.credential_present(&instance.id) {
            Some(true) => "resolved",
            Some(false) => "MISSING",
            None => "not-required",
        };
        println!(
            "  {}  provider={}  protocol={}  model={}  credential={}",
            instance.id, instance.provider, instance.protocol, instance.model, credential
        );
    }
}

/// `/context`: workspace path, `.wind` runtime-directory state, P28
/// `.windignore` presence and P9 index status.
fn print_context(args: &RuntimeArgs) {
    let runtime_dir = args.workspace_root.join(".wind");
    let state = if runtime_dir.is_dir() {
        "present"
    } else {
        "not initialized"
    };
    let windignore = if args.workspace_root.join(".windignore").is_file() {
        "present"
    } else {
        "absent"
    };
    let index = match wind_runtime::read_index_metadata(&args.workspace_root) {
        Some(metadata) => format!(
            "READY (files={}, symbols={}, edges={}, generation={})",
            metadata.files, metadata.symbols, metadata.edges, metadata.generation
        ),
        None => "not built".to_string(),
    };
    println!("Workspace   : {}", args.workspace_root.display());
    println!("Runtime dir : {} ({state})", runtime_dir.display());
    println!(".windignore : {windignore}");
    println!("Index       : {index}");
}

/// `/tools`: the tool schemas enabled by the current profile.
fn print_tools(runtime: &WindRuntime) {
    let schemas = runtime.tools.schemas();
    println!("Tools ({}):", schemas.len());
    for schema in &schemas {
        println!("  {} — {}", schema.name, schema.description);
    }
}

/// `/usage`: durable token and cost totals for the active session.
pub(super) fn print_session_usage(runtime: &WindRuntime, session_id: &SessionId) {
    match runtime.models.usage_totals(Some(session_id)) {
        Ok(totals) => {
            let cost = totals
                .cost_usd
                .map(|value| format!("{value:.6} USD"))
                .unwrap_or_else(|| "UNKNOWN".to_string());
            println!("Usage for session {session_id}:");
            println!("  input   : {}", option_display(totals.input_tokens));
            println!("  output  : {}", option_display(totals.output_tokens));
            println!("  total   : {}", option_display(totals.total_tokens));
            println!("  cost    : {cost}");
        }
        Err(error) => println!("[error] usage unavailable: {error}"),
    }
}

/// Dispatch a `/`-prefixed REPL line. Slash commands only drive the client or
/// read the runtime facade; they never carry business logic.
pub(super) fn handle_slash_command(
    args: &RuntimeArgs,
    runtime: &WindRuntime,
    session_id: &SessionId,
    line: &str,
) -> SlashOutcome {
    if args.json {
        return match line {
            "/exit" | "/quit" => SlashOutcome::Exit,
            _ => SlashOutcome::Continue,
        };
    }
    match line {
        "/help" => println!("{SLASH_HELP}"),
        "/status" => print_status(args, runtime, session_id),
        "/model" => print_model(runtime),
        "/session" => println!("Session: {session_id}"),
        "/clear" => {
            print!("\x1B[2J\x1B[1;1H");
            let _ = std::io::stdout().flush();
        }
        "/context" => print_context(args),
        "/tools" => print_tools(runtime),
        "/usage" => print_session_usage(runtime, session_id),
        "/cancel" => println!("[cancel] no active background turn to cancel"),
        "/exit" | "/quit" => return SlashOutcome::Exit,
        other => println!("[error] unknown command: {other} (type /help for available commands)"),
    }
    SlashOutcome::Continue
}
