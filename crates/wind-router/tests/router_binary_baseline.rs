//! WA01 B09 — baseline run of the compiled `wind-router` binary.
//!
//! The phase-7 suites exercise the service in-process (or with the scripted
//! backend). This baseline starts the real binary with a production config and
//! records the operational surface the plan requires: `/health/live`,
//! `/health/ready`, `/metrics`, `/v1/admin/prune` and a full kill/restart
//! sweep. The report is printed as JSON and, when `WIND_BASELINE_REPORT` is
//! set, written there for evidence collection.

#![allow(clippy::result_large_err)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use wind_kernel::{SessionId, TurnId};
use wind_model::domain::{
    ChatMessage, ChatRole, ContentBlock, GenerationOptions, ModelStreamEvent, RequestTimeouts,
};
use wind_router::{
    CreateRequest, RequestBudget, RequestState, RouterAdmin, SseControl, API_VERSION,
};

/// Production config exercised by the binary baseline. The scripted protocol
/// keeps it offline; `terminal_retention_ms = 1` makes the explicit prune
/// observable.
const BASELINE_CONFIG: &str = r#"
{
  "service": {
    "retention": { "terminal_retention_ms": 1, "max_terminal_requests": 1000, "prune_interval_ms": 600000 },
    "timeouts": { "attempt_timeout_ms": 10000 },
    "dispatch": { "max_total_attempts": 2, "max_attempts_per_key": 1, "max_transport_slots": 2 }
  },
  "providers": [
    {
      "id": "scripted-main",
      "provider": "scripted",
      "protocol": "scripted",
      "scenario": "text-basic",
      "credential_ref": "env://WIND_ROUTER_BASELINE_KEY",
      "model": "scripted/main"
    }
  ],
  "credentials": [
    {
      "credential_id": "cred_scripted_primary",
      "secret_ref": "env://WIND_ROUTER_BASELINE_KEY",
      "provider_id": "scripted",
      "quota_group": "scripted:baseline",
      "concurrency_limit": 1
    }
  ],
  "access": { "mode": "free_only", "unknown_model_policy": "deny" }
}
"#;

const CREDENTIAL_ENV: &str = "WIND_ROUTER_BASELINE_KEY";

fn router_binary() -> PathBuf {
    if let Some(path) = option_env!("CARGO_BIN_EXE_wind-router") {
        return PathBuf::from(path);
    }
    if let Some(path) = option_env!("CARGO_BIN_EXE_wind_router") {
        return PathBuf::from(path);
    }
    let mut dir = std::env::current_exe().expect("test executable path");
    dir.pop();
    if dir.ends_with("deps") {
        dir.pop();
    }
    dir.join(format!("wind-router{}", std::env::consts::EXE_SUFFIX))
}

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().expect("local addr").port()
}

struct BaselineRouter {
    child: Option<Child>,
    base_url: String,
    token: String,
    port: u16,
    db: PathBuf,
    config: PathBuf,
}

impl BaselineRouter {
    fn spawn(db: &Path, config: &Path, port: u16) -> Self {
        let token = format!("b09-{}", std::process::id());
        let child = Command::new(router_binary())
            .env("WIND_ROUTER_ADDR", format!("127.0.0.1:{port}"))
            .env("WIND_ROUTER_TOKEN", &token)
            .env("WIND_ROUTER_DB", db)
            .env("WIND_ROUTER_CONFIG", config)
            .env(CREDENTIAL_ENV, "baseline-key")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn wind-router process");
        Self {
            child: Some(child),
            base_url: format!("http://127.0.0.1:{port}"),
            token,
            port,
            db: db.to_path_buf(),
            config: config.to_path_buf(),
        }
    }

    fn admin(&self) -> RouterAdmin {
        RouterAdmin::new(self.base_url.clone(), Some(self.token.clone())).expect("admin client")
    }

    fn wait_healthy(&self) -> Result<(), String> {
        let admin = self.admin();
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if matches!(admin.health_live(), Ok(true)) && matches!(admin.health_ready(), Ok(true)) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Err(format!("{} did not become healthy", self.base_url))
    }

    fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn restart(&mut self) {
        self.kill();
        let mut restarted = Self::spawn(&self.db, &self.config, self.port);
        restarted
            .wait_healthy()
            .expect("restarted router is healthy");
        self.child = restarted.child.take();
    }
}

impl Drop for BaselineRouter {
    fn drop(&mut self) {
        self.kill();
    }
}

fn create_request(request_id: &str, session_id: &str) -> CreateRequest {
    CreateRequest {
        request_id: request_id.to_string(),
        session_id: SessionId::new(session_id).unwrap(),
        turn_id: TurnId::new("trn_b09_baseline").unwrap(),
        idempotency_key: format!("idem-{request_id}"),
        payload_hash: String::new(),
        model_id: "scripted/main".to_string(),
        provider_id: None,
        messages: vec![ChatMessage {
            role: ChatRole::User,
            blocks: vec![ContentBlock::Text {
                text: "baseline".to_string(),
            }],
        }],
        tools: Vec::new(),
        settings: GenerationOptions::default(),
        provider_options: None,
        timeouts: RequestTimeouts::default(),
        budget: RequestBudget::default(),
        routing_profile: None,
        correlation_id: "corr_b09_baseline".to_string(),
    }
    .with_computed_hash()
}

fn wait_terminal(admin: &RouterAdmin, request_id: &str) -> wind_router::RequestStatusResponse {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let status = admin.status(request_id).expect("status query");
        if status.state.is_terminal() {
            return status;
        }
        assert!(Instant::now() < deadline, "request never terminalized");
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn router_binary_baseline_health_metrics_prune_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("router.db");
    let config_path = dir.path().join("router.json");
    std::fs::write(&config_path, BASELINE_CONFIG).unwrap();

    let mut router = BaselineRouter::spawn(&db, &config_path, free_port());
    router.wait_healthy().expect("initial router is healthy");
    let admin = router.admin();

    let live = admin.health_live().expect("health/live");
    let ready = admin.health_ready().expect("health/ready");
    assert!(live && ready, "the binary must report live and ready");

    let meta = admin.meta().expect("meta");
    assert_eq!(meta.api_version, API_VERSION);
    assert!(!meta.service_version.is_empty());

    // Terminal requests first, then metrics must expose attempt/request data.
    for id in ["mreq_baseline_a", "mreq_baseline_b"] {
        admin
            .submit(&create_request(id, "ses_b09_baseline"))
            .expect("submit");
        let terminal = wait_terminal(&admin, id);
        assert_eq!(terminal.state, RequestState::Succeeded, "{id}");
        assert_eq!(terminal.attempts_count, 1, "{id}");
        let mut text = String::new();
        admin
            .stream_events(id, 0, |_seq, event| {
                if let ModelStreamEvent::TextDelta { text: delta } = event {
                    text.push_str(delta);
                }
                SseControl::Continue
            })
            .expect("stream committed events");
        assert_eq!(text, "Hello from WindAgent", "{id}");
    }
    assert_eq!(admin.list(100).expect("list").len(), 2);

    let metrics = admin.metrics().expect("metrics");
    assert!(
        metrics.contains("# HELP wind_router_requests_total")
            && metrics.contains("wind_router_attempts_total"),
        "metrics exposition must carry the router counters:\n{metrics}"
    );

    // Explicit admin prune with a 1ms terminal retention removes both requests.
    let pruned = admin.prune().expect("admin prune");
    assert_eq!(pruned, 2, "both terminal requests must be pruned");
    assert!(admin.list(100).expect("list").is_empty());

    // Restart sweep: the pruned state is durable and the service recovers.
    router.restart();
    let admin = router.admin();
    assert!(admin.health_ready().expect("health/ready after restart"));
    assert!(
        admin.list(100).expect("list after restart").is_empty(),
        "pruned requests must not resurrect across a restart"
    );
    assert!(
        admin
            .metrics()
            .expect("metrics after restart")
            .contains("wind_router_requests_total"),
        "metrics must be served after a restart"
    );
    admin
        .submit(&create_request("mreq_baseline_c", "ses_b09_baseline"))
        .expect("submit after restart");
    assert_eq!(
        wait_terminal(&admin, "mreq_baseline_c").state,
        RequestState::Succeeded,
        "the restarted service must accept new logical requests"
    );

    let report = serde_json::json!({
        "component": "wind-router-binary-baseline",
        "health_live": live,
        "health_ready": ready,
        "api_version": meta.api_version,
        "service_version": meta.service_version,
        "metrics_excerpt_lines": metrics
            .lines()
            .filter(|line| line.starts_with("wind_router_requests_total")
                || line.starts_with("wind_router_attempts_total"))
            .take(8)
            .collect::<Vec<_>>(),
        "pruned_requests": pruned,
        "restart_ready": true,
        "post_restart_request": "Succeeded"
    });
    let text = serde_json::to_string_pretty(&report).unwrap();
    println!("{text}");
    if let Ok(path) = std::env::var("WIND_BASELINE_REPORT") {
        std::fs::write(path, text).expect("write baseline report");
    }
}
