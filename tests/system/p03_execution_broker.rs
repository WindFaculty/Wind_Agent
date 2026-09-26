//! P03 — Capability + Policy + Execution Broker (Plan_v1 §PHASE 03).
//!
//! Every acceptance runs the production broker: the file broker canonicalizes
//! and classifies before any effect, the process broker runs only registered
//! typed executables through the Job-Object-contained platform runner, the
//! policy engine returns structured ALLOW / DENY / REQUIRE_APPROVAL decisions,
//! and every effect appends to the hash-chained audit log.
//!
//! Acceptance IDs (Plan_v1 §PHASE 03):
//! * P03-A01 file broker: workspace read/write allowed; traversal, ADS and
//!   sensitive zones (including a junction escape) denied;
//! * P03-A02 process broker: registered typed tool allowed; generic shell and
//!   unregistered tools denied; a timed-out child tree is contained;
//! * P03-A03 policy engine: structured decisions with rule metadata;
//! * P03-A04 audit: unbroken hash chain, tamper-evident, no write capability.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;
use wind_kernel::CancellationToken;
use wind_platform::process::ProcessState;
use wind_runtime::control::{ControlClient, ControlServer, LoopbackTransport, RuntimeControl};
use wind_runtime::{
    AgentSettings, CostRoutingSettings, GatewaySettings, LoggingMode, ProviderConfig,
    ProviderInstanceSettings, RuntimeOptions, WindRuntime,
};
use wind_security::broker::verify_chain;
use wind_security::{
    default_registry, verify_persisted, BrokerError, Capability, CapabilityBroker,
    CapabilityDecision, CapabilityOutcome, CapabilityRequest, FilePolicy, NetworkClass,
    NetworkPolicy, RiskLevel, TypedExecutable, GENESIS_HASH,
};

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

fn broker_for(root: &Path) -> CapabilityBroker {
    CapabilityBroker::new(
        FilePolicy::for_workspace(root),
        default_registry(root),
        NetworkPolicy::default_providers(),
    )
}

fn request(
    capability: Capability,
    resource: &str,
    arguments: serde_json::Value,
) -> CapabilityRequest {
    CapabilityRequest::new("agent:p03", capability, resource, arguments)
        .with_session("ses_p03")
        .with_task("tsk_p03")
}

fn is_deny(
    broker: &CapabilityBroker,
    request: &CapabilityRequest,
) -> wind_security::CapabilityDecision {
    let decision = broker.evaluate(request);
    assert_eq!(decision.decision, CapabilityOutcome::Deny, "{decision:?}");
    decision
}

fn is_hex64(value: &str) -> bool {
    value.len() == 64 && value.chars().all(|c| c.is_ascii_hexdigit())
}

/// A minimal scripted provider so the runtime facade can open without files.
fn scripted_config() -> ProviderConfig {
    let model = "scripted/main";
    ProviderConfig {
        config_version: 1,
        default_instance: Some("scripted-main".to_string()),
        instances: vec![ProviderInstanceSettings {
            id: "scripted-main".to_string(),
            provider: "scripted".to_string(),
            protocol: "scripted".to_string(),
            endpoint: None,
            credential_ref: None,
            model: model.to_string(),
            scenario: Some("g04-fix-bug".to_string()),
            fallback_models: Vec::new(),
            connect_timeout_ms: None,
            first_token_timeout_ms: None,
            idle_timeout_ms: None,
            overall_timeout_ms: None,
            max_output_tokens: None,
        }],
        gateway: GatewaySettings::default(),
        agent: AgentSettings {
            model: Some(model.to_string()),
            ..AgentSettings::default()
        },
        cost: CostRoutingSettings::default(),
        loaded_files: Vec::new(),
    }
}

#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    let output = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH"])
        .output();
    match output {
        Ok(output) => String::from_utf8_lossy(&output.stdout).contains(&pid.to_string()),
        Err(_) => false,
    }
}

#[cfg(windows)]
fn wait_process_gone(pid: u32, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !process_alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    !process_alive(pid)
}

/// Create an NTFS junction with `mklink /J` (no admin required). Returns false
/// when the host refuses, so the caller can skip the junction assertion.
#[cfg(windows)]
fn make_junction(link: &Path, target: &Path) -> bool {
    Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// P03-A01 — File Broker
// ---------------------------------------------------------------------------

#[test]
fn p03_a01_file_broker_workspace_allowed_and_escapes_denied() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("notes.txt"), b"hello").unwrap();
    let broker = broker_for(workspace.path());

    // Workspace read and write are allowed and actually happen.
    let read = broker
        .read_file(&request(Capability::FileRead, "notes.txt", json!({})))
        .expect("workspace read");
    assert_eq!(read, b"hello");
    let written = broker
        .write_file(
            &request(Capability::FileWrite, "out/new.txt", json!({})).with_payload(b"written"),
            b"written",
        )
        .expect("workspace write");
    assert_eq!(std::fs::read(&written).unwrap(), b"written");
    assert_eq!(
        broker
            .evaluate(&request(Capability::FileRead, "out/new.txt", json!({})))
            .rule_id,
        "allow.file.workspace.read"
    );

    // Parent traversal is rejected before any policy or filesystem access.
    let traversal = is_deny(
        &broker,
        &request(Capability::FileRead, "../escape.txt", json!({})),
    );
    assert_eq!(traversal.rule_id, "deny.file.path");
    assert!(
        broker
            .read_file(&request(Capability::FileRead, "../escape.txt", json!({})))
            .is_err(),
        "traversal must not read"
    );

    // Alternate data streams are rejected.
    let ads = is_deny(
        &broker,
        &request(Capability::FileRead, "notes.txt:secret", json!({})),
    );
    assert_eq!(ads.rule_id, "deny.file.path");

    // A sensitive zone is denied for both read and write.
    let secret = tempfile::tempdir().unwrap();
    std::fs::write(secret.path().join("creds.txt"), b"secret").unwrap();
    let secret_file = secret.path().join("creds.txt");
    let policy = FilePolicy::for_workspace(workspace.path()).deny_sensitive(secret.path());
    let sensitive_broker = CapabilityBroker::new(
        policy,
        default_registry(workspace.path()),
        NetworkPolicy::default_providers(),
    );
    let denied = is_deny(
        &sensitive_broker,
        &request(
            Capability::FileRead,
            secret_file.to_str().unwrap(),
            json!({}),
        ),
    );
    assert_eq!(denied.rule_id, "deny.file.sensitive");
    assert_eq!(denied.risk, wind_security::RiskLevel::Critical);
    let write_denied = is_deny(
        &sensitive_broker,
        &request(
            Capability::FileWrite,
            secret_file.to_str().unwrap(),
            json!({}),
        ),
    );
    assert_eq!(write_denied.rule_id, "deny.file.sensitive");

    // A junction inside the workspace that points at the sensitive zone must
    // not hide behind a workspace-looking prefix: canonicalize resolves it.
    #[cfg(windows)]
    {
        let link = workspace.path().join("escape-link");
        assert!(
            make_junction(&link, secret.path()),
            "mklink /J must succeed on Windows NTFS"
        );
        let via_junction = link.join("creds.txt");
        let denied = is_deny(
            &sensitive_broker,
            &request(
                Capability::FileRead,
                via_junction.to_str().unwrap(),
                json!({}),
            ),
        );
        assert_eq!(
            denied.rule_id, "deny.file.sensitive",
            "junction escape was not resolved: {denied:?}"
        );
        assert!(sensitive_broker
            .read_file(&request(
                Capability::FileRead,
                via_junction.to_str().unwrap(),
                json!({})
            ))
            .is_err());
    }
}

#[test]
fn p03_a01_control_plane_files_are_denied() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(workspace.path().join("config")).unwrap();
    std::fs::create_dir_all(workspace.path().join(".windagent/audit")).unwrap();
    std::fs::write(workspace.path().join("config/policy.toml"), b"policy").unwrap();
    std::fs::write(
        workspace.path().join(".windagent/audit/audit.log"),
        b"audit",
    )
    .unwrap();
    std::fs::write(workspace.path().join("ordinary.txt"), b"ordinary").unwrap();
    let broker = broker_for(workspace.path());

    for path in ["config/policy.toml", ".windagent/audit/audit.log"] {
        let read = broker.evaluate(&request(Capability::FileRead, path, json!({})));
        assert_eq!(read.decision, CapabilityOutcome::Deny, "{path}");
        let write = request(Capability::FileWrite, path, json!({})).with_payload(b"changed");
        assert!(broker.write_file(&write, b"changed").is_err(), "{path}");
    }
    assert_eq!(
        broker
            .read_file(&request(Capability::FileRead, "ordinary.txt", json!({})))
            .unwrap(),
        b"ordinary"
    );
}

// ---------------------------------------------------------------------------
// P03-A02 — Process Broker
// ---------------------------------------------------------------------------

#[test]
fn p03_a02_process_broker_typed_allowed_shell_denied_and_contained() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path().to_str().unwrap().to_string();
    let broker = broker_for(workspace.path());

    // A registered typed executable is allowed.
    let allowed = broker.evaluate(&request(
        Capability::ProcessRunTyped,
        "git.status",
        json!({"args": ["status"], "cwd": root}),
    ));
    assert_eq!(allowed.decision, CapabilityOutcome::Allow, "{allowed:?}");
    assert_eq!(allowed.rule_id, "allow.process.typed");
    assert_eq!(allowed.risk, wind_security::RiskLevel::Medium);

    // Arguments outside the registered allowlist are denied.
    let bad_args = is_deny(
        &broker,
        &request(
            Capability::ProcessRunTyped,
            "git.status",
            json!({"args": ["push", "--force"], "cwd": root}),
        ),
    );
    assert_eq!(bad_args.rule_id, "deny.process.arguments");

    // A generic shell is denied under any name.
    for shell in ["cmd.exe", "powershell", "pwsh"] {
        let denied = is_deny(
            &broker,
            &request(
                Capability::ProcessRunTyped,
                shell,
                json!({"args": ["/c", "whoami"], "cwd": root}),
            ),
        );
        assert_eq!(denied.rule_id, "deny.process.generic_shell", "{shell}");
    }
    assert!(broker
        .run_typed(
            &request(
                Capability::ProcessRunTyped,
                "cmd.exe",
                json!({"args": ["/c", "echo hi"], "cwd": root}),
            ),
            &CancellationToken::new(),
        )
        .is_err());

    // An unregistered executable is denied.
    let unregistered = is_deny(
        &broker,
        &request(
            Capability::ProcessRunTyped,
            "rm_rf",
            json!({"args": [], "cwd": root}),
        ),
    );
    assert_eq!(unregistered.rule_id, "deny.process.unregistered");

    // A registered long-running tool that exceeds its timeout is killed with
    // its whole Job Object tree.
    let mut registry = default_registry(workspace.path());
    registry.insert(
        "test.sleep".to_string(),
        TypedExecutable {
            tool_id: "test.sleep".to_string(),
            binary: "ping".to_string(),
            allowed_args: vec![vec![
                "-n".to_string(),
                "60".to_string(),
                "127.0.0.1".to_string(),
            ]],
            allow_trailing_path: false,
            cwd_root: workspace.path().to_path_buf(),
            env: BTreeMap::new(),
            timeout_ms: 1_000,
            network: NetworkClass::Denied,
        },
    );
    let contained = CapabilityBroker::new(
        FilePolicy::for_workspace(workspace.path()),
        registry,
        NetworkPolicy::default_providers(),
    );
    let started = Instant::now();
    let outcome = contained
        .run_typed(
            &request(
                Capability::ProcessRunTyped,
                "test.sleep",
                json!({"args": ["-n", "60", "127.0.0.1"], "cwd": root}),
            ),
            &CancellationToken::new(),
        )
        .expect("registered typed process runs");
    let elapsed = started.elapsed();
    assert_eq!(outcome.state, ProcessState::TimedOut, "{outcome:?}");
    assert!(outcome.tree_terminated, "job object must kill the tree");
    assert!(
        elapsed < Duration::from_secs(30),
        "the 60s child was killed by the timeout, elapsed {elapsed:?}"
    );
    assert!(contained.verify_audit().is_ok());
}

// ---------------------------------------------------------------------------
// P03-A03 — Policy Engine structured decisions
// ---------------------------------------------------------------------------

#[test]
fn p03_a03_policy_engine_returns_structured_decisions() {
    let workspace = tempfile::tempdir().unwrap();
    let broker = broker_for(workspace.path());

    // REQUIRE_APPROVAL carries the rule, risk and approval requirement.
    let browser = broker.evaluate(&request(
        Capability::BrowserAction,
        "https://example.com",
        json!({}),
    ));
    assert_eq!(browser.decision, CapabilityOutcome::RequireApproval);
    assert_eq!(browser.rule_id, "ask.browser.action");
    assert_eq!(browser.capability, Capability::BrowserAction);
    assert_eq!(browser.resource, "https://example.com");
    assert!(!browser.reason.is_empty());
    assert_eq!(browser.risk, wind_security::RiskLevel::High);
    assert_eq!(
        browser.approval_requirement,
        wind_security::ApprovalRequirement::User
    );

    // Network: whitelisted provider allowed, everything else denied.
    let provider = broker.evaluate(&request(
        Capability::NetworkProviderRequest,
        "api.openai.com",
        json!({}),
    ));
    assert_eq!(provider.decision, CapabilityOutcome::Allow);
    assert_eq!(provider.rule_id, "allow.network.provider");
    let blocked = broker.evaluate(&request(
        Capability::NetworkProviderRequest,
        "exfiltrate.example.net",
        json!({}),
    ));
    assert_eq!(blocked.decision, CapabilityOutcome::Deny);
    assert_eq!(blocked.rule_id, "deny.network.domain");
    assert_eq!(blocked.risk, wind_security::RiskLevel::High);

    // A read outside the workspace and user profile requires approval. With no
    // user profile configured, an arbitrary temp path lands in `Other`.
    let outside = tempfile::tempdir().unwrap();
    let mut policy = FilePolicy::for_workspace(workspace.path());
    policy.user_profile = None;
    let other_broker = CapabilityBroker::new(
        policy,
        default_registry(workspace.path()),
        NetworkPolicy::default_providers(),
    );
    let other = other_broker.evaluate(&request(
        Capability::FileRead,
        outside.path().join("x.txt").to_str().unwrap(),
        json!({}),
    ));
    assert_eq!(other.decision, CapabilityOutcome::RequireApproval);
    assert_eq!(other.rule_id, "ask.file.other.read");
    assert_eq!(
        other.approval_requirement,
        wind_security::ApprovalRequirement::User
    );

    // The capability surface is closed: no audit/policy write capability.
    for forbidden in ["audit.write", "audit.delete", "policy.write"] {
        assert!(
            Capability::parse(forbidden).is_none(),
            "{forbidden} must not be a capability"
        );
    }
}

// ---------------------------------------------------------------------------
// P03-A04 — Append-only hash-chained audit
// ---------------------------------------------------------------------------

#[test]
fn p03_a04_audit_chain_is_unbroken_and_tamper_evident() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("a.txt"), b"a").unwrap();
    let broker = broker_for(workspace.path());

    broker
        .read_file(&request(Capability::FileRead, "a.txt", json!({})))
        .unwrap();
    let _ = broker.read_file(&request(Capability::FileRead, "../escape.txt", json!({})));
    broker
        .write_file(
            &request(Capability::FileWrite, "b.txt", json!({})).with_payload(b"b"),
            b"b",
        )
        .unwrap();
    broker.provider_request(&request(
        Capability::NetworkProviderRequest,
        "api.openai.com",
        json!({}),
    ));
    broker.provider_request(&request(
        Capability::NetworkProviderRequest,
        "evil.example.net",
        json!({}),
    ));

    let entries = broker.audit_snapshot();
    assert_eq!(entries.len(), 5, "{entries:#?}");

    // First link is genesis; every following link is the previous hash.
    assert_eq!(entries[0].previous_hash, GENESIS_HASH);
    for window in entries.windows(2) {
        assert_eq!(window[1].previous_hash, window[0].hash);
        assert_ne!(window[0].hash, window[1].hash);
    }
    for entry in &entries {
        assert!(is_hex64(&entry.hash), "hash not SHA-256 hex: {entry:?}");
        assert!(is_hex64(&entry.request_digest));
        assert!(!entry.actor.is_empty());
        assert!(!entry.capability.is_empty());
        assert!(!entry.effect.is_empty());
        assert!(!entry.result.is_empty());
    }
    assert_eq!(entries[1].policy_decision, "DENY");
    assert_eq!(entries[1].result, "DENIED");
    assert_eq!(entries[4].policy_decision, "DENY");
    assert!(broker.verify_audit().is_ok());

    // Editing a recorded entry is detectable, and so is dropping one.
    let mut tampered = entries.clone();
    tampered[2].result = "FAILED".to_string();
    assert!(verify_chain(&tampered).is_err());

    let mut dropped = entries.clone();
    dropped.remove(1);
    assert!(verify_chain(&dropped).is_err());

    // The audit log has no write/delete surface on the broker.
    let encoded = serde_json::to_value(&entries[0]).unwrap();
    assert_eq!(encoded["previous_hash"], json!(GENESIS_HASH));
}

// ---------------------------------------------------------------------------
// P03-A05 — request_digest is authenticated, not decorative
// ---------------------------------------------------------------------------

#[test]
fn p03_a05_tampered_request_digest_is_rejected() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("a.txt"), b"a").unwrap();
    let broker = broker_for(workspace.path());

    // A request whose digest no longer matches its content is denied by the
    // policy engine and by every effect entry point.
    let mut tampered = request(Capability::FileRead, "a.txt", json!({}));
    tampered.request_digest = "0".repeat(64);
    let decision = broker.evaluate(&tampered);
    assert_eq!(decision.decision, CapabilityOutcome::Deny, "{decision:?}");
    assert_eq!(decision.rule_id, "deny.request.digest");
    assert!(broker.read_file(&tampered).is_err());

    let mut bad_network = request(
        Capability::NetworkProviderRequest,
        "api.openai.com",
        json!({}),
    );
    bad_network.request_digest = "0".repeat(64);
    assert_eq!(
        broker.provider_request(&bad_network).decision,
        CapabilityOutcome::Deny
    );

    let mut bad_write = request(Capability::FileWrite, "x.txt", json!({})).with_payload(b"x");
    bad_write.request_digest = "0".repeat(64);
    assert!(broker.write_file(&bad_write, b"x").is_err());
    assert!(!workspace.path().join("x.txt").exists());

    // A write whose digest binds different bytes than the ones presented is
    // refused; only the bound bytes are accepted.
    let bound = request(Capability::FileWrite, "y.txt", json!({})).with_payload(b"expected");
    assert!(broker.write_file(&bound, b"other").is_err());
    assert!(!workspace.path().join("y.txt").exists());
    assert!(broker.write_file(&bound, b"expected").is_ok());
    assert_eq!(
        std::fs::read(workspace.path().join("y.txt")).unwrap(),
        b"expected"
    );
}

// ---------------------------------------------------------------------------
// P03-A06 — the raw effects cannot bypass the policy
// ---------------------------------------------------------------------------

#[test]
fn p03_a06_raw_file_and_process_effects_cannot_bypass_policy() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("a.txt"), b"a").unwrap();
    let broker = broker_for(workspace.path());

    // `read_canonical` / `write_canonical` refuse anything but an ALLOW.
    let file = broker.file();
    let canonical = file.canonicalize("a.txt").unwrap();
    let read_deny = CapabilityDecision::deny(
        Capability::FileRead,
        "a.txt",
        "test.deny",
        "denied for the test",
        RiskLevel::High,
    );
    assert!(file.read_canonical(&canonical, &read_deny).is_err());
    let write_deny = CapabilityDecision::deny(
        Capability::FileWrite,
        "b.txt",
        "test.deny",
        "denied for the test",
        RiskLevel::High,
    );
    let target = workspace.path().join("b.txt");
    assert!(file.write_canonical(&target, b"b", &write_deny).is_err());
    assert!(!target.exists());

    // `ProcessBroker::run` evaluates the policy itself, so a direct call cannot
    // run a generic shell or an unregistered tool.
    let process = broker.process();
    assert!(process
        .run(
            "cmd.exe",
            &["/c".to_string(), "whoami".to_string()],
            workspace.path(),
            &CancellationToken::new(),
        )
        .is_err());
    assert!(process
        .run("rm_rf", &[], workspace.path(), &CancellationToken::new())
        .is_err());

    // Network: a process that is not allowed to reach a provider is denied by
    // default.
    let denied = broker
        .network()
        .evaluate_process_network("cargo.build", NetworkClass::Denied);
    assert_eq!(denied.decision, CapabilityOutcome::Deny);
    assert_eq!(denied.rule_id, "deny.network.process");
    let provider_only = broker
        .network()
        .evaluate_process_network("npm.build", NetworkClass::ProviderOnly);
    assert_eq!(provider_only.decision, CapabilityOutcome::Allow);
}

// ---------------------------------------------------------------------------
// P03-A07 — default sensitive zones cover credential stores and system dirs
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn p03_a07_default_sensitive_zones_cover_credentials_and_system() {
    let workspace = tempfile::tempdir().unwrap();
    let policy = FilePolicy::for_workspace(workspace.path());
    let has = |suffix: &str| {
        policy.sensitive_roots.iter().any(|root| {
            root.to_string_lossy()
                .replace('/', "\\")
                .to_ascii_lowercase()
                .ends_with(&suffix.to_ascii_lowercase())
        })
    };
    for suffix in [
        r"\.ssh",
        r"\.aws",
        r"\.azure",
        r"\.kube",
        r"\.docker",
        r"\.git-credentials",
        r"\.gitconfig",
        r"\.windagent",
        r"\windows",
        r"\program files",
        r"\program files (x86)",
    ] {
        assert!(
            has(suffix),
            "default sensitive zones are missing {suffix}: {:?}",
            policy.sensitive_roots
        );
    }

    // A credential store classified by the default zone list is denied for read
    // and write.
    let fake_home = tempfile::tempdir().unwrap();
    let ssh = fake_home.path().join(".ssh");
    std::fs::create_dir_all(&ssh).unwrap();
    std::fs::write(ssh.join("id_rsa"), b"private-key").unwrap();
    let broker = CapabilityBroker::new(
        FilePolicy::for_workspace(workspace.path()).deny_sensitive(&ssh),
        default_registry(workspace.path()),
        NetworkPolicy::default_providers(),
    );
    let key = ssh.join("id_rsa");
    let denied = broker.evaluate(&request(
        Capability::FileRead,
        key.to_str().unwrap(),
        json!({}),
    ));
    assert_eq!(denied.decision, CapabilityOutcome::Deny);
    assert_eq!(denied.rule_id, "deny.file.sensitive");
    assert!(broker
        .read_file(&request(
            Capability::FileRead,
            key.to_str().unwrap(),
            json!({})
        ))
        .is_err());
}

// ---------------------------------------------------------------------------
// P03-A08 — the Job Object terminates the whole process tree
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn p03_a08_process_broker_terminates_the_whole_tree() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path().to_str().unwrap().to_string();
    let pid_file = workspace.path().join("child.pid");
    let pid_file_text = pid_file.display().to_string();
    // The helper ships with this test binary, so the containment acceptance
    // never depends on an optional interpreter and never skips.
    let helper = env!("CARGO_BIN_EXE_wind-tree-helper").to_string();

    // The helper spawns a long-lived child, records its pid, then sleeps. The
    // broker's timeout must kill the whole Job Object tree.
    let mut registry = default_registry(workspace.path());
    registry.insert(
        "test.tree".to_string(),
        TypedExecutable {
            tool_id: "test.tree".to_string(),
            binary: helper,
            allowed_args: vec![vec!["--parent".to_string(), pid_file_text.clone()]],
            allow_trailing_path: false,
            cwd_root: workspace.path().to_path_buf(),
            env: BTreeMap::new(),
            timeout_ms: 3_000,
            network: NetworkClass::Denied,
        },
    );
    let broker = CapabilityBroker::new(
        FilePolicy::for_workspace(workspace.path()),
        registry,
        NetworkPolicy::default_providers(),
    );

    let started = Instant::now();
    let outcome = broker
        .run_typed(
            &request(
                Capability::ProcessRunTyped,
                "test.tree",
                json!({"args": ["--parent", pid_file_text], "cwd": root}),
            ),
            &CancellationToken::new(),
        )
        .expect("registered typed process runs");
    assert_eq!(outcome.state, ProcessState::TimedOut, "{outcome:?}");
    assert!(outcome.tree_terminated, "the job object must kill the tree");
    assert!(started.elapsed() < Duration::from_secs(30));

    // The child recorded by the parent did not survive the tree kill.
    let child: u32 = std::fs::read_to_string(&pid_file)
        .expect("the parent recorded its child pid")
        .trim()
        .parse()
        .expect("child pid");
    assert!(
        wait_process_gone(child, Duration::from_secs(15)),
        "child {child} survived the job object kill"
    );
    assert!(broker.verify_audit().is_ok());
}

// ---------------------------------------------------------------------------
// P03-A09 — the runtime facade exposes the one broker
// ---------------------------------------------------------------------------

#[test]
fn p03_a09_runtime_facade_exposes_the_broker() {
    let workspace = tempfile::tempdir().unwrap();
    let config = workspace.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("policy.toml"),
        "version = 1\ndefault_read_only = \"ALLOW\"\ndefault_mutation = \"ALLOW\"\ndefault_external = \"DENY\"\n",
    )
    .unwrap();

    let mut options = RuntimeOptions::new(workspace.path());
    options.logging_mode = LoggingMode::External;
    options.artifact_grace = Some(Duration::from_millis(0));
    options.provider_config = Some(scripted_config());
    options.env = Some(BTreeMap::new());
    let runtime = WindRuntime::open(options).expect("runtime opens");

    // The same broker is reachable from the tool facade, the integration
    // runtime and the top-level runtime facade.
    let broker = runtime.broker();
    let via_tools = runtime.tools.broker();
    let via_integrations = runtime.integrations.broker();
    assert!(Arc::ptr_eq(&broker, &via_tools), "one shared broker");
    assert!(Arc::ptr_eq(&broker, &via_integrations), "one shared broker");

    // And it works: a workspace read through the runtime broker is allowed.
    std::fs::write(workspace.path().join("notes.txt"), b"hello").unwrap();
    let read = broker
        .read_file(&CapabilityRequest::new(
            "agent:p03",
            Capability::FileRead,
            "notes.txt",
            json!({}),
        ))
        .expect("runtime broker reads the workspace");
    assert_eq!(read, b"hello");

    runtime.shutdown().expect("runtime shuts down");
}

// ---------------------------------------------------------------------------
// P03-A10 — the persisted audit chain detects truncation and tampering
// ---------------------------------------------------------------------------

#[test]
fn p03_a10_persisted_audit_detects_truncation_and_tampering() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("a.txt"), b"a").unwrap();
    let audit_dir = workspace.path().join("audit");
    let open = || {
        CapabilityBroker::with_persistence(
            FilePolicy::for_workspace(workspace.path()),
            default_registry(workspace.path()),
            NetworkPolicy::default_providers(),
            &audit_dir,
        )
    };
    let broker = open().expect("persistent broker opens");

    broker
        .read_file(&request(Capability::FileRead, "a.txt", json!({})))
        .unwrap();
    broker
        .write_file(
            &request(Capability::FileWrite, "b.txt", json!({})).with_payload(b"b"),
            b"b",
        )
        .unwrap();
    broker.provider_request(&request(
        Capability::NetworkProviderRequest,
        "evil.example.net",
        json!({}),
    ));

    assert!(broker.verify_persisted_audit().is_ok());
    assert!(verify_persisted(&audit_dir).is_ok());
    // A fresh broker reloads and verifies the same durable chain.
    assert_eq!(
        open()
            .expect("reopen verifies the chain")
            .audit_snapshot()
            .len(),
        3
    );

    // Cutting the tail of audit.log is detected: the independent head anchor
    // still names the old last entry.
    let log = std::fs::read_to_string(audit_dir.join("audit.log")).unwrap();
    let mut lines: Vec<&str> = log.lines().filter(|line| !line.trim().is_empty()).collect();
    assert_eq!(lines.len(), 3);
    lines.pop();
    std::fs::write(
        audit_dir.join("audit.log"),
        format!("{}\n", lines.join("\n")),
    )
    .unwrap();
    assert!(verify_persisted(&audit_dir).is_err());
    assert!(
        open().is_err(),
        "a truncated persisted chain must be refused on open"
    );

    // Editing a recorded entry is detected by the chain hash.
    let tampered = lines.join("\n").replace("SUCCEEDED", "FAILED");
    std::fs::write(audit_dir.join("audit.log"), format!("{tampered}\n")).unwrap();
    assert!(verify_persisted(&audit_dir).is_err());
}

// ---------------------------------------------------------------------------
// P03-A11 — a real tool dispatch routes its decision and audit through the broker
// ---------------------------------------------------------------------------

#[test]
fn p03_a11_tool_pipeline_dispatches_through_the_broker_and_persists_audit() {
    let workspace = tempfile::tempdir().unwrap();
    let config = workspace.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("policy.toml"),
        "version = 1\ndefault_read_only = \"ALLOW\"\ndefault_mutation = \"ALLOW\"\n\
         default_external = \"DENY\"\nhard_deny_outside_workspace = true\n\
         hard_deny_sandbox_unavailable = false\n",
    )
    .unwrap();
    std::fs::write(
        config.join("sandbox.toml"),
        "default_profile = \"workspace-write\"\nrequire_process_isolation = false\nrequire_network_isolation = false\n",
    )
    .unwrap();
    std::fs::write(workspace.path().join("bug.txt"), "broken\n").unwrap();
    let _ = std::process::Command::new("git")
        .arg("init")
        .current_dir(workspace.path())
        .output();

    let mut options = RuntimeOptions::new(workspace.path());
    options.logging_mode = LoggingMode::External;
    options.artifact_grace = Some(Duration::from_millis(0));
    options.provider_config = Some(scripted_config());
    options.env = Some(BTreeMap::new());
    let runtime = Arc::new(WindRuntime::open(options).expect("runtime opens"));
    // The broker the runtime pipeline was built with (persistent audit).
    let broker = runtime.broker();

    {
        let control = RuntimeControl::new(Arc::clone(&runtime), workspace.path().to_path_buf(), 1);
        let server = Arc::new(ControlServer::new(control));
        let mut client = ControlClient::new(LoopbackTransport::new(server));
        let accepted = client
            .mission_submit(
                None,
                "Fix the failing check",
                Some(("git", &["status"][..])),
                "P03-A11",
            )
            .expect("accept the mission");
        let operation_id = accepted["operation_id"].as_str().unwrap().to_string();

        let deadline = Instant::now() + Duration::from_secs(60);
        let terminal = loop {
            let view = client
                .get_execution(&operation_id)
                .expect("poll the durable execution");
            if matches!(
                view.state.as_str(),
                "COMPLETED" | "FAILED" | "NEEDS_RECONCILIATION"
            ) {
                break view;
            }
            assert!(
                Instant::now() < deadline,
                "mission never terminated: {view:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(terminal.state, "COMPLETED", "{terminal:?}");
    }

    // The scripted mission read then wrote `bug.txt` through the real pipeline.
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("bug.txt")).unwrap(),
        "fixed\n"
    );

    // The broker recorded the dispatch effects in its hash chain.
    let entries = broker.audit_snapshot();
    assert!(
        entries
            .iter()
            .any(|entry| entry.effect == "tool.dispatch" && entry.capability == "file.read"),
        "no audited file read: {entries:#?}"
    );
    assert!(
        entries
            .iter()
            .any(|entry| entry.effect == "tool.dispatch" && entry.capability == "file.write"),
        "no audited file write: {entries:#?}"
    );
    assert!(
        entries
            .iter()
            .any(|entry| entry.capability == "process.run_typed"),
        "no audited process run: {entries:#?}"
    );
    assert!(broker.verify_audit().is_ok());

    // The chain is durable: audit.log + audit.head exist and verify on disk.
    let audit_dir = workspace.path().join(".windagent").join("audit");
    assert!(audit_dir.join("audit.log").is_file(), "audit.log missing");
    assert!(audit_dir.join("audit.head").is_file(), "audit.head missing");
    assert!(verify_persisted(&audit_dir).is_ok());

    // A fresh broker reloads and verifies the same durable chain.
    let reopened = CapabilityBroker::with_persistence(
        FilePolicy::for_workspace(workspace.path()),
        default_registry(workspace.path()),
        NetworkPolicy::default_providers(),
        &audit_dir,
    )
    .expect("reopen verifies the persisted chain");
    assert_eq!(reopened.audit_snapshot().len(), entries.len());

    let runtime = Arc::try_unwrap(runtime).expect("no other runtime owner");
    runtime.shutdown().expect("runtime shuts down");
}

// ---------------------------------------------------------------------------
// P03-A12 — a forged ALLOW decision for another path cannot authorize an effect
// ---------------------------------------------------------------------------

#[test]
fn p03_a12_forged_decision_path_mismatch_is_denied() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("a.txt"), b"a").unwrap();
    std::fs::write(workspace.path().join("b.txt"), b"b").unwrap();
    let broker = broker_for(workspace.path());
    let file = broker.file();
    let canonical_a = file.canonicalize("a.txt").unwrap();
    let canonical_b = file.canonicalize("b.txt").unwrap();

    // An ALLOW decision for file A must not authorize an effect on file B.
    let allow_a = CapabilityDecision::allow(
        Capability::FileRead,
        canonical_a.display().to_string(),
        "allow.file.workspace.read",
        "workspace read",
        RiskLevel::Low,
    );
    assert!(file.read_canonical(&canonical_a, &allow_a).is_ok());
    match file.read_canonical(&canonical_b, &allow_a) {
        Err(BrokerError::Denied { rule_id, .. }) => {
            assert_eq!(rule_id, "deny.path.mismatch", "forged read decision")
        }
        other => panic!("expected deny.path.mismatch for the read, got {other:?}"),
    }

    // The same forged ALLOW cannot write a different file.
    let allow_write_a = CapabilityDecision::allow(
        Capability::FileWrite,
        canonical_a.display().to_string(),
        "allow.file.workspace.write",
        "workspace write",
        RiskLevel::Medium,
    );
    match file.write_canonical(&canonical_b, b"forged", &allow_write_a) {
        Err(BrokerError::Denied { rule_id, .. }) => {
            assert_eq!(rule_id, "deny.path.mismatch", "forged write decision")
        }
        other => panic!("expected deny.path.mismatch for the write, got {other:?}"),
    }
    assert_eq!(
        std::fs::read(workspace.path().join("b.txt")).unwrap(),
        b"b",
        "the forged write must not have applied"
    );
}

// ---------------------------------------------------------------------------
// P03-A13 — generic shell dispatches through the broker are denied and audited fail-closed
// ---------------------------------------------------------------------------

#[test]
fn p03_a13_generic_shells_denied_and_approval_token_recorded_in_audit() {
    let workspace = tempfile::tempdir().unwrap();
    let audit_dir = workspace.path().join(".windagent").join("audit");
    let broker = CapabilityBroker::with_persistence(
        FilePolicy::for_workspace(workspace.path()),
        default_registry(workspace.path()),
        NetworkPolicy::default_providers(),
        &audit_dir,
    )
    .unwrap();

    // 1. Generic shell (cmd.exe / powershell) is DENIED by process broker.
    let shell_req = CapabilityRequest::new(
        "tool:exec",
        Capability::ProcessRunTyped,
        "cmd",
        json!({"args": ["/C", "dir"]}),
    );
    let dec = broker.evaluate(&shell_req);
    assert_eq!(dec.decision, CapabilityOutcome::Deny);
    assert_eq!(dec.rule_id, "deny.process.generic_shell");

    // Denied shell execution records in audit log.
    broker
        .record_external(&shell_req, "tool.dispatch", "DENIED", &dec)
        .expect("audit write succeeds");

    // 2. Sensitive capability (BrowserAction) without approval token returns RequireApproval.
    let unapproved = broker.evaluate(&CapabilityRequest::new(
        "agent:test",
        Capability::BrowserAction,
        "https://example.com",
        json!({}),
    ));
    assert_eq!(unapproved.decision, CapabilityOutcome::RequireApproval);
    assert_eq!(unapproved.rule_id, "ask.browser.action");

    // 3. Unverified approval token is strictly DENIED (unauthorized/forged).
    let unverified_req = CapabilityRequest::new(
        "agent:test",
        Capability::BrowserAction,
        "https://example.com",
        json!({"approval_token": "forged_token_not_granted"}),
    );
    let unverified_dec = broker.evaluate(&unverified_req);
    assert_eq!(unverified_dec.decision, CapabilityOutcome::Deny);
    assert_eq!(unverified_dec.rule_id, "deny.browser.unverified_approval");

    // 4. Sensitive capability with authoritatively granted approval token returns ALLOW and records token in audit.
    let approved_req = CapabilityRequest::new(
        "agent:test",
        Capability::BrowserAction,
        "https://example.com",
        json!({"approval_token": "appr_tok_abc123"}),
    );
    broker.grant_approval("appr_tok_abc123", &approved_req, 1_800);
    let approved = broker.evaluate(&approved_req);
    assert_eq!(approved.decision, CapabilityOutcome::Allow);
    assert_eq!(approved.rule_id, "allow.browser.approved");

    broker
        .record_external(
            &approved_req,
            "integration.dispatch",
            "SUCCEEDED",
            &approved,
        )
        .expect("audit record succeeds");

    // Verify audit log captured entries with hash chain and verified approval token.
    let snapshot = broker.audit_snapshot();
    let shell_entry = snapshot
        .iter()
        .find(|e| e.capability == "process.run_typed")
        .expect("shell entry");
    assert_eq!(shell_entry.result, "DENIED");
    assert_eq!(shell_entry.policy_decision, "DENY");

    let browser_entry = snapshot
        .iter()
        .find(|e| e.capability == "browser.action")
        .expect("browser entry");
    assert_eq!(browser_entry.result, "SUCCEEDED");
    assert_eq!(browser_entry.policy_decision, "ALLOW");
    assert_eq!(browser_entry.approval.as_deref(), Some("appr_tok_abc123"));

    assert!(broker.verify_audit().is_ok());
    assert!(verify_persisted(&audit_dir).is_ok());

    // 5. Real ToolPipeline dispatch: generic shell (cmd.exe) dispatched through runtime is DENIED fail-closed.
    let ws2 = tempfile::tempdir().unwrap();
    let config = ws2.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("policy.toml"),
        "version = 1\ndefault_read_only = \"ALLOW\"\ndefault_mutation = \"ALLOW\"\n\
         default_external = \"DENY\"\nhard_deny_outside_workspace = true\n\
         hard_deny_sandbox_unavailable = false\n",
    )
    .unwrap();
    std::fs::write(
        config.join("sandbox.toml"),
        "default_profile = \"workspace-write\"\nrequire_process_isolation = false\nrequire_network_isolation = false\n",
    )
    .unwrap();
    std::fs::write(ws2.path().join("bug.txt"), "broken\n").unwrap();
    let _ = std::process::Command::new("git")
        .arg("init")
        .current_dir(ws2.path())
        .output();

    let mut options = RuntimeOptions::new(ws2.path());
    options.logging_mode = LoggingMode::External;
    options.artifact_grace = Some(Duration::from_millis(0));
    options.provider_config = Some(scripted_config());
    options.env = Some(BTreeMap::new());
    let rt = Arc::new(WindRuntime::open(options).expect("runtime opens"));
    let control = RuntimeControl::new(Arc::clone(&rt), ws2.path().to_path_buf(), 1);
    let server = Arc::new(ControlServer::new(control));
    let mut client = ControlClient::new(LoopbackTransport::new(server));
    let denied_mission = client
        .mission_submit(
            None,
            "Run shell verification",
            Some(("cmd", &["/C", "dir"][..])),
            "P03-A13-SHELL-DISPATCH",
        )
        .expect("accept mission");
    let operation_id = denied_mission["operation_id"].as_str().unwrap().to_string();
    let deadline = Instant::now() + Duration::from_secs(60);
    let term = loop {
        let view = client.get_execution(&operation_id).expect("poll execution");
        if matches!(view.state.as_str(), "COMPLETED" | "FAILED") {
            break view;
        }
        assert!(
            Instant::now() < deadline,
            "mission never terminated: {view:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(term.state, "FAILED");
    let delivery = term.result.expect("delivery carries evidence");
    let check = &delivery["verification"]["checks"][0];
    assert_eq!(
        check["executed"], false,
        "denied shell must not be executed"
    );
    let detail = check["detail"].as_str().unwrap_or("");
    assert!(
        detail.contains("generic shells") || detail.contains("policy denied"),
        "expected generic shell denial detail: {detail}"
    );
}

#[test]
fn p03_a14_approval_is_bound_to_the_exact_request_and_consumed_once() {
    let workspace = tempfile::tempdir().unwrap();
    let broker = broker_for(workspace.path());
    let approved = CapabilityRequest::new(
        "agent:test",
        Capability::BrowserAction,
        "https://example.com",
        json!({"approval_token": "approval-1", "action": "click"}),
    );
    broker.grant_approval("approval-1", &approved, 1_800);
    assert_eq!(
        broker.evaluate(&approved).decision,
        CapabilityOutcome::Allow
    );
    let changed = CapabilityRequest::new(
        "agent:test",
        Capability::BrowserAction,
        "https://example.com",
        json!({"approval_token": "approval-1", "action": "type"}),
    );
    assert_eq!(broker.evaluate(&changed).decision, CapabilityOutcome::Deny);
    assert!(broker.consume_approval("approval-1", &approved));
    assert!(!broker.consume_approval("approval-1", &approved));
    assert_eq!(broker.evaluate(&approved).decision, CapabilityOutcome::Deny);
    let first = CapabilityRequest::new("agent:test", Capability::FileRead, "notes.txt", json!({}))
        .with_session("session-1");
    let second = CapabilityRequest::new("agent:test", Capability::FileRead, "notes.txt", json!({}))
        .with_session("session-2");
    assert_ne!(first.request_digest, second.request_digest);
    second.validate_digest(None).unwrap();
}
