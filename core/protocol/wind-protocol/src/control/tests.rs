use super::*;
use wind_kernel::RequestId;

fn request(method: ControlMethod, key: Option<&str>) -> ControlRequest {
    ControlRequest {
        request_id: RequestId::new("req-1").unwrap(),
        protocol_version: CURRENT_CONTROL_PROTOCOL_VERSION,
        deadline_ms: None,
        idempotency_key: key.map(|k| IdempotencyKey::new(k).unwrap()),
        method,
        payload: Map::new(),
    }
}

#[test]
fn method_allowlist_roundtrips_and_rejects_unknown() {
    for method in ControlMethod::ALL {
        assert_eq!(ControlMethod::from_str(method.as_str()), Some(method));
    }
    assert_eq!(ControlMethod::from_str("shell_exec"), None);
    assert_eq!(ControlMethod::from_str(""), None);
}

#[test]
fn mutating_methods_require_idempotency() {
    let mut req = request(ControlMethod::EmergencyStop, None);
    assert!(req.validate().is_err());
    req.idempotency_key = Some(IdempotencyKey::new("idem_1").unwrap());
    assert!(req.validate().is_ok());
    // Read methods never require a key.
    assert!(request(ControlMethod::Health, None).validate().is_ok());
}

#[test]
fn task_execute_requires_a_non_empty_goal_and_idempotency() {
    let mut req = request(ControlMethod::TaskExecute, None);
    req.payload
        .insert("task_id".into(), serde_json::json!("ses_abc"));
    // Missing goal and key: refused.
    assert!(req.validate().is_err());
    req.idempotency_key = Some(IdempotencyKey::new("idem_exec").unwrap());
    req.payload.insert("goal".into(), serde_json::json!("   "));
    assert!(req.validate().is_err(), "a blank goal is refused");
    req.payload
        .insert("goal".into(), serde_json::json!("fix the bug"));
    assert!(req.validate().is_ok());
    // A malformed verify plan is refused; a typed one passes.
    req.payload
        .insert("verify".into(), serde_json::json!({"command": ""}));
    assert!(req.validate().is_err());
    req.payload.insert(
        "verify".into(),
        serde_json::json!({"command": "cmd", "args": ["/C", "check.cmd"]}),
    );
    assert!(req.validate().is_ok());
    // TaskCreate is lifecycle only: it never accepts a goal or a hidden
    // execution flag.
    let mut create = request(ControlMethod::TaskCreate, None);
    create
        .payload
        .insert("mode".into(), serde_json::json!("new"));
    create.idempotency_key = Some(IdempotencyKey::new("idem_create").unwrap());
    assert!(create.validate().is_ok());
    create
        .payload
        .insert("goal".into(), serde_json::json!("run it"));
    assert!(create.validate().is_err(), "task_create takes no goal");
    create.payload.remove("goal");
    create
        .payload
        .insert("execute".into(), serde_json::json!(true));
    assert!(
        create.validate().is_err(),
        "the hidden execute flag is gone"
    );
}

#[test]
fn mission_submit_requires_a_non_empty_goal_and_idempotency() {
    let mut submit = request(ControlMethod::MissionSubmit, None);
    // A mutating method without a key is refused.
    assert!(submit.validate().is_err());
    submit.idempotency_key = Some(IdempotencyKey::new("idem_mission").unwrap());
    submit
        .payload
        .insert("goal".into(), serde_json::json!("  "));
    assert!(submit.validate().is_err(), "a blank goal is refused");
    submit
        .payload
        .insert("goal".into(), serde_json::json!("fix the bug"));
    assert!(submit.validate().is_ok());
    // An optional verification plan is typed exactly like task_execute's.
    submit.payload.insert(
        "verify".into(),
        serde_json::json!({"command": "cmd", "args": ["/C", "check.cmd"]}),
    );
    assert!(submit.validate().is_ok());
    submit
        .payload
        .insert("verify".into(), serde_json::json!({"command": ""}));
    assert!(submit.validate().is_err());
}

#[test]
fn agent_message_send_requires_a_text_and_idempotency_key() {
    let mut req = request(ControlMethod::AgentMessageSend, None);
    req.payload
        .insert("task_id".into(), serde_json::json!("ses_abc"));
    req.payload
        .insert("text".into(), serde_json::json!("hello"));
    assert!(req.validate().is_err(), "mutating without a key is refused");
    req.idempotency_key = Some(IdempotencyKey::new("idem_agent_send").unwrap());
    req.payload.remove("text");
    assert!(req.validate().is_err(), "a turn without text is refused");
    req.payload
        .insert("text".into(), serde_json::json!("hello"));
    assert!(req.validate().is_ok());
}

#[test]
fn settings_set_requires_key_and_value_and_needs_no_idempotency_key() {
    let mut req = request(ControlMethod::SettingsSet, None);
    assert!(req.validate().is_err(), "key and value are required");
    req.payload
        .insert("key".into(), serde_json::json!("runtime.model"));
    assert!(req.validate().is_err(), "value is required");
    req.payload.insert(
        "value".into(),
        serde_json::json!("openrouter/openai/gpt-4o-mini"),
    );
    assert!(
        req.validate().is_ok(),
        "settings_set reports what the host can apply and writes nothing durable"
    );
    // Unknown fields stay refused like every other method.
    req.payload.insert("extra".into(), serde_json::json!(1));
    assert!(req.validate().is_err());
}

#[test]
fn version_outside_window_is_rejected() {
    let mut req = request(ControlMethod::Health, None);
    req.protocol_version = 0;
    assert!(matches!(
        req.validate(),
        Err(ContractError::UnsupportedProtocolVersion { .. })
    ));
    req.protocol_version = CURRENT_CONTROL_PROTOCOL_VERSION + 1;
    assert!(req.validate().is_err());
}

#[test]
fn required_and_unknown_fields_are_enforced() {
    let mut req = request(ControlMethod::TaskGet, None);
    assert!(req.validate().is_err());
    req.payload
        .insert("task_id".into(), serde_json::json!("ses_abc"));
    req.payload
        .insert("exec".into(), serde_json::json!("rm -rf"));
    assert!(req.validate().is_err(), "unknown payload field must fail");
}

#[test]
fn response_result_and_error_are_exclusive() {
    let id = RequestId::new("req-2").unwrap();
    let ok = ControlResponse::success(id.clone(), serde_json::json!({"state": "READY"}));
    assert!(ok.validate().is_ok());
    assert_eq!(ok.into_result().unwrap()["state"], "READY");

    let err = ResponseFailure::build(id);
    assert!(err.validate().is_ok());
}

struct ResponseFailure;

impl ResponseFailure {
    fn build(id: RequestId) -> ControlResponse {
        ControlResponse::failure(
            id,
            RuntimeError::new(wind_kernel::ErrorCode::NotFound, "no task", "corr_x"),
        )
    }
}

#[test]
fn deadline_bounds_are_enforced() {
    let mut req = request(ControlMethod::Health, None);
    req.deadline_ms = Some(0);
    assert!(req.validate().is_err());
    req.deadline_ms = Some(MAX_CONTROL_DEADLINE_MS + 1);
    assert!(req.validate().is_err());
    req.deadline_ms = Some(1_000);
    assert!(req.validate().is_ok());
}
