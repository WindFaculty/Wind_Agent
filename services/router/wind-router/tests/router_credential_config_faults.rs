//! Credential-resolution and configuration faults.
//!
//! Two failure surfaces that never reach a provider at all, and so were
//! invisible to every fault test that swaps out only the provider:
//!
//! * **Startup.** `WIND_ROUTER_CONFIG` is parsed before the listener binds. A
//!   typo in a field name, a truncated file, or an unparseable bind address must
//!   stop the process with a non-zero status. The dangerous alternative is a
//!   router that starts, looks healthy, and quietly ignores the setting the
//!   operator believed they applied.
//! * **Credential resolution.** `secret_ref: env://NAME` is resolved per
//!   dispatch. A variable that is unset, or set to the empty string, must fail
//!   the request with a typed error — never a panic, never an empty bearer
//!   header sent to the provider.
//!
//! The fail-closed rule under test is the one `production/schema.rs` states for
//! every layer: a misspelled key is a startup error naming the field, never a
//! setting that parses and does nothing.

#![allow(clippy::result_large_err)]

mod support;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::json;
use support::{create_request, free_port, router_binary, wait_until, ChildRouter, FaultMode, FaultServer};
use wind_router::RequestState;

const MODEL: &str = "openrouter/stealth/union-alpha";

// ---------------------------------------------------------------------------
// Startup
// ---------------------------------------------------------------------------

/// Start the binary and require it to exit non-zero on its own.
///
/// Nothing is asserted about the message: the point is that a bad
/// configuration is fatal, loudly, rather than a router that boots anyway.
fn assert_refuses_to_start(config: &Path, label: &str, envs: &[(&str, String)]) {
    let mut command = Command::new(router_binary());
    command
        .env(
            "WIND_ROUTER_ADDR",
            format!("127.0.0.1:{}", free_port()),
        )
        .env("WIND_ROUTER_TOKEN", "cfg-test-token")
        .env("WIND_ROUTER_DB", config.with_extension("db"))
        .env("WIND_ROUTER_CONFIG", config)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (name, value) in envs {
        command.env(name, value);
    }
    let mut child = command.spawn().expect("spawn wind-router");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        match child.try_wait().expect("poll wind-router") {
            Some(status) => {
                assert!(
                    !status.success(),
                    "{label}: the router started anyway on a configuration it should have rejected"
                );
                return;
            }
            None if std::time::Instant::now() > deadline => {
                let _ = child.kill();
                panic!("{label}: the router neither started nor exited — it is hanging at startup");
            }
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// A config that is not valid JSON must stop the process.
#[test]
fn a_config_that_is_not_json_stops_the_process() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("router.json");
    std::fs::write(&config, "{ \"providers\": [ { \"id\": ").unwrap();
    assert_refuses_to_start(&config, "truncated json", &[("P02_TEST_KEY", "k".into())]);
}

/// `deny_unknown_fields` on every layer: a misspelled key is a startup error
/// naming the field, never a setting that parses and does nothing.
#[test]
fn a_misspelled_config_field_stops_the_process() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("router.json");
    std::fs::write(
        &config,
        json!({
            "providers": [{
                "id": "openrouter-main",
                "provider": "openrouter",
                "protocol": "openrouter",
                "endpoint": "http://127.0.0.1:1/v1",
                "credential_ref": "env://P02_TEST_KEY",
                "model": MODEL,
                "connect_timeout_mss": 5000
            }]
        })
        .to_string(),
    )
    .unwrap();
    assert_refuses_to_start(
        &config,
        "misspelled connect_timeout_mss",
        &[("P02_TEST_KEY", "k".into())],
    );
}

/// A field of the wrong type is equally fatal rather than coerced.
#[test]
fn a_config_field_of_the_wrong_type_stops_the_process() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("router.json");
    std::fs::write(
        &config,
        json!({
            "providers": [{
                "id": "openrouter-main",
                "provider": "openrouter",
                "protocol": "openrouter",
                "endpoint": "http://127.0.0.1:1/v1",
                "credential_ref": "env://P02_TEST_KEY",
                "model": MODEL,
                "connect_timeout_ms": "not a number"
            }]
        })
        .to_string(),
    )
    .unwrap();
    assert_refuses_to_start(
        &config,
        "connect_timeout_ms as a string",
        &[("P02_TEST_KEY", "k".into())],
    );
}

/// A config path that does not exist must not fall back to the scripted
/// backend — that would silently serve a different provider than configured.
#[test]
fn a_missing_config_path_stops_the_process() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("does-not-exist.json");
    assert_refuses_to_start(&config, "missing config", &[("P02_TEST_KEY", "k".into())]);
}

/// A config path pointing at a directory is a mistake, not an empty config.
#[test]
fn a_config_path_that_is_a_directory_stops_the_process() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("a-directory");
    std::fs::create_dir_all(&config).unwrap();
    assert_refuses_to_start(
        &config,
        "config path is a directory",
        &[("P02_TEST_KEY", "k".into())],
    );
}

/// A bind address the runtime cannot parse is fatal.
#[test]
fn an_unparseable_bind_address_stops_the_process() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("router.json");
    std::fs::write(&config, "{}").unwrap();
    let mut command = Command::new(router_binary());
    command
        .env("WIND_ROUTER_ADDR", "not-an-address")
        .env("WIND_ROUTER_DB", dir.path().join("router.db"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = command.spawn().expect("spawn wind-router");
    let status = child.wait().expect("wind-router must exit");
    assert!(
        !status.success(),
        "an unparseable WIND_ROUTER_ADDR must stop the process"
    );
}

// ---------------------------------------------------------------------------
// Credential resolution
// ---------------------------------------------------------------------------

/// A config whose credential points at a variable the operator never exported.
fn config_with_secret_ref(dir: &Path, endpoint: &str, secret_ref: &str) -> PathBuf {
    let config = json!({
        "service": {
            "timeouts": {
                "attempt_timeout_ms": 6000,
                "first_meaningful_event_timeout_ms": 3000,
                "stream_idle_timeout_ms": 3000
            }
        },
        "providers": [{
            "id": "openrouter-main",
            "provider": "openrouter",
            "protocol": "openrouter",
            "endpoint": endpoint,
            "credential_ref": secret_ref,
            "model": MODEL,
            "connect_timeout_ms": 5000,
            "first_token_timeout_ms": 3000,
            "idle_timeout_ms": 3000,
            "overall_timeout_ms": 6000,
            "max_output_tokens": 128
        }],
        "credentials": [{
            "credential_id": "cred-absent",
            "secret_ref": secret_ref,
            "provider_id": "openrouter",
            "quota_group": "absent:test"
        }],
        "access": {
            "mode": "authorized_paid_fallback",
            "unknown_model_policy": "deny",
            "authorized_paid_models": [
                {"provider": "openrouter", "model": "openai/gpt-5.1", "enabled": true}
            ]
        },
        "budget": {"cap_usd": 5.0, "max_inflight": 2}
    });
    let path = dir.join("router.json");
    std::fs::write(&path, serde_json::to_string_pretty(&config).unwrap()).unwrap();
    path
}

fn drive_with_config(id: &str, config: &Path, envs: &[(&str, String)]) -> wind_router::RequestStatusResponse {
    let dir = tempfile::tempdir().expect("tempdir");
    let _ = &dir;
    let db = config.with_extension("db");
    let router = ChildRouter::spawn(&db, config, envs);
    let admin = router.admin();
    admin
        .submit(&create_request(id, MODEL, 1000, 128, None))
        .expect("submit accepted");
    wait_until(
        Duration::from_secs(30),
        || {
            let status = admin.status(id).unwrap();
            status.state.is_terminal().then_some(status)
        },
        "the unresolvable credential to fail the request",
    )
    .unwrap_or_else(|error| panic!("{id}: {error}"))
}

/// A secret that cannot be resolved must fail the request with a typed error,
/// and must never be sent to the provider as an empty or literal bearer.
#[test]
fn a_secret_reference_to_an_unset_variable_fails_without_calling_the_provider() {
    let dir = tempfile::tempdir().unwrap();
    let server = FaultServer::start(FaultMode::Success {
        text: "should never arrive".to_string(),
        cost: None,
    });
    let config = config_with_secret_ref(
        dir.path(),
        &server.endpoint(),
        "env://WIND_ROUTER_ABSENT_SECRET",
    );
    let status = drive_with_config("absent-secret", &config, &[]);

    assert_eq!(status.state, RequestState::Failed, "{status:?}");
    assert!(
        status.error.is_some(),
        "an unresolvable secret must end with a typed error: {status:?}"
    );
    assert_eq!(
        server.hits(),
        0,
        "the provider must never be contacted with an unresolvable credential"
    );
    assert!(
        status.final_response.is_none(),
        "no content may be invented when the credential is missing"
    );
}

/// An exported-but-empty variable is a different failure from an absent one,
/// and is what an operator actually hits after `export KEY=`. It must not
/// become an empty bearer token on the wire.
#[test]
fn an_empty_secret_fails_without_sending_an_empty_bearer() {
    let dir = tempfile::tempdir().unwrap();
    let server = FaultServer::start(FaultMode::Success {
        text: "should never arrive".to_string(),
        cost: None,
    });
    let config = config_with_secret_ref(
        dir.path(),
        &server.endpoint(),
        "env://WIND_ROUTER_EMPTY_SECRET",
    );
    let status = drive_with_config(
        "empty-secret",
        &config,
        &[("WIND_ROUTER_EMPTY_SECRET", String::new())],
    );

    assert_eq!(status.state, RequestState::Failed, "{status:?}");
    assert_eq!(
        server.hits(),
        0,
        "an empty credential must be rejected before the request leaves the router"
    );
}
