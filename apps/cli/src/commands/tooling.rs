//! G04 CLI commands: `wind tools`, `wind approvals`, `wind approve` and
//! `wind task` (coding loop). Thin clients over the durable runtime.

use crate::exit;
use crate::runtime_support::{
    ensure_configured, exit_for_error, open_runtime, print_json, RuntimeArgs,
};
use serde_json::json;
use wind_runtime::{
    AppError, CancelToken, CodingOutcome, CodingReport, ConsumeOutcome, GatewayConsumer,
    ModelStreamEvent, OperationId, ProviderError, TurnId, VerificationResult, WindRuntime,
};

/// Renders streaming model events and tool activity for a coding task.
pub(crate) struct TaskConsumer {
    json: bool,
}

impl TaskConsumer {
    pub(crate) fn new(json: bool) -> Self {
        Self { json }
    }
}

impl GatewayConsumer for TaskConsumer {
    fn on_event(&mut self, event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError> {
        if self.json {
            print_json(true, &serde_json::to_value(event).unwrap_or_default());
            return Ok(ConsumeOutcome::Continue);
        }
        match event {
            ModelStreamEvent::Started { model_id, .. } => eprintln!("[model] {model_id}"),
            ModelStreamEvent::TextDelta { text } => {
                print!("{text}");
                use std::io::Write;
                let _ = std::io::stdout().flush();
            }
            ModelStreamEvent::ToolCallCompleted {
                tool_name,
                arguments,
                ..
            } => {
                println!();
                println!("[tool-call] {tool_name} {arguments}");
            }
            ModelStreamEvent::Error { error } => eprintln!("[model-error] {error}"),
            _ => {}
        }
        Ok(ConsumeOutcome::Continue)
    }
}

fn fail(json: bool, error: &AppError) -> i32 {
    if json {
        println!("{}", json!({"status": "error", "error": error.to_string()}));
    } else {
        eprintln!("[fail] {error}");
    }
    exit_for_error(error)
}

fn with_runtime(args: &RuntimeArgs, f: impl FnOnce(&WindRuntime) -> i32) -> i32 {
    match open_runtime(args) {
        Ok(runtime) => {
            let code = f(&runtime);
            let _ = runtime.shutdown();
            code
        }
        Err(error) => fail(args.json, &error),
    }
}

pub fn tools(args: RuntimeArgs) -> i32 {
    with_runtime(&args, |runtime| {
        let schemas = runtime.tools.schemas();
        if args.json {
            print_json(true, &serde_json::to_value(&schemas).unwrap_or_default());
        } else {
            println!("Tools ({}):", schemas.len());
            for schema in &schemas {
                println!("  {} — {}", schema.name, schema.description);
            }
        }
        exit::OK
    })
}

pub fn approvals(args: RuntimeArgs) -> i32 {
    with_runtime(&args, |runtime| match runtime.tools.pending_approvals() {
        Ok(pending) => {
            if args.json {
                print_json(
                    true,
                    &serde_json::to_value(
                        pending
                            .iter()
                            .map(|row| {
                                json!({
                                    "approval_id": row.approval_id,
                                    "operation_id": row.operation_id.as_str(),
                                    "tool_id": row.tool_id,
                                    "scope": row.scope,
                                    "state": row.state.as_str(),
                                    "expires_at": row.expires_at.to_rfc3339_utc(),
                                })
                            })
                            .collect::<Vec<_>>(),
                    )
                    .unwrap_or_default(),
                );
            } else if pending.is_empty() {
                println!("No pending approvals.");
            } else {
                println!("Pending approvals ({}):", pending.len());
                for row in pending {
                    println!(
                        "  {}  {}  {}  expires {}",
                        row.approval_id,
                        row.tool_id,
                        row.scope,
                        row.expires_at.to_rfc3339_utc()
                    );
                }
            }
            exit::OK
        }
        Err(error) => fail(args.json, &error),
    })
}

pub fn decide(args: RuntimeArgs, approval_id: String, deny: bool, reason: Option<String>) -> i32 {
    with_runtime(&args, |runtime| {
        match runtime
            .tools
            .decide_approval(&approval_id, !deny, reason.as_deref())
        {
            Ok(decision) => {
                if args.json {
                    print_json(
                        true,
                        &json!({
                            "approval_id": decision.approval_id,
                            "approved": decision.approved,
                            "decision_id": decision.decision_id,
                        }),
                    );
                } else if decision.approved {
                    println!("Approved {approval_id}");
                } else {
                    println!("Denied {approval_id}");
                }
                exit::OK
            }
            Err(error) => fail(args.json, &error),
        }
    })
}

#[allow(clippy::too_many_arguments)]
pub fn task(
    args: RuntimeArgs,
    prompt: String,
    session: Option<String>,
    verify: Option<String>,
    resume_operation: Option<String>,
    turn: Option<String>,
) -> i32 {
    with_runtime(&args, |runtime| {
        if let Some(code) = ensure_configured(runtime, args.json) {
            return code;
        }
        let session_id =
            match crate::commands::chat::ensure_session(runtime, &args, session.as_deref()) {
                Ok(id) => id,
                Err(code) => return code,
            };
        let verify_command = verify.as_deref().map(parse_command);
        let cancel = CancelToken::new();
        let mut consumer = TaskConsumer::new(args.json);

        // Resume path: an approved operation is executed before the loop
        // continues; the model is never asked to recreate the call.
        if let Some(operation_raw) = resume_operation {
            let operation_id = match OperationId::new(operation_raw) {
                Ok(id) => id,
                Err(error) => {
                    eprintln!("[fail] invalid operation id: {error}");
                    return exit::INVALID;
                }
            };
            let turn_raw = match turn {
                Some(value) => value,
                None => {
                    eprintln!("[fail] --turn is required with --resume-operation");
                    return exit::INVALID;
                }
            };
            let turn_id = match TurnId::new(turn_raw) {
                Ok(id) => id,
                Err(error) => {
                    eprintln!("[fail] invalid turn id: {error}");
                    return exit::INVALID;
                }
            };
            return match runtime.agents.resume_coding(
                &session_id,
                &turn_id,
                &operation_id,
                &args.workspace_root,
                verify_command,
                &mut consumer,
                &cancel,
            ) {
                Ok(report) => {
                    print_report(&report, args.json);
                    exit::OK
                }
                Err(error) => fail(args.json, &error),
            };
        }

        match runtime.agents.coding_task(
            &session_id,
            &prompt,
            &args.workspace_root,
            verify_command,
            None,
            &mut consumer,
            &cancel,
        ) {
            Ok(outcome) => {
                if !args.json {
                    println!();
                }
                let mut code = exit::OK;
                match &outcome.report.outcome {
                    CodingOutcome::Completed { verification, .. } => {
                        if let Some(verification) = verification {
                            print_verification(verification, args.json);
                            if !verification.is_pass() {
                                code = exit::VERIFICATION_FAILED;
                            }
                        }
                    }
                    CodingOutcome::WaitingApproval {
                        operation_id,
                        approval_id,
                    } => {
                        if args.json {
                            print_json(
                                true,
                                &json!({
                                    "turn_id": outcome.turn_id.as_str(),
                                    "operation_id": operation_id.as_str(),
                                    "approval_id": approval_id,
                                    "status": "WAITING_APPROVAL",
                                }),
                            );
                        } else {
                            println!("Approval required: {approval_id}");
                            println!(
                                "Resume with: wind task --turn {} --resume-operation {} \"...\"",
                                outcome.turn_id, operation_id
                            );
                        }
                        code = exit::APPROVAL_PENDING;
                    }
                    CodingOutcome::Failed { reason } => {
                        if !args.json {
                            eprintln!("[failed] {reason}");
                        }
                        code = exit::INTERNAL;
                    }
                    CodingOutcome::Cancelled => {
                        code = exit::CANCELLED;
                    }
                }
                if args.json {
                    print_json(
                        true,
                        &json!({
                            "turn_id": outcome.turn_id.as_str(),
                            "result": outcome.report.outcome,
                            "tool_calls": outcome.report.tool_calls,
                            "model_calls": outcome.report.model_calls,
                            "duplicate_calls": outcome.report.duplicate_calls,
                            "loop_signals": outcome.report.loop_signals,
                            "duration_ms": outcome.report.duration_ms,
                            "repairs": outcome.report.repairs,
                            "mutations": outcome.report.mutations,
                            "blocked_mutations": outcome.report.blocked_mutations,
                            "stale_evidence_blocks": outcome.report.stale_evidence_blocks,
                            "verification_runs": outcome.report.verification_runs,
                            "verification_cache_hits": outcome.report.verification_cache_hits,
                            "context_tokens": outcome.report.context_tokens,
                        }),
                    );
                }
                code
            }
            Err(error) => fail(args.json, &error),
        }
    })
}

fn print_report(report: &CodingReport, json: bool) {
    if json {
        print_json(
            true,
            &json!({
                "turn_id": report.turn_id.as_str(),
                "tool_calls": report.tool_calls,
                "model_calls": report.model_calls,
                "duplicate_calls": report.duplicate_calls,
                "loop_signals": report.loop_signals,
                "duration_ms": report.duration_ms,
                "outcome": report.outcome,
                "repairs": report.repairs,
                "mutations": report.mutations,
                "blocked_mutations": report.blocked_mutations,
                "stale_evidence_blocks": report.stale_evidence_blocks,
                "verification_runs": report.verification_runs,
                "verification_cache_hits": report.verification_cache_hits,
                "context_tokens": report.context_tokens,
            }),
        );
    } else {
        println!(
            "[coding] {} tool calls, {} model calls, {} duplicates, {} mutations ({} blocked), \
             {} repairs, {} ms",
            report.tool_calls,
            report.model_calls,
            report.duplicate_calls,
            report.mutations,
            report.blocked_mutations,
            report.repairs,
            report.duration_ms
        );
    }
}

fn print_verification(verification: &VerificationResult, json: bool) {
    if json {
        print_json(
            true,
            &serde_json::to_value(verification).unwrap_or_default(),
        );
        return;
    }
    println!("Verification");
    println!("────────────");
    for result in &verification.results {
        println!(
            "{} {} — {}",
            if result.executed && result.passed {
                "✓"
            } else {
                "✗"
            },
            result.criterion_id,
            result.detail
        );
    }
    println!("Result: {:?}", verification.state);
}

fn parse_command(command: &str) -> (String, Vec<String>) {
    let mut parts = command.split_whitespace();
    let executable = parts.next().unwrap_or("").to_string();
    let args = parts.map(str::to_string).collect();
    (executable, args)
}
