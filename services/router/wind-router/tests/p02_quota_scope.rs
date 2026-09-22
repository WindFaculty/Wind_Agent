//! P02 item 6/8 — quota scope identity and effective policy revision.
//!
//! A real `wind-router` process serves three credentials: two share the quota
//! scope `gcp:acct:proj_a`, one owns `gcp:acct:proj_b`. The fault server rate
//! limits only the first key, so the test can prove that a sibling key in the
//! same scope never dodges the shared cooldown while an independent scope keeps
//! dispatching. The second half pins the effective policy revision per request
//! and proves a reload applies to new admissions only.

#![allow(clippy::result_large_err)]

mod support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::json;
use support::{create_request, wait_until, ChildRouter, FaultMode, FaultServer};
use wind_router::{QuotaScope, RequestState};

const FREE_MODEL: &str = "openrouter/stealth/union-alpha";
const PAID_MODEL: &str = "openrouter/openai/gpt-5.1";
const COOLDOWN_MS: u64 = 3000;

fn write_config(dir: &Path, endpoint: &str, ledger: &Path, cooldown_ms: u64) -> PathBuf {
    let config = json!({
        "service": {
            "timeouts": {
                "attempt_timeout_ms": 15000,
                "first_meaningful_event_timeout_ms": 8000,
                "stream_idle_timeout_ms": 8000,
                "transport_cleanup_grace_ms": 1000,
                "min_viable_attempt_budget_ms": 100
            },
            "dispatch": {
                "max_total_attempts": 3,
                "max_attempts_per_key": 1,
                "max_transport_slots": 2,
                "max_pending_requests": 16,
                "retry_max_attempts": 2,
                "retry_base_backoff_ms": 50,
                "retry_max_backoff_ms": 250
            }
        },
        "providers": [
            {
                "id": "openrouter-free",
                "provider": "openrouter",
                "protocol": "openrouter",
                "endpoint": endpoint,
                "credential_ref": "env://P02_KEY_A",
                "model": FREE_MODEL,
                "max_output_tokens": 128
            },
            {
                "id": "openrouter-paid",
                "provider": "openrouter",
                "protocol": "openrouter",
                "endpoint": endpoint,
                "credential_ref": "env://P02_KEY_C",
                "model": PAID_MODEL,
                "max_output_tokens": 128
            }
        ],
        "credentials": [
            {
                "credential_id": "cred-a",
                "secret_ref": "env://P02_KEY_A",
                "provider_id": "openrouter",
                "quota_group": "gcp:acct_1:proj_a",
                "priority": 0,
                "concurrency_limit": 2,
                "allowed_models": [FREE_MODEL]
            },
            {
                "credential_id": "cred-b",
                "secret_ref": "env://P02_KEY_B",
                "provider_id": "openrouter",
                "quota_group": "gcp:acct_1:proj_a",
                "priority": 1,
                "concurrency_limit": 2,
                "allowed_models": [FREE_MODEL]
            },
            {
                "credential_id": "cred-c",
                "secret_ref": "env://P02_KEY_C",
                "provider_id": "openrouter",
                "quota_group": "gcp:acct_1:proj_b",
                "priority": 0,
                "concurrency_limit": 2,
                "allowed_models": [PAID_MODEL]
            }
        ],
        "quota": {
            "default_rate_limit_cooldown_ms": cooldown_ms,
            "max_rate_limit_cooldown_ms": cooldown_ms,
            "auth_quarantine_ms": 60000,
            "probe_lease_ms": 5000
        },
        "access": {
            "mode": "authorized_paid_fallback",
            "unknown_model_policy": "deny",
            "authorized_paid_models": [
                {"provider": "openrouter", "model": "openai/gpt-5.1", "enabled": true}
            ]
        },
        "budget": {
            "cap_usd": 5.0,
            "max_inflight": 4,
            "shared_ledger_path": ledger
        }
    });
    let path = dir.join("router.json");
    std::fs::write(&path, serde_json::to_string_pretty(&config).unwrap()).unwrap();
    path
}

fn envs() -> Vec<(&'static str, String)> {
    vec![
        ("P02_KEY_A", "key-a".to_string()),
        ("P02_KEY_B", "key-b".to_string()),
        ("P02_KEY_C", "key-c".to_string()),
    ]
}

#[test]
fn quota_scope_parses_dimensions_and_shares_by_identity() {
    let a = QuotaScope::parse("gcp:acct_1:project_a").unwrap();
    let b = QuotaScope::parse("gcp:acct_1:project_a").unwrap();
    let other_project = QuotaScope::parse("gcp:acct_1:project_b").unwrap();
    let other_family = QuotaScope::parse("openrouter:acct_1:project_a").unwrap();

    assert!(a.shares_limiter_with(&b));
    assert!(!a.shares_limiter_with(&other_project));
    assert!(!a.shares_limiter_with(&other_family));
    assert_eq!(a.canonical(), "gcp:acct_1:project_a");
    assert_eq!(a.family, "gcp");
    assert_eq!(a.account.as_deref(), Some("acct_1"));
    assert_eq!(a.project.as_deref(), Some("project_a"));
    assert_eq!(a.key, None);

    assert!(QuotaScope::parse("").is_err());
    assert!(QuotaScope::parse("gcp::project_a").is_err());
    assert!(QuotaScope::parse("gcp:bad segment").is_err());
}

#[test]
fn p02_a08_same_scope_shares_the_limiter_and_reload_pins_revisions() {
    let dir = tempfile::tempdir().unwrap();
    let server = FaultServer::start(FaultMode::RateLimitOneKey {
        rate_limited_key: "key-a".to_string(),
        text: "ok".to_string(),
    });
    let ledger = dir.path().join("budget.db");
    let config = write_config(dir.path(), &server.endpoint(), &ledger, COOLDOWN_MS);
    let router = ChildRouter::spawn(&dir.path().join("router.db"), &config, &envs());
    let admin = router.admin();

    // Revision 1 is the initial effective policy.
    let meta = admin.meta().expect("meta");
    assert_eq!(meta.config_revision, 1, "{meta:?}");

    // Request 1 lands on cred-a (priority 0) and is rate limited.
    admin
        .submit(&create_request(
            "a08-shared",
            FREE_MODEL,
            1000,
            128,
            None,
        ))
        .expect("submit accepted");
    wait_until(
        Duration::from_secs(15),
        || {
            let status = admin.status("a08-shared").unwrap();
            if server.hits_for_key("key-a") == 1 && status.state == RequestState::WaitingRetry {
                Some(status)
            } else {
                None
            }
        },
        "the shared-scope cooldown to park the request",
    )
    .expect("the first key must be rate limited into a shared cooldown");

    // An independent scope keeps dispatching during the cooldown.
    admin
        .submit(&create_request(
            "a08-independent",
            PAID_MODEL,
            1000,
            100,
            None,
        ))
        .expect("submit accepted");
    let independent = wait_until(
        Duration::from_secs(15),
        || {
            let status = admin.status("a08-independent").unwrap();
            if status.state.is_terminal() {
                Some(status)
            } else {
                None
            }
        },
        "the independent scope to complete",
    )
    .expect("the independent scope must not be blocked");
    assert_eq!(independent.state, RequestState::Succeeded, "{independent:?}");
    assert_eq!(server.hits_for_key("key-c"), 1);
    assert_eq!(
        server.hits_for_key("key-b"),
        0,
        "a sibling key in the same scope never dodges the shared cooldown"
    );
    assert_eq!(
        admin.status("a08-shared").unwrap().state,
        RequestState::WaitingRetry,
        "the shared scope is still cooling while the other scope completed"
    );

    // After the shared cooldown the request retries; cred-a is excluded by its
    // per-key attempt budget and the sibling key serves it.
    let shared = wait_until(
        Duration::from_secs(20),
        || {
            let status = admin.status("a08-shared").unwrap();
            if status.state.is_terminal() {
                Some(status)
            } else {
                None
            }
        },
        "the shared-scope request to finish after the cooldown",
    )
    .expect("the shared request must finish");
    assert_eq!(shared.state, RequestState::Succeeded, "{shared:?}");
    assert_eq!(server.hits_for_key("key-a"), 1);
    assert_eq!(server.hits_for_key("key-b"), 1);

    // Both requests were admitted under revision 1.
    assert_eq!(shared.policy_revision, Some(1), "{shared:?}");
    assert_eq!(independent.policy_revision, Some(1), "{independent:?}");

    // Reload the configuration (new cooldown) and prove the new revision is
    // applied to future admissions only.
    let reloaded = write_config(dir.path(), &server.endpoint(), &ledger, 500);
    assert_eq!(reloaded, config);
    let revision = admin.reload().expect("reload accepted");
    assert_eq!(revision, 2, "the reload bumps the effective revision");
    assert_eq!(admin.meta().unwrap().config_revision, 2);

    admin
        .submit(&create_request("a08-after", FREE_MODEL, 1000, 128, None))
        .expect("submit accepted");
    let after = wait_until(
        Duration::from_secs(15),
        || {
            let status = admin.status("a08-after").unwrap();
            if status.state.is_terminal() {
                Some(status)
            } else {
                None
            }
        },
        "the post-reload request to finish",
    )
    .expect("the post-reload request must finish");
    assert_eq!(after.state, RequestState::Succeeded, "{after:?}");
    assert_eq!(
        after.policy_revision,
        Some(2),
        "new admissions carry the reloaded revision"
    );
    assert_eq!(
        admin.status("a08-shared").unwrap().policy_revision,
        Some(1),
        "an already-admitted request keeps its pinned revision"
    );
}
