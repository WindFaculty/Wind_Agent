//! Turn outcome presentation: the human footer, the canonical `--json` report
//! and the exit code for a finished turn.
//! Split out of `chat.rs` so the three renderings of one `TurnRunReport` —
//! human text, machine JSON, process exit — sit next to each other and the
//! command file stays inside the P01 file-size policy.

use crate::exit;
use crate::runtime_support::print_json;
use serde_json::{json, Value};
use wind_runtime::{TurnOutcome, TurnRunReport, TurnState};

use super::chat_ui::option_display;

pub(super) fn print_run_footer(report: &TurnRunReport, json_output: bool) {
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
        TurnOutcome::Aborted {
            request_id,
            terminal_state,
            committed,
            ..
        } => {
            // P2.4: a third tone, and deliberately not the failure tone. The
            // model answered and the answer was fine; the turn had already left
            // by the time it came back. Printing `[failed]` here would blame the
            // request for something the request did not do, and printing
            // `[cancelled]` would blame the canceller for something they did
            // not do either.
            println!();
            eprintln!(
                "[aborted] turn={} request={request_id} terminal_state={} committed={committed}",
                report.turn_id,
                terminal_state.as_str(),
            );
            eprintln!(
                "The turn reached {} before this answer could be recorded, so nothing was saved.",
                terminal_state.as_str(),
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
        TurnOutcome::Aborted {
            request_id,
            terminal_state,
            partial_text,
            committed,
            elapsed_ms,
        } => json!({
            // P2.4: `ABORTED` is not a value `FAILED` was already using, so a
            // machine consumer can tell "the request failed" from "the turn was
            // gone" without parsing a message string.
            "status": "ABORTED",
            "request_id": request_id,
            "terminal_state": terminal_state.as_str(),
            "partial_text": partial_text,
            "elapsed_ms": elapsed_ms,
            "committed": committed,
        }),
        TurnOutcome::Failed {
            request_id,
            error_kind,
            error_code,
            message_safe,
            partial_text,
            committed,
            elapsed_ms,
        } => json!({
            "status": "FAILED",
            "request_id": request_id,
            "error_kind": error_kind,
            "error_code": error_code,
            "message_safe": message_safe,
            "partial_text": partial_text,
            "elapsed_ms": elapsed_ms,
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

pub(super) fn exit_for_turn(report: &TurnRunReport) -> i32 {
    match report.outcome {
        TurnOutcome::Completed { .. } => exit::OK,
        TurnOutcome::Cancelled { .. } => exit::CANCELLED,
        // P2.4: no new exit code. `docs/contracts/errors.md` §4 freezes the
        // mapping at P30 and 70 is reserved for "everything else", which would
        // file a perfectly healthy answer next to a crash. The turn's own
        // terminal state already names the situation, so dispatch on it: a
        // turn cancelled out from under the stream is a cancellation (12); a
        // turn another writer already finished is a conflict (14), the same
        // family `TURN_ALREADY_ACTIVE` and `VERSION_CONFLICT` sit in.
        TurnOutcome::Aborted { terminal_state, .. } => match terminal_state {
            TurnState::Cancelled => exit::CANCELLED,
            _ => exit::CONFLICT,
        },
        TurnOutcome::Failed { .. } => exit::INTERNAL,
    }
}
