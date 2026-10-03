//! `wind chat`, `wind run`, `wind cancel`, `wind models`, `wind providers`
//! and `wind usage` (G03-13).
//!
//! The CLI is a thin client: it builds commands, streams canonical model
//! events to the terminal and never touches storage, providers or credentials.
//!
//! Two responsibilities live next door: `chat_session` resolves which session a
//! turn runs under, and `chat_outcome` renders a finished turn for the human,
//! for `--json` and as an exit code.

use crate::exit;
use crate::runtime_support::{
    ensure_configured, exit_for_receipt, open_runtime, print_json, RuntimeArgs,
};
use serde_json::{json, Value};
use std::io::{BufRead, IsTerminal, Write};

use super::chat_ui::{
    handle_slash_command, option_display, print_session_usage, print_startup_banner, SlashOutcome,
};
use super::run_control::{
    probe_control, report_control_error, run_control, ControlProbeResult, CONTROL_CHANNEL,
};
use wind_runtime::{
    AppError, CancelToken, CancelTurnOutcome, CommandReceipt, ConsumeOutcome, GatewayConsumer,
    ModelStreamEvent, ProviderError, SessionId, TurnId, WindRuntime,
};

use super::chat_outcome::{exit_for_turn, print_run_footer};

// Re-exported so the two paths that are part of the crate's surface keep
// resolving: `tooling.rs` calls `chat::ensure_session`, and
// `apps/cli/tests/p29_session_recovery_ux.rs` imports `chat::read_resume_choice`.
pub(crate) use super::chat_session::ensure_session;
pub use super::chat_session::read_resume_choice;

/// Terminal renderer for canonical stream events.
pub(crate) struct CliConsumer {
    json: bool,
    started: bool,
    saw_delta: bool,
}

impl CliConsumer {
    fn new(json: bool) -> Self {
        Self {
            json,
            started: false,
            saw_delta: false,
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
            Event::ReasoningDelta { .. } => {
                // ADR-017 §8: raw reasoning content is never rendered for the
                // user. Only the machine (`--json`) stream carries it; the human
                // surface shows the router progress ("Đang nhận phản hồi").
                if self.json {
                    print_json(true, &serde_json::to_value(event).unwrap_or(Value::Null));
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

pub(super) fn fail(json_output: bool, error: &AppError) -> i32 {
    crate::runtime_support::report_error(json_output, error)
}

pub(super) fn print_receipt(json_output: bool, label: &str, receipt: &CommandReceipt) {
    if json_output {
        println!(
            "{}",
            serde_json::to_string_pretty(receipt).unwrap_or_else(|_| "{}".to_string())
        );
        return;
    }
    println!("[{label}] {:?}", receipt.disposition);
}

/// `wind run "<prompt>"`.
pub fn run(
    args: RuntimeArgs,
    prompt: String,
    session: Option<String>,
    idempotency_key: Option<String>,
    cancel_after_ms: Option<u64>,
    verify: Option<String>,
) -> i32 {
    match probe_control() {
        ControlProbeResult::Ready(client) => run_control(
            &args,
            &prompt,
            session.as_deref(),
            idempotency_key.as_deref(),
            cancel_after_ms,
            verify.as_deref(),
            client,
        ),
        ControlProbeResult::Unavailable(reason) => {
            eprintln!(
                "[wind-run] control host unavailable on channel {CONTROL_CHANNEL}: {reason}; using compatibility fallback"
            );
            run_local(
                args,
                prompt,
                session,
                idempotency_key,
                cancel_after_ms,
                verify,
            )
        }
        ControlProbeResult::HealthError(error) => report_control_error(args.json, &error),
    }
}

fn run_local(
    args: RuntimeArgs,
    prompt: String,
    session: Option<String>,
    idempotency_key: Option<String>,
    cancel_after_ms: Option<u64>,
    verify: Option<String>,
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
    let _console = wind_runtime::ConsoleCancellation::new(&cancel).ok();
    if let Some(ms) = cancel_after_ms {
        let token = cancel.clone();
        let _ = std::thread::Builder::new()
            .name("wind-cancel-timer".to_string())
            .spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(ms));
                token.cancel();
            });
    }
    let mut consumer = crate::commands::tooling::TaskConsumer::new(args.json);
    let verification = verify
        .as_deref()
        .map(crate::commands::tooling::parse_command);
    match runtime.agents.coding_task(
        &session_id,
        &prompt,
        &args.workspace_root,
        verification.clone(),
        idempotency_key.as_deref(),
        &mut consumer,
        &cancel,
    ) {
        Ok(outcome) => {
            let code = crate::commands::tooling::drive_outcome(
                &runtime,
                &args,
                &session_id,
                outcome.report,
                verification,
                verify.as_deref(),
                !args.json && std::io::stdin().is_terminal(),
                &mut consumer,
                &cancel,
            );
            if !args.json {
                println!("[usage]");
                print_session_usage(&runtime, &session_id);
            }
            code
        }
        Err(error) => fail(args.json, &error),
    }
}

/// `wind chat` interactive loop.
pub fn chat(args: RuntimeArgs, session: Option<String>, coding: bool) -> i32 {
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
        let _console = wind_runtime::ConsoleCancellation::new(&cancel).ok();
        if !coding {
            let mut consumer = CliConsumer::new(args.json);
            match runtime
                .agents
                .chat(&session_id, &line, None, &mut consumer, &cancel)
            {
                Ok(outcome) => {
                    print_run_footer(&outcome.report, args.json);
                    if exit_for_turn(&outcome.report) == exit::CANCELLED {
                        return exit::CANCELLED;
                    }
                }
                Err(error) => {
                    fail(args.json, &error);
                }
            }
            continue;
        }
        let mut consumer = crate::commands::tooling::TaskConsumer::new(args.json);
        match runtime.agents.coding_task(
            &session_id,
            &line,
            &args.workspace_root,
            None,
            None,
            &mut consumer,
            &cancel,
        ) {
            Ok(outcome) => {
                crate::commands::tooling::drive_outcome(
                    &runtime,
                    &args,
                    &session_id,
                    outcome.report,
                    None,
                    None,
                    !args.json && std::io::stdin().is_terminal(),
                    &mut consumer,
                    &cancel,
                );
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
    let access = runtime.models.access_policy();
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
                // P36 cost/access contract for the settings UI.
                "cost_class": model.cost_class.as_str(),
                "authorized_paid": access.is_authorized(model),
                "eligible": access.decide(model).is_eligible(),
                "selected": selected == Some(model.model_id.as_str()),
            })
        })
        .collect();
    models.sort_by(|a, b| a["model_id"].as_str().cmp(&b["model_id"].as_str()));
    if args.json {
        print_json(true, &Value::Array(models));
    } else {
        println!(
            "routing.cost.mode={} policy_revision={}",
            access.mode().as_str(),
            access.revision()
        );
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
            let cost = match model["cost_class"].as_str().unwrap_or("unknown") {
                "free" => "FREE".to_string(),
                "paid" if model["authorized_paid"].as_bool() == Some(true) => {
                    "PAID authorized".to_string()
                }
                "paid" => "PAID".to_string(),
                _ => "UNKNOWN".to_string(),
            };
            println!(
                "{}{}  {}  [{}]  context={}  {}",
                if model["selected"].as_bool() == Some(true) {
                    "* "
                } else {
                    "  "
                },
                model["model_id"].as_str().unwrap_or("?"),
                model["provider"].as_str().unwrap_or("?"),
                cost,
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

/// `wind providers [check]`.
pub fn providers(args: RuntimeArgs, check: bool) -> i32 {
    let runtime = match open_runtime(&args) {
        Ok(runtime) => runtime,
        Err(error) => return fail(args.json, &error),
    };
    let config = runtime.models.providers_config();
    if check {
        return providers_check(&args, &runtime, config);
    }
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
    println!(
        "routing.cost: mode={} unknown_model_policy={} authorized_paid_models={}",
        config.cost.mode,
        config.cost.unknown_model_policy,
        config.cost.authorized_paid_models.len()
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

/// `wind providers check` (PHASE 5): every configured instance must resolve
/// its credential (when one is required) and a default instance must exist.
fn providers_check(
    args: &RuntimeArgs,
    runtime: &WindRuntime,
    config: &wind_runtime::ProviderConfig,
) -> i32 {
    let default_id = config
        .resolved_default_instance()
        .map(|instance| instance.id.as_str().to_string());
    let mut failures: Vec<String> = Vec::new();
    if config.instances.is_empty() {
        failures.push("no provider instances configured; run: wind setup".to_string());
    }
    if default_id.is_none() && !config.instances.is_empty() {
        failures.push("no default provider instance configured".to_string());
    }
    let mut rows = Vec::new();
    for instance in &config.instances {
        let credential = match runtime.models.credential_present(&instance.id) {
            Some(true) => "resolved",
            Some(false) => "MISSING",
            None => "not-required",
        };
        let is_default = default_id.as_deref() == Some(instance.id.as_str());
        if credential == "MISSING" {
            failures.push(format!(
                "instance {} cannot resolve {}",
                instance.id,
                instance
                    .credential_ref
                    .as_deref()
                    .unwrap_or("<credential reference>")
            ));
        }
        rows.push((instance.id.clone(), credential, is_default));
    }
    if args.json {
        let instances = rows
            .iter()
            .map(|(id, credential, is_default)| {
                json!({
                    "id": id,
                    "credential": credential,
                    "ready": *credential != "MISSING",
                    "default": is_default,
                })
            })
            .collect::<Vec<_>>();
        print_json(
            true,
            &json!({
                "status": if failures.is_empty() { "ok" } else { "error" },
                "default_instance": default_id,
                "instances": instances,
                "failures": failures,
            }),
        );
        return if failures.is_empty() {
            exit::OK
        } else {
            exit::INVALID
        };
    }
    println!("Provider check");
    for (id, credential, is_default) in &rows {
        let role = if *is_default { " (default)" } else { "" };
        println!(
            "  [{}] {id}{role}: credential={credential}",
            if *credential == "MISSING" {
                "FAIL"
            } else {
                "PASS"
            }
        );
    }
    if failures.is_empty() {
        println!("READY");
        return exit::OK;
    }
    for failure in &failures {
        eprintln!("[fail] {failure}");
    }
    println!("FAILED");
    exit::INVALID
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
