//! Recovery changes response transport, never model, messages or tool effects.
mod support;

use std::time::Duration;
use support::{
    create_request, wait_until, write_router_config, ChildRouter, FaultMode, FaultServer,
};
use wind_router::RequestState;

const MODEL: &str = "openrouter/stealth/union-alpha";

fn exercise(mode: FaultMode, enabled: bool, attempts: usize, expected: RequestState) {
    let dir = tempfile::tempdir().unwrap();
    let server = FaultServer::start(mode);
    let config = write_router_config(
        dir.path(),
        &server.endpoint(),
        MODEL,
        200,
        &dir.path().join("budget.db"),
        5.0,
        4,
        3,
    );
    let mut value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
    value["service"]["dispatch"]["alternate_stream_on_transient"] = enabled.into();
    std::fs::write(&config, serde_json::to_vec(&value).unwrap()).unwrap();
    let router = ChildRouter::spawn(&dir.path().join("router.db"), &config, &[]);
    let admin = router.admin();
    admin
        .submit(&create_request("recovery", MODEL, 1000, 128, None))
        .unwrap();
    let status = wait_until(
        Duration::from_secs(30),
        || {
            let status = admin.status("recovery").unwrap();
            status.state.is_terminal().then_some(status)
        },
        "transport recovery",
    )
    .unwrap();
    assert_eq!(status.state, expected);
    assert_eq!(status.attempts_count as usize, attempts);
    assert_eq!(server.hits(), attempts);
}

#[test]
fn http_504_recovers_with_buffered_json_and_tool_calls() {
    exercise(
        FaultMode::BufferedRecovery {
            fail_buffered_once: false,
        },
        true,
        2,
        RequestState::Succeeded,
    );
}

#[test]
fn buffered_failure_switches_back_to_sse_inside_the_same_attempt_budget() {
    exercise(
        FaultMode::BufferedRecovery {
            fail_buffered_once: true,
        },
        true,
        3,
        RequestState::Succeeded,
    );
}

#[test]
fn committed_stream_is_not_replayed_even_with_transport_recovery_enabled() {
    exercise(
        FaultMode::DropMidStream {
            text: "already visible".into(),
        },
        true,
        1,
        RequestState::Failed,
    );
}

#[test]
fn ambiguous_request_is_not_replayed_even_with_transport_recovery_enabled() {
    exercise(FaultMode::NeverRespond, true, 1, RequestState::Failed);
}
