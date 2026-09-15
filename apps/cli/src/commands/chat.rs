//! `wind chat`, `wind run`, `wind cancel`, `wind models`, `wind providers`
//! and `wind usage` (G03-13).
//!
//! The CLI is a thin client: it builds commands, streams canonical model
//! events to the terminal and never touches storage, providers or credentials.

use crate::exit;
use crate::runtime_support::{
    ensure_configured, exit_for_error, exit_for_receipt, open_runtime, print_json, RuntimeArgs,
};
use serde_json::{json, Value};
use std::io::{BufRead, IsTerminal, Write};
use wind_runtime::{
    AppError, CancelToken, CancelTurnOutcome, CommandReceipt, ConsumeOutcome, GatewayConsumer,
    ModelStreamEvent, ProviderError, SessionId, SessionState, TurnId, TurnOutcome, TurnRunReport,
    WindRuntime,
};

/// Terminal renderer for canonical stream events.
pub(crate) struct CliConsumer {
    json: bool,
    started: bool,
    saw_delta: bool,
    reasoning_printed: bool,
}

impl CliConsumer {
    fn new(json: bool) -> Self {
        Self {
            json,
            started: false,
            saw_delta: false,
            reasoning_printed: false,
        }
    }
}

impl GatewayConsumer for CliConsumer {
    fn on_event(&mut self, event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError> {
        use wind_runtime::ModelStreamEvent as Event;
        match event {
            Event::Started {
                provider, model_id, ..
            } => {
                self.started = true;
                if self.json {
                    print_json(true, &serde_json::to_value(event).unwrap_or(Value::Null));
                } else {
                    eprintln!("[model] {model_id} via {provider}");
                }
            }
            Event::ReasoningDelta { text } => {
                if self.json {
                    print_json(true, &serde_json::to_value(event).unwrap_or(Value::Null));
                } else if !self.reasoning_printed {
                    eprintln!("[reasoning] {text}");
                    self.reasoning_printed = true;
                }
            }
            Event::TextDelta { text } => {
                if self.json {
                    print_json(true, &serde_json::to_value(event).unwrap_or(Value::Null));
                } else {
                    print!("{text}");
                    let _ = std::io::stdout().flush();
                }
                self.saw_delta = true;
            }
            Event::ToolCallCompleted {
                call_id,
                tool_name,
                arguments,
                status,
                ..
            } => {
                if self.json {
                    print_json(true, &serde_json::to_value(event).unwrap_or(Value::Null));
                } else {
                    if self.saw_delta {
                        println!();
                    }
                    println!(
                        "[tool-call] {tool_name} ({call_id}, {status:?}) arguments={arguments} — normalized only, NOT executed at G03"
                    );
                }
            }
            Event::Error { error } => {
                if self.json {
                    print_json(true, &serde_json::to_value(event).unwrap_or(Value::Null));
                } else {
                    eprintln!("\n[model-error] {error}");
                }
            }
            other @ (Event::Cancelled
            | Event::UsageUpdate { .. }
            | Event::Completed { .. }
            | Event::Committed { .. })
                if self.json =>
            {
                print_json(true, &serde_json::to_value(other).unwrap_or(Value::Null));
            }
            _ => {}
        }
        Ok(ConsumeOutcome::Continue)
    }
}

fn fail(json_output: bool, error: &AppError) -> i32 {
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

fn print_receipt(json_output: bool, label: &str, receipt: &CommandReceipt) {
    if json_output {
        println!(
            "{}",
            serde_json::to_string_pretty(receipt).unwrap_or_else(|_| "{}".to_string())
        );
        return;
    }
    println!("[{label}] {:?}", receipt.disposition);
}

fn print_run_footer(report: &TurnRunReport, json_output: bool) {
    if json_output {
        let value = run_report_json(report);
        print_json(true, &value);
        return;
    }
    match &report.outcome {
        TurnOutcome::Completed {
            request_id,
            finish_reason,
            committed,
            ..
        } => {
            let usage = &report.usage;
            println!();
            println!(
                "[done] turn={} request={} model={} provider={} finish={} committed={}",
                report.turn_id,
                request_id,
                report.model_id,
                report.provider,
                finish_reason,
                committed
            );
            println!(
                "[usage] input={} output={} total={} reasoning={} cost={}",
                option_display(usage.input_tokens),
                option_display(usage.output_tokens),
                option_display(usage.total_tokens),
                option_display(usage.reasoning_tokens),
                usage
                    .cost_usd
                    .map(|value| format!("{value:.6} USD"))
                    .unwrap_or_else(|| "UNKNOWN".to_string()),
            );
        }
        TurnOutcome::Cancelled {
            request_id,
            committed,
            ..
        } => {
            println!();
            eprintln!(
                "[cancelled] turn={} request={request_id} committed={committed}",
                report.turn_id
            );
        }
        TurnOutcome::Failed {
            request_id,
            error_kind,
            error_code,
            message_safe,
            committed,
            ..
        } => {
            println!();
            eprintln!(
                "[failed] turn={} request={request_id} kind={error_kind} code={error_code} committed={committed}: {message_safe}",
                report.turn_id
            );
        }
    }
}

fn option_display<T: std::fmt::Display>(value: Option<T>) -> String {
    value
        .map(|value| value.to_string())
        .unwrap_or_else(|| "UNKNOWN".to_string())
}

fn run_report_json(report: &TurnRunReport) -> Value {
    let outcome = match &report.outcome {
        TurnOutcome::Completed {
            request_id,
            message_id,
            finish_reason,
            committed,
            output,
        } => json!({
            "status": "COMPLETED",
            "request_id": request_id,
            "message_id": message_id,
            "finish_reason": finish_reason,
            "committed": committed,
            "output": output,
        }),
        TurnOutcome::Cancelled {
            request_id,
            partial_text,
            committed,
        } => json!({
            "status": "CANCELLED",
            "request_id": request_id,
            "partial_text": partial_text,
            "committed": committed,
        }),
        TurnOutcome::Failed {
            request_id,
            error_kind,
            error_code,
            message_safe,
            partial_text,
            committed,
        } => json!({
            "status": "FAILED",
            "request_id": request_id,
            "error_kind": error_kind,
            "error_code": error_code,
            "message_safe": message_safe,
            "partial_text": partial_text,
            "committed": committed,
        }),
    };
    json!({
        "turn_id": report.turn_id.as_str(),
        "model_id": report.model_id,
        "provider": report.provider,
        "provider_instance": report.instance_id,
        "outcome": outcome,
        "usage": report.usage,
        "attempts": report.attempts,
        "estimated_input_tokens": report.estimated_input_tokens,
        "dropped_history": report.dropped_history,
        "duration_ms": report.duration_ms,
    })
}

fn exit_for_turn(report: &TurnRunReport) -> i32 {
    match report.outcome {
        TurnOutcome::Completed { .. } => exit::OK,
        TurnOutcome::Cancelled { .. } => exit::CANCELLED,
        TurnOutcome::Failed { .. } => exit::INTERNAL,
    }
}

/// Result of a REPL slash command: keep reading input or leave the loop.
enum SlashOutcome {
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
    println!("{} recovery event(s) reconciled.", recovery.recovery_events);
    println!("0 unsafe tool operations replayed.");
    println!();
}

/// Human-mode startup banner (`wind_agent_v4.md`, PHASE 6). Never dumped in
/// `--json` mode so machine output stays deterministic.
fn print_startup_banner(args: &RuntimeArgs, runtime: &WindRuntime, session_id: &SessionId) {
    print_recovery_summary(runtime);
    let model = runtime.models.selected_model().unwrap_or("<none>");
    println!("Wind Agent {}", env!("CARGO_PKG_VERSION"));
    println!();
    println!("Workspace : {}", args.workspace_root.display());
    println!("Model     : {model}");
    println!("Session   : {session_id}");
    println!("Policy    : workspace-write");
    println!();
    println!("Type /help for available commands.");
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

/// `/context`: workspace path, `.wind` runtime-directory state and P28
/// `.windignore` presence.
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
    println!("Workspace   : {}", args.workspace_root.display());
    println!("Runtime dir : {} ({state})", runtime_dir.display());
    println!(".windignore : {windignore}");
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
fn print_session_usage(runtime: &WindRuntime, session_id: &SessionId) {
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
fn handle_slash_command(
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

/// `wind run "<prompt>"`.
pub fn run(
    args: RuntimeArgs,
    prompt: String,
    session: Option<String>,
    idempotency_key: Option<String>,
    cancel_after_ms: Option<u64>,
) -> i32 {
    let runtime = match open_runtime(&args) {
        Ok(runtime) => runtime,
        Err(error) => return fail(args.json, &error),
    };
    if let Some(code) = ensure_configured(&runtime, args.json) {
        return code;
    }
    let session_id = match ensure_session(&runtime, &args, session.as_deref(), false) {
        Ok(session_id) => session_id,
        Err(code) => return code,
    };
    let cancel = CancelToken::new();
    if let Some(ms) = cancel_after_ms {
        let token = cancel.clone();
        let _ = std::thread::Builder::new()
            .name("wind-cancel-timer".to_string())
            .spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(ms));
                token.cancel();
            });
    }
    let mut consumer = CliConsumer::new(args.json);
    match runtime.agents.chat(
        &session_id,
        &prompt,
        idempotency_key.as_deref(),
        &mut consumer,
        &cancel,
    ) {
        Ok(outcome) => {
            print_run_footer(&outcome.report, args.json);
            exit_for_turn(&outcome.report)
        }
        Err(error) => fail(args.json, &error),
    }
}

/// `wind chat` interactive loop.
pub fn chat(args: RuntimeArgs, session: Option<String>) -> i32 {
    let runtime = match open_runtime(&args) {
        Ok(runtime) => runtime,
        Err(error) => return fail(args.json, &error),
    };
    if let Some(code) = ensure_configured(&runtime, args.json) {
        return code;
    }
    let session_id = match ensure_session(&runtime, &args, session.as_deref(), true) {
        Ok(session_id) => session_id,
        Err(code) => return code,
    };
    if !args.json {
        print_startup_banner(&args, &runtime, &session_id);
    }
    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    loop {
        if !args.json {
            print!("> ");
            let _ = std::io::stdout().flush();
        }
        let Some(Ok(line)) = lines.next() else {
            break;
        };
        let line = line.trim().to_string();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('/') {
            match handle_slash_command(&args, &runtime, &session_id, &line) {
                SlashOutcome::Exit => break,
                SlashOutcome::Continue => continue,
            }
        }
        let cancel = CancelToken::new();
        let mut consumer = CliConsumer::new(args.json);
        match runtime
            .agents
            .chat(&session_id, &line, None, &mut consumer, &cancel)
        {
            Ok(outcome) => {
                print_run_footer(&outcome.report, args.json);
                if matches!(outcome.report.outcome, TurnOutcome::Failed { .. }) {
                    // Keep the session usable; report and continue.
                }
            }
            Err(error) => {
                eprintln!("[fail] {error}");
            }
        }
    }
    if !args.json {
        println!("[session] {session_id} retained; resume with: wind chat --session {session_id}");
    }
    exit::OK
}

/// `wind cancel <turn>`.
pub fn cancel(args: RuntimeArgs, turn_id: String, reason: Option<String>) -> i32 {
    let runtime = match open_runtime(&args) {
        Ok(runtime) => runtime,
        Err(error) => return fail(args.json, &error),
    };
    let turn_id = match TurnId::new(&turn_id) {
        Ok(id) => id,
        Err(error) => {
            eprintln!("[fail] invalid turn id: {error}");
            return exit::INVALID;
        }
    };
    match runtime.agents.cancel_turn(&turn_id, reason.as_deref()) {
        Ok(CancelTurnOutcome::Requested { .. }) => {
            if args.json {
                println!(
                    "{}",
                    json!({"status": "cancellation_requested", "turn_id": turn_id.as_str()})
                );
            } else {
                println!("[cancel] in-flight turn {turn_id} was signalled; the runner persists CANCELLED");
            }
            exit::OK
        }
        Ok(CancelTurnOutcome::Durable { receipt }) => {
            print_receipt(args.json, "turn.cancel", &receipt);
            exit_for_receipt(&receipt)
        }
        Err(error) => fail(args.json, &error),
    }
}

/// `wind models`.
pub fn models(args: RuntimeArgs) -> i32 {
    let runtime = match open_runtime(&args) {
        Ok(runtime) => runtime,
        Err(error) => return fail(args.json, &error),
    };
    let catalog = runtime.models.catalog();
    let selected = runtime.models.selected_model();
    let mut models: Vec<Value> = catalog
        .models()
        .iter()
        .map(|model| {
            let capabilities: Vec<String> = model
                .capabilities
                .iter()
                .map(|(capability, support)| format!("{capability}={support:?}").to_lowercase())
                .collect();
            json!({
                "model_id": model.model_id,
                "provider": model.provider_id,
                "provider_model_id": model.provider_model_id,
                "aliases": model.aliases,
                "capabilities": capabilities,
                "context_limit": model.context_limit,
                "max_output_tokens": model.max_output_tokens,
                "pricing": model.pricing.as_ref().map(|pricing| json!({
                    "input_per_million_usd": pricing.input_per_million_usd,
                    "output_per_million_usd": pricing.output_per_million_usd,
                    "source": pricing.source,
                    "observed_at": pricing.observed_at.to_rfc3339_utc(),
                })),
                "selected": selected == Some(model.model_id.as_str()),
            })
        })
        .collect();
    models.sort_by(|a, b| a["model_id"].as_str().cmp(&b["model_id"].as_str()));
    if args.json {
        print_json(true, &Value::Array(models));
    } else {
        for model in models {
            let pricing = match model["pricing"].as_object() {
                Some(pricing) => format!(
                    "in={} out={} ({})",
                    pricing
                        .get("input_per_million_usd")
                        .and_then(Value::as_f64)
                        .map(|value| format!("{value:.2}/M"))
                        .unwrap_or_else(|| "UNKNOWN".to_string()),
                    pricing
                        .get("output_per_million_usd")
                        .and_then(Value::as_f64)
                        .map(|value| format!("{value:.2}/M"))
                        .unwrap_or_else(|| "UNKNOWN".to_string()),
                    pricing
                        .get("source")
                        .and_then(Value::as_str)
                        .unwrap_or("UNKNOWN"),
                ),
                None => "pricing=UNKNOWN".to_string(),
            };
            println!(
                "{}{}  {}  context={}  {}",
                if model["selected"].as_bool() == Some(true) {
                    "* "
                } else {
                    "  "
                },
                model["model_id"].as_str().unwrap_or("?"),
                model["provider"].as_str().unwrap_or("?"),
                model["context_limit"]
                    .as_u64()
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "UNKNOWN".to_string()),
                pricing
            );
        }
    }
    exit::OK
}

/// `wind providers`.
pub fn providers(args: RuntimeArgs) -> i32 {
    let runtime = match open_runtime(&args) {
        Ok(runtime) => runtime,
        Err(error) => return fail(args.json, &error),
    };
    let config = runtime.models.providers_config();
    if args.json {
        print_json(true, &config.to_safe_json());
        return exit::OK;
    }
    if config.instances.is_empty() {
        println!(
            "no provider instances configured; create config/providers.toml (see config/providers.toml.example)"
        );
        return exit::OK;
    }
    println!(
        "default instance: {}",
        config
            .resolved_default_instance()
            .map(|instance| instance.id.as_str())
            .unwrap_or("NONE")
    );
    for instance in &config.instances {
        let credential = match runtime.models.credential_present(&instance.id) {
            Some(true) => "resolved",
            Some(false) => "MISSING",
            None => "not-required",
        };
        println!(
            "  {}  protocol={}  model={}  endpoint={}  credential_ref={}  credential={}",
            instance.id,
            instance.protocol,
            instance.model,
            instance
                .endpoint
                .clone()
                .unwrap_or_else(|| "<default>".to_string()),
            instance
                .credential_ref
                .clone()
                .unwrap_or_else(|| "<none>".to_string()),
            credential,
        );
    }
    exit::OK
}

/// `wind usage`.
pub fn usage(args: RuntimeArgs, session: Option<String>) -> i32 {
    let runtime = match open_runtime(&args) {
        Ok(runtime) => runtime,
        Err(error) => return fail(args.json, &error),
    };
    let session_id = match session {
        Some(raw) => match SessionId::new(&raw) {
            Ok(id) => Some(id),
            Err(error) => {
                eprintln!("[fail] invalid session id: {error}");
                return exit::INVALID;
            }
        },
        None => None,
    };
    match runtime.models.usage_totals(session_id.as_ref()) {
        Ok(totals) => {
            let value = json!({
                "scope": session_id.as_ref().map(|id| id.as_str().to_string()).unwrap_or_else(|| "all".to_string()),
                "requests": totals.requests,
                "input_tokens": totals.input_tokens,
                "output_tokens": totals.output_tokens,
                "reasoning_tokens": totals.reasoning_tokens,
                "cache_read_tokens": totals.cache_read_tokens,
                "cache_write_tokens": totals.cache_write_tokens,
                "total_tokens": totals.total_tokens,
                "cost_usd": totals.cost_usd,
                "note": "null means UNKNOWN, never zero",
            });
            if args.json {
                print_json(true, &value);
            } else {
                println!(
                    "requests={} input={} output={} reasoning={} total={} cost={}",
                    totals.requests,
                    option_display(totals.input_tokens),
                    option_display(totals.output_tokens),
                    option_display(totals.reasoning_tokens),
                    option_display(totals.total_tokens),
                    totals
                        .cost_usd
                        .map(|value| format!("{value:.6} USD"))
                        .unwrap_or_else(|| "UNKNOWN".to_string()),
                );
            }
            exit::OK
        }
        Err(error) => fail(args.json, &error),
    }
}
