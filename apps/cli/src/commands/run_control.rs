use crate::exit;
use crate::runtime_support::{print_json, RuntimeArgs};
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use wind_runtime::control::{
    Backoff, ControlClient, ControlClientError, PipeOptions, PipeTransport,
};
use wind_runtime::{CodingExecutionView, ErrorCode};

pub(crate) const CONTROL_CHANNEL: &str = "default";
const CONTROL_CONNECT_TIMEOUT_MS: u64 = 50;
const CONTROL_POLL_INTERVAL_MS: u64 = 20;
const CONTROL_POLL_TIMEOUT_MS: u64 = 86_400_000;

pub(crate) enum ControlProbeResult {
    Ready(ControlClient<PipeTransport>),
    Unavailable(String),
    HealthError(ControlClientError),
}

pub(crate) fn probe_control() -> ControlProbeResult {
    let options = PipeOptions::default()
        .with_client_timeout(Duration::from_millis(CONTROL_CONNECT_TIMEOUT_MS));
    let transport = match PipeTransport::connect(CONTROL_CHANNEL, options) {
        Ok(transport) => transport,
        Err(error) => return ControlProbeResult::Unavailable(error.to_string()),
    };
    let mut client = ControlClient::new(transport).with_backoff(Backoff {
        base: Duration::from_millis(10),
        max: Duration::from_millis(50),
        max_attempts: 2,
    });
    match client.health() {
        Ok(_) => ControlProbeResult::Ready(client),
        Err(error) => ControlProbeResult::HealthError(error),
    }
}

pub(crate) fn run_control(
    args: &RuntimeArgs,
    prompt: &str,
    session: Option<&str>,
    idempotency_key: Option<&str>,
    cancel_after_ms: Option<u64>,
    verify: Option<&str>,
    mut client: ControlClient<PipeTransport>,
) -> i32 {
    let verify_plan = verify.map(crate::commands::tooling::parse_command);
    let verify_args = verify_plan
        .as_ref()
        .map(|(_, args)| args.iter().map(String::as_str).collect::<Vec<&str>>());
    let verify_for_client = match (verify_plan.as_ref(), verify_args.as_ref()) {
        (Some((command, _)), Some(args)) => Some((command.as_str(), args.as_slice())),
        _ => None,
    };
    let key = idempotency_key.map(str::to_owned).unwrap_or_else(|| {
        stable_run_key(
            args.workspace_root.to_string_lossy().as_ref(),
            session,
            prompt,
            verify,
        )
    });
    let workspace = args.workspace_root.to_string_lossy().into_owned();
    let accepted = match session {
        Some(session_id) => client.execute_task(session_id, prompt, verify_for_client, &key),
        None => client.mission_submit(Some(&workspace), prompt, verify_for_client, &key),
    };
    let accepted = match accepted {
        Ok(accepted) => accepted,
        Err(error) => return report_control_error(args.json, &error),
    };
    let operation_id = match parse_operation_id(&accepted) {
        Ok(operation_id) => operation_id,
        Err(error) => return report_control_error(args.json, &error),
    };
    match poll_execution(&mut client, &operation_id, cancel_after_ms) {
        Ok(view) => render_control_execution(&view, args.json),
        Err(error) => report_control_error(args.json, &error),
    }
}

fn stable_run_key(
    workspace: &str,
    session: Option<&str>,
    prompt: &str,
    verify: Option<&str>,
) -> String {
    let mut hash = 0xcbf29ce484222325u64;
    for part in [Some(workspace), session, Some(prompt), verify]
        .into_iter()
        .flatten()
    {
        for byte in part.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("wind-run-{hash:016x}")
}

fn parse_operation_id(value: &Value) -> Result<String, ControlClientError> {
    value
        .get("operation_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            ControlClientError::Encoding("control acceptance is missing operation_id".to_string())
        })
}

fn poll_execution(
    client: &mut ControlClient<PipeTransport>,
    operation_id: &str,
    cancel_after_ms: Option<u64>,
) -> Result<CodingExecutionView, ControlClientError> {
    let started = Instant::now();
    let deadline = started + Duration::from_millis(CONTROL_POLL_TIMEOUT_MS);
    let mut cancel_sent = false;
    loop {
        let view = client.get_execution(operation_id)?;
        if should_stop_polling(&view.state) {
            return Ok(view);
        }
        if !cancel_sent
            && cancel_after_ms.is_some_and(|ms| started.elapsed() >= Duration::from_millis(ms))
        {
            let cancel_key = format!("wind-run-cancel-{operation_id}");
            client.cancel_execution(
                operation_id,
                Some("wind run --cancel-after-ms"),
                &cancel_key,
            )?;
            cancel_sent = true;
        }
        if Instant::now() >= deadline {
            return Err(ControlClientError::Encoding(format!(
                "execution {operation_id} remained in {}",
                view.state
            )));
        }
        std::thread::sleep(Duration::from_millis(CONTROL_POLL_INTERVAL_MS));
    }
}

fn is_terminal_execution_state(state: &str) -> bool {
    matches!(state, "COMPLETED" | "FAILED" | "CANCELLED")
}

fn should_stop_polling(state: &str) -> bool {
    is_terminal_execution_state(state)
        || matches!(state, "WAITING_APPROVAL" | "NEEDS_RECONCILIATION")
}

fn execution_exit_code(state: &str, verification_failed: bool) -> i32 {
    match state {
        "COMPLETED" if verification_failed => exit::VERIFICATION_FAILED,
        "COMPLETED" => exit::OK,
        "WAITING_APPROVAL" => exit::APPROVAL_PENDING,
        "CANCELLED" => exit::CANCELLED,
        "FAILED" if verification_failed => exit::VERIFICATION_FAILED,
        "FAILED" => exit::INTERNAL,
        _ => exit::INTERNAL,
    }
}

fn verification_failed(result: Option<&Value>) -> bool {
    result
        .and_then(|value| value.get("verification"))
        .and_then(|value| value.get("state"))
        .and_then(Value::as_str)
        .is_some_and(|state| state != "PASSED")
}

fn render_control_execution(view: &CodingExecutionView, json_output: bool) -> i32 {
    let verification_failed = verification_failed(view.result.as_ref());
    let code = execution_exit_code(&view.state, verification_failed);
    if json_output {
        print_json(true, &control_execution_json(view));
    } else {
        print_control_execution_human(view, verification_failed);
    }
    code
}

fn control_execution_json(view: &CodingExecutionView) -> Value {
    let mut value = serde_json::to_value(view).unwrap_or(Value::Null);
    if let Value::Object(object) = &mut value {
        object.insert("status".to_string(), Value::String(view.state.clone()));
        if let Some(result) = &view.result {
            object.insert("delivery".to_string(), result.clone());
            if let Some(verification) = result.get("verification") {
                object.insert("verification".to_string(), verification.clone());
            }
            if let Some(failure) = result.get("failure") {
                object.insert("failure".to_string(), failure.clone());
            }
            if let Some(approval_id) = approval_id(result) {
                object.insert(
                    "approval_id".to_string(),
                    Value::String(approval_id.to_string()),
                );
            }
        }
    }
    value
}

fn approval_id(delivery: &Value) -> Option<&str> {
    delivery
        .get("approval_id")
        .or_else(|| {
            delivery
                .get("report")?
                .get("outcome")?
                .get("WaitingApproval")?
                .get("approval_id")
        })
        .and_then(Value::as_str)
}

fn print_control_execution_human(view: &CodingExecutionView, verification_failed: bool) {
    let delivery = view.result.as_ref();
    match view.state.as_str() {
        "WAITING_APPROVAL" => {
            let approval = delivery.and_then(approval_id).unwrap_or("unknown");
            println!("Approval required: {approval}");
            println!(
                "[control] state=WAITING_APPROVAL operation={} turn={}",
                view.operation_id, view.turn_id
            );
        }
        "CANCELLED" => {
            eprintln!(
                "[cancelled] state=CANCELLED operation={} turn={}",
                view.operation_id, view.turn_id
            );
        }
        "COMPLETED" => {
            println!(
                "[done] state=COMPLETED operation={} session={} turn={}",
                view.operation_id, view.session_id, view.turn_id
            );
            if let Some(state) = delivery
                .and_then(|value| value.get("verification"))
                .and_then(|value| value.get("state"))
                .and_then(Value::as_str)
            {
                println!("[verification] {state}");
            }
            print_changed_files(delivery);
        }
        "FAILED" | "NEEDS_RECONCILIATION" => {
            let failure = view
                .failure
                .as_deref()
                .or_else(|| {
                    delivery
                        .and_then(|value| value.get("failure"))
                        .and_then(Value::as_str)
                })
                .unwrap_or("execution failed");
            eprintln!(
                "[failed] state={} operation={} turn={}: {}",
                view.state, view.operation_id, view.turn_id, failure
            );
            if verification_failed {
                eprintln!("[verification] FAILED");
            }
            print_changed_files(delivery);
        }
        other => {
            eprintln!(
                "[control] state={other} operation={} turn={}",
                view.operation_id, view.turn_id
            );
        }
    }
}

fn print_changed_files(delivery: Option<&Value>) {
    let Some(files) = delivery
        .and_then(|value| value.get("patch"))
        .and_then(|value| value.get("files"))
        .and_then(Value::as_array)
    else {
        return;
    };
    for file in files {
        let path = file.get("path").and_then(Value::as_str).unwrap_or("?");
        let change = file
            .get("change")
            .and_then(Value::as_str)
            .unwrap_or("changed");
        println!("[changed] {change} {path}");
    }
}

pub(crate) fn report_control_error(json_output: bool, error: &ControlClientError) -> i32 {
    if json_output {
        print_json(
            true,
            &json!({
                "status": "error",
                "error": control_error_value(error),
            }),
        );
    } else {
        eprintln!("[wind-run] control error: {error}");
    }
    exit_for_control_error(error)
}

fn control_error_value(error: &ControlClientError) -> Value {
    match error {
        ControlClientError::Rejected(runtime) => json!({
            "code": runtime.code.as_str(),
            "message": runtime.message_safe,
            "retryable": runtime.retryable,
            "correlation_id": runtime.correlation_id,
        }),
        other => json!({
            "code": "CLIENT_ERROR",
            "message": other.to_string(),
        }),
    }
}

fn exit_for_control_error(error: &ControlClientError) -> i32 {
    let ControlClientError::Rejected(runtime) = error else {
        return exit::INTERNAL;
    };
    match runtime.code {
        ErrorCode::InvalidCommand
        | ErrorCode::NotFound
        | ErrorCode::CapabilityUnsupported
        | ErrorCode::ContextOverflow
        | ErrorCode::ProviderAuthentication => exit::INVALID,
        ErrorCode::InvalidTransition
        | ErrorCode::TurnAlreadyActive
        | ErrorCode::SessionTerminal
        | ErrorCode::TaskAlreadyClaimed
        | ErrorCode::VersionConflict
        | ErrorCode::IdempotencyPayloadMismatch
        | ErrorCode::PreconditionMismatch => exit::CONFLICT,
        ErrorCode::PathOutsideWorkspace | ErrorCode::WorkspaceUnresolved => exit::WORKSPACE_ERROR,
        ErrorCode::PolicyDenied | ErrorCode::ApprovalDenied => exit::POLICY_DENIED,
        ErrorCode::ApprovalExpired => exit::APPROVAL_PENDING,
        ErrorCode::Cancelled => exit::CANCELLED,
        _ => exit::INTERNAL,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_run_key_is_deterministic_and_scoped() {
        let first = stable_run_key("workspace", None, "goal", None);
        let second = stable_run_key("workspace", None, "goal", None);
        assert_eq!(first, second);
        assert_ne!(
            first,
            stable_run_key("workspace", Some("ses_a"), "goal", None)
        );
        assert_ne!(first, stable_run_key("workspace", None, "other", None));
        assert!(first.starts_with("wind-run-"));
    }

    #[test]
    fn operation_id_parser_requires_a_non_empty_string() {
        assert_eq!(
            parse_operation_id(&json!({"operation_id": "cex_1"})).unwrap(),
            "cex_1"
        );
        assert!(parse_operation_id(&json!({})).is_err());
        assert!(parse_operation_id(&json!({"operation_id": ""})).is_err());
    }

    #[test]
    fn poll_stops_at_terminal_waiting_and_reconciliation_states() {
        for state in [
            "COMPLETED",
            "FAILED",
            "CANCELLED",
            "WAITING_APPROVAL",
            "NEEDS_RECONCILIATION",
        ] {
            assert!(should_stop_polling(state), "{state}");
        }
        for state in ["QUEUED", "RUNNING", "CANCEL_REQUESTED"] {
            assert!(!should_stop_polling(state), "{state}");
        }
    }

    #[test]
    fn execution_states_map_to_frozen_exit_codes() {
        assert_eq!(execution_exit_code("COMPLETED", false), exit::OK);
        assert_eq!(
            execution_exit_code("COMPLETED", true),
            exit::VERIFICATION_FAILED
        );
        assert_eq!(execution_exit_code("WAITING_APPROVAL", false), 11);
        assert_eq!(execution_exit_code("CANCELLED", false), 12);
        assert_eq!(execution_exit_code("FAILED", false), 70);
        assert_eq!(execution_exit_code("FAILED", true), 13);
    }

    #[test]
    fn verification_state_drives_failure_mapping() {
        assert!(!verification_failed(Some(&json!({
            "verification": {"state": "PASSED"}
        }))));
        assert!(verification_failed(Some(&json!({
            "verification": {"state": "FAILED"}
        }))));
        assert!(!verification_failed(Some(&json!({}))));
    }
}
