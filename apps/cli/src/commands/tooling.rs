//! G04 CLI commands: `wind tools`, `wind approvals`, `wind approve` and
//! `wind task` (coding loop). Thin clients over the durable runtime.

use crate::exit;
use crate::runtime_support::{ensure_configured, open_runtime, print_json, RuntimeArgs};
use serde_json::{json, Value};
use std::io::{IsTerminal, Write};
use wind_runtime::{
    AppError, CancelToken, CodingOutcome, CodingReport, ConsumeOutcome, GatewayConsumer,
    ModelStreamEvent, OperationId, ProviderError, SessionId, TurnId, TurnState, VerificationResult,
    WindRuntime,
};

/// Coarse step categories of a coding turn (`wind_agent_v4.md`, PHASE 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    None,
    Inspecting,
    Planning,
    Editing,
    Verifying,
}

impl Stage {
    fn label(self) -> &'static str {
        match self {
            Stage::None => "",
            Stage::Inspecting => "Inspecting workspace",
            Stage::Planning => "Planning",
            Stage::Editing => "Editing",
            Stage::Verifying => "Verifying",
        }
    }
}

/// Read-only inspection tools (PHASE 7 rendering categories).
fn classify_tool(tool_name: &str) -> Stage {
    match tool_name {
        "read_file" | "read_files" | "read_symbol" | "search_files" | "grep_text"
        | "find_symbol" | "find_definition" | "find_references" | "callers" | "callees"
        | "dependency_path" | "find_tests" | "repository_tree" | "diagnostics"
        | "preview_patch" | "verify_diff" | "git_status" | "git_diff" => Stage::Inspecting,
        _ => Stage::Editing,
    }
}

/// Human one-liner for a tool call; never the raw JSON blob.
fn describe_action(tool_name: &str, arguments: &Value) -> String {
    let path = arguments
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    match tool_name {
        "read_file" | "read_symbol" if !path.is_empty() => format!("read {path}"),
        "read_files" => {
            let count = arguments
                .get("paths")
                .and_then(Value::as_array)
                .map(|paths| paths.len())
                .unwrap_or(1);
            format!("read {count} file(s)")
        }
        "grep_text" => {
            let query = arguments
                .get("pattern")
                .or_else(|| arguments.get("query"))
                .and_then(Value::as_str)
                .unwrap_or("...");
            format!("search {query}")
        }
        "search_files" => {
            let query = arguments
                .get("query")
                .or_else(|| arguments.get("pattern"))
                .and_then(Value::as_str)
                .unwrap_or("...");
            format!("search {query}")
        }
        "find_symbol" | "find_definition" | "find_references" | "read_symbol" => {
            let name = arguments
                .get("name")
                .or_else(|| arguments.get("symbol"))
                .and_then(Value::as_str)
                .unwrap_or(&path);
            if name.is_empty() {
                tool_name.to_string()
            } else {
                format!("{tool_name} {name}")
            }
        }
        "repository_tree" => {
            if path.is_empty() {
                "repository tree".to_string()
            } else {
                format!("list {path}")
            }
        }
        // P1.1: this used to branch on a `create` argument. That argument is no
        // longer part of the write_file contract (`create` was advertised by
        // three schemas and read by none), so branching on it here described an
        // intent the tool could not act on. The caller's arguments alone cannot
        // say whether the write creates or replaces -- that is only known after
        // the precondition check -- so the label states what is certain.
        "write_file" => format!("wrote {path}"),
        "edit_file" => format!("edited {path}"),
        "apply_patch" => format!("patched {path}"),
        "exec" => {
            let executable = arguments
                .get("executable")
                .and_then(Value::as_str)
                .unwrap_or("exec");
            let args = arguments
                .get("args")
                .and_then(Value::as_array)
                .map(|args| {
                    args.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_default();
            format!("exec {executable} {args}").trim_end().to_string()
        }
        _ if !path.is_empty() => format!("{tool_name} {path}"),
        _ => tool_name.to_string(),
    }
}

/// Renders streaming model events as clean coding steps for a coding task.
pub(crate) struct TaskConsumer {
    json: bool,
    stage: Stage,
    dangling_text: bool,
}

impl TaskConsumer {
    pub(crate) fn new(json: bool) -> Self {
        Self {
            json,
            stage: Stage::None,
            dangling_text: false,
        }
    }

    fn finish_line(&mut self) {
        if self.dangling_text {
            println!();
            self.dangling_text = false;
        }
    }

    fn ensure_stage(&mut self, stage: Stage) {
        if self.json || self.stage == stage {
            return;
        }
        self.finish_line();
        if self.stage != Stage::None {
            println!();
        }
        println!("● {}", stage.label());
        self.stage = stage;
    }

    /// Public entry point for the `Verifying` stage, printed before the
    /// deterministic verification result is summarized.
    pub(crate) fn ensure_verifying(&mut self) {
        self.ensure_stage(Stage::Verifying);
    }

    fn tool_action(&mut self, tool_name: &str, arguments: &Value) {
        if self.json {
            return;
        }
        self.ensure_stage(classify_tool(tool_name));
        self.finish_line();
        println!("  {}", describe_action(tool_name, arguments));
    }
}

impl GatewayConsumer for TaskConsumer {
    fn on_event(&mut self, event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError> {
        // Machine mode: never emit human phase indicators; the final result is
        // a single valid JSON document emitted by the caller.
        if self.json {
            return Ok(ConsumeOutcome::Continue);
        }
        match event {
            ModelStreamEvent::Started { .. } => self.finish_line(),
            ModelStreamEvent::TextDelta { text } => {
                if self.stage == Stage::None {
                    self.ensure_stage(Stage::Planning);
                }
                print!("{text}");
                let _ = std::io::stdout().flush();
                self.dangling_text = true;
            }
            ModelStreamEvent::ToolCallCompleted {
                tool_name,
                arguments,
                ..
            } => self.tool_action(tool_name, arguments),
            ModelStreamEvent::Error { error } => {
                self.finish_line();
                eprintln!("[model-error] {error}");
            }
            _ => {}
        }
        Ok(ConsumeOutcome::Continue)
    }
}

fn fail(json: bool, error: &AppError) -> i32 {
    crate::runtime_support::report_error(json, error)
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
        let session_id = match crate::commands::chat::ensure_session(
            runtime,
            &args,
            session.as_deref(),
            false,
        ) {
            Ok(id) => id,
            Err(code) => return code,
        };
        let verify_command = verify.as_deref().map(parse_command);
        let cancel = CancelToken::new();
        let _console = wind_runtime::ConsoleCancellation::new(&cancel).ok();
        let mut consumer = TaskConsumer::new(args.json);
        // PHASE 8: only prompt for approval when a human is attached to stdin
        // and machine mode is off; CI/piped runners never block.
        let is_interactive = !args.json && std::io::stdin().is_terminal();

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
            let report = match runtime.agents.resume_coding(
                &session_id,
                &turn_id,
                &operation_id,
                &args.workspace_root,
                verify_command.clone(),
                &mut consumer,
                &cancel,
            ) {
                Ok(report) => report,
                Err(error) => return fail(args.json, &error),
            };
            return drive_outcome(
                runtime,
                &args,
                &session_id,
                report,
                verify_command,
                verify.as_deref(),
                is_interactive,
                &mut consumer,
                &cancel,
            );
        }

        let report = match runtime.agents.coding_task(
            &session_id,
            &prompt,
            &args.workspace_root,
            verify_command.clone(),
            None,
            &mut consumer,
            &cancel,
        ) {
            Ok(outcome) => outcome.report,
            Err(error) => return fail(args.json, &error),
        };
        drive_outcome(
            runtime,
            &args,
            &session_id,
            report,
            verify_command,
            verify.as_deref(),
            is_interactive,
            &mut consumer,
            &cancel,
        )
    })
}

/// Drive a coding report to its terminal state, resolving any interactive
/// approval gate by resuming the loop in place (PHASE 8).
#[allow(clippy::too_many_arguments)]
pub(crate) fn drive_outcome(
    runtime: &WindRuntime,
    args: &RuntimeArgs,
    session_id: &SessionId,
    mut report: CodingReport,
    verify_command: Option<(String, Vec<String>)>,
    verify_display: Option<&str>,
    is_interactive: bool,
    consumer: &mut TaskConsumer,
    cancel: &CancelToken,
) -> i32 {
    loop {
        match report.outcome.clone() {
            CodingOutcome::WaitingApproval {
                operation_id,
                approval_id,
            } => {
                if args.json {
                    print_json(
                        true,
                        &json!({
                            "turn_id": report.turn_id.as_str(),
                            "operation_id": operation_id.as_str(),
                            "approval_id": approval_id,
                            "status": "WAITING_APPROVAL",
                        }),
                    );
                    return exit::APPROVAL_PENDING;
                }
                if !is_interactive {
                    // No TTY: report and exit immediately, never block on input.
                    println!("Approval required: {approval_id}");
                    println!(
                        "Resume with: wind task --turn {} --resume-operation {} \"...\"",
                        report.turn_id, operation_id
                    );
                    return exit::APPROVAL_PENDING;
                }
                if !prompt_approval(runtime, session_id, &approval_id) {
                    println!("Denied: {approval_id}");
                    return exit::POLICY_DENIED;
                }
                let turn_id = report.turn_id.clone();
                report = match runtime.agents.resume_coding(
                    session_id,
                    &turn_id,
                    &operation_id,
                    &args.workspace_root,
                    verify_command.clone(),
                    consumer,
                    cancel,
                ) {
                    Ok(report) => report,
                    Err(error) => return fail(args.json, &error),
                };
            }
            CodingOutcome::Completed { verification, .. } => {
                return present_completed(
                    &report,
                    verification.as_ref(),
                    verify_display,
                    args.json,
                    consumer,
                );
            }
            CodingOutcome::Failed { reason } => {
                if args.json {
                    print_report(&report, true);
                } else {
                    eprintln!("[failed] {reason}");
                }
                return exit::INTERNAL;
            }
            CodingOutcome::Cancelled => {
                if args.json {
                    print_report(&report, true);
                }
                return exit::CANCELLED;
            }
            // P2.4: third tone. The work did not fail and nothing cancelled it;
            // the turn left. `exit::CONFLICT` for the same reason as
            // `chat.rs:496-499` — `docs/contracts/errors.md` §4 freezes the exit
            // mapping, so a turn already in a different terminal state is filed
            // as a conflict, not as an internal error.
            CodingOutcome::Aborted {
                reason,
                terminal_state,
            } => {
                if args.json {
                    print_report(&report, true);
                } else {
                    eprintln!(
                        "[aborted] turn={} terminal_state={}: {reason}",
                        report.turn_id.as_str(),
                        terminal_state.as_str(),
                    );
                }
                return match terminal_state {
                    TurnState::Cancelled => exit::CANCELLED,
                    _ => exit::CONFLICT,
                };
            }
            // P01: another runner holds this turn's lease. The work did not
            // fail and nothing cancelled it — the turn is being run elsewhere,
            // so this is the same conflict tone as `Aborted`, with the owner
            // named instead of a terminal state.
            CodingOutcome::Held { owner } => {
                if args.json {
                    print_report(&report, true);
                } else {
                    eprintln!(
                        "[held] turn={} owned by another runner: {owner}",
                        report.turn_id.as_str(),
                    );
                }
                return exit::CONFLICT;
            }
        }
    }
}

/// Session-scoped approval grants created by the `A` answer. A grant only
/// auto-approves the same (session, tool, scope) triple; it never bypasses the
/// backend's operation-hash, expiry or sandbox checks.
type ApprovalGrants = std::collections::BTreeSet<(String, String, String)>;

/// One interactive approval answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ApprovalChoice {
    /// `Y`: this operation only.
    Once,
    /// `A`: every matching operation in this session.
    Session,
    /// Anything else, including EOF: deny.
    Deny,
}

fn parse_approval_choice(answer: &str) -> ApprovalChoice {
    match answer.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" => ApprovalChoice::Once,
        "a" => ApprovalChoice::Session,
        _ => ApprovalChoice::Deny,
    }
}

fn grant_key(session_id: &str, tool_id: &str, scope: &str) -> (String, String, String) {
    (
        session_id.to_string(),
        tool_id.to_string(),
        scope.to_string(),
    )
}

/// Interactive approval prompt (PHASE 8). Returns `true` when the operation may
/// proceed, `false` when the user denied it. `A` approves for this session
/// only and remains bound to the current operation/hash — it never bypasses
/// the sandbox.
fn prompt_approval(runtime: &WindRuntime, session_id: &SessionId, approval_id: &str) -> bool {
    use std::sync::{Mutex, OnceLock};
    static GRANTS: OnceLock<Mutex<ApprovalGrants>> = OnceLock::new();
    let (tool_id, scope) = pending_approval_details(runtime, approval_id);
    let key = grant_key(session_id.as_str(), &tool_id, &scope);
    let grants = GRANTS.get_or_init(|| Mutex::new(ApprovalGrants::new()));
    if grants.lock().is_ok_and(|rules| rules.contains(&key)) {
        // Redeem this new approval normally: the backend still checks its
        // operation hash, principal, expiry, paths and sandbox policy.
        return runtime
            .tools
            .decide_approval(
                approval_id,
                true,
                Some("session rule: matching tool and scope"),
            )
            .is_ok();
    }
    println!();
    println!("Wind wants to modify:");
    println!("  {tool_id} ({scope})");
    println!();
    println!("Allow?");
    println!("[Y] once");
    println!("[A] allow similar changes this session");
    println!("[N] deny");
    print!("> ");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    let _ = std::io::stdin().read_line(&mut answer);
    match parse_approval_choice(&answer) {
        ApprovalChoice::Once => runtime
            .tools
            .decide_approval(approval_id, true, None)
            .is_ok(),
        ApprovalChoice::Session => {
            let approved = runtime
                .tools
                .decide_approval(approval_id, true, Some("allowed for session"))
                .is_ok();
            if approved && tool_id != "operation" {
                if let Ok(mut rules) = grants.lock() {
                    rules.insert(key);
                }
            }
            approved
        }
        ApprovalChoice::Deny => {
            let _ = runtime
                .tools
                .decide_approval(approval_id, false, Some("denied by user"));
            false
        }
    }
}

/// Best-effort details for the human prompt; the approval id stays the
/// authority even when the row cannot be resolved.
fn pending_approval_details(runtime: &WindRuntime, approval_id: &str) -> (String, String) {
    runtime
        .tools
        .pending_approvals()
        .ok()
        .and_then(|rows| rows.into_iter().find(|row| row.approval_id == approval_id))
        .map(|row| (row.tool_id, row.scope))
        .unwrap_or_else(|| ("operation".to_string(), "workspace".to_string()))
}

/// Terminal presentation for a successful (or verification-failed) coding turn.
fn present_completed(
    report: &CodingReport,
    verification: Option<&VerificationResult>,
    verify_display: Option<&str>,
    json: bool,
    consumer: &mut TaskConsumer,
) -> i32 {
    consumer.finish_line();
    if json {
        print_report(report, true);
        return match verification {
            Some(verification) if !verification.is_pass() => exit::VERIFICATION_FAILED,
            _ => exit::OK,
        };
    }
    let mut code = exit::OK;
    if let Some(verification) = verification {
        consumer.ensure_verifying();
        if let Some(command) = verify_display {
            println!("  {command}");
        }
        if verification.is_pass() {
            println!("  PASS");
        } else {
            println!("  FAIL");
            code = exit::VERIFICATION_FAILED;
        }
        print_verification_summary(verification);
    }
    print_completion_summary(report);
    code
}

fn print_verification_summary(verification: &VerificationResult) {
    let passed = verification
        .results
        .iter()
        .filter(|result| result.executed && result.passed)
        .count();
    println!(
        "  Verification: {:?} ({}/{} criteria)",
        verification.state,
        passed,
        verification.results.len()
    );
}

fn print_completion_summary(report: &CodingReport) {
    println!("✓ Completed");
    println!(
        "  {} tool calls, {} model calls, {} mutations, {} ms",
        report.tool_calls, report.model_calls, report.mutations, report.duration_ms
    );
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

pub(crate) fn parse_command(command: &str) -> (String, Vec<String>) {
    let mut parts = command.split_whitespace();
    let executable = parts.next().unwrap_or("").to_string();
    let args = parts.map(str::to_string).collect();
    (executable, args)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// P1.1: the one-liner must not claim an outcome the tool cannot act on.
    ///
    /// It used to branch on a `create` argument to decide between "create" and
    /// "modified" — an argument no code path read, and one that cannot decide
    /// the question anyway: whether a write creates or replaces is only known
    /// after the precondition check, which happens in the tool, not here.
    ///
    /// The label is pinned from the `path` alone so the claim is exactly what
    /// the caller's arguments support.
    #[test]
    fn the_write_file_one_liner_never_guesses_create_or_replace() {
        let create = json!({"path": "a.txt", "content": "x", "create": true});
        let no_flag = json!({"path": "a.txt", "content": "x"});
        assert_eq!(describe_action("write_file", &create), "wrote a.txt");
        assert_eq!(
            describe_action("write_file", &no_flag),
            describe_action("write_file", &create),
            "the label must not depend on an argument nothing reads"
        );
        for label in [
            describe_action("write_file", &create),
            describe_action("write_file", &no_flag),
        ] {
            assert!(
                !label.starts_with("create ") && !label.starts_with("modified "),
                "the label claims an outcome that is only known inside the tool: {label}"
            );
        }
    }

    /// PHASE 8: `Y` approves once, `A` records a session rule, everything else
    /// (including EOF/empty input) denies.
    #[test]
    fn approval_answers_map_to_once_session_or_deny() {
        assert_eq!(parse_approval_choice("y"), ApprovalChoice::Once);
        assert_eq!(parse_approval_choice(" Y \n"), ApprovalChoice::Once);
        assert_eq!(parse_approval_choice("yes"), ApprovalChoice::Once);
        assert_eq!(parse_approval_choice("A"), ApprovalChoice::Session);
        assert_eq!(parse_approval_choice("n"), ApprovalChoice::Deny);
        assert_eq!(parse_approval_choice(""), ApprovalChoice::Deny);
        assert_eq!(parse_approval_choice("maybe"), ApprovalChoice::Deny);
    }

    /// PHASE 8: an `A` grant is scoped to (session, tool, scope) and never
    /// becomes a global bypass; a different argument hash must re-prompt.
    #[test]
    fn session_grants_never_cross_session_tool_or_arguments() {
        let grants: ApprovalGrants = [grant_key("ses_a", "fs_write", "hash-123")]
            .into_iter()
            .collect();
        assert!(grants.contains(&grant_key("ses_a", "fs_write", "hash-123")));
        assert!(
            !grants.contains(&grant_key("ses_b", "fs_write", "hash-123")),
            "a grant never crosses sessions"
        );
        assert!(
            !grants.contains(&grant_key("ses_a", "process_run", "hash-123")),
            "a grant never crosses tools"
        );
        assert!(
            !grants.contains(&grant_key("ses_a", "fs_write", "hash-456")),
            "a different argument hash must re-prompt"
        );
    }
}
