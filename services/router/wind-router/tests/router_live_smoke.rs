//! Live smoke/benchmark harness (ADR-017 §9 Phase 7).
//!
//! Ignored by default: it needs a real provider credential and network. It
//! starts the **real `wind-router` binary** with
//! `fixtures/router_live_smoke/router.json`, submits the fixed dataset with
//! `workers` concurrent clients, records per-task outcome/attempts/usage and
//! prints a machine-readable report on stdout:
//!
//! ```text
//! cargo test -p wind-router --test router_live_smoke -- --ignored --nocapture
//! ```
//!
//! `scripts/router-live-smoke.ps1` wraps this and stores binary/config/dataset
//! hashes plus the report under `evidence/router-live-smoke/<utc>/`. CI never
//! runs it (CI forbids provider credentials).

#![allow(clippy::result_large_err)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use futures_util::stream::{self, StreamExt};

use wind_kernel::{SessionId, TurnId};
use wind_model::domain::{
    ChatMessage, ChatRole, ContentBlock, GenerationOptions, RequestTimeouts, Timestamp,
};
use wind_router::{CreateRequest, RequestBudget, RequestState, RouterClient, SseControl};

#[derive(Debug, Deserialize)]
struct Dataset {
    dataset_id: String,
    provider: String,
    model: String,
    workers: usize,
    tasks: Vec<TaskSpec>,
}

#[derive(Debug, Deserialize)]
struct TaskSpec {
    id: String,
    category: String,
    prompt: String,
    #[serde(default)]
    expect: Option<String>,
}

#[derive(Debug, serde::Serialize)]
struct TaskReport {
    id: String,
    category: String,
    state: String,
    elapsed_ms: u128,
    attempts: u32,
    reward: u32,
    error_kind: Option<String>,
    usage: serde_json::Value,
}

/// Kills the router process when the test ends, including on panic.
struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn repo_root() -> PathBuf {
    // `CARGO_MANIFEST_DIR` is `services/router/wind-router`; reach the
    // repository root before resolving the shared live-smoke fixture.
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn sha256_file(path: &Path) -> String {
    let bytes = std::fs::read(path).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn pick_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("ephemeral port");
    let port = listener.local_addr().expect("local addr").port();
    drop(listener);
    port
}

fn build_request(task: &TaskSpec, model: &str) -> CreateRequest {
    CreateRequest {
        request_id: format!("mreq_smoke_{}", task.id),
        session_id: SessionId::new(format!("ses_smoke_{}", task.id)).expect("session id"),
        turn_id: TurnId::new(format!("trn_smoke_{}", task.id)).expect("turn id"),
        idempotency_key: format!("idem-smoke-{}", task.id),
        payload_hash: String::new(),
        model_id: model.to_string(),
        provider_id: None,
        messages: vec![ChatMessage {
            role: ChatRole::User,
            blocks: vec![ContentBlock::Text {
                text: task.prompt.clone(),
            }],
        }],
        tools: Vec::new(),
        settings: GenerationOptions::default(),
        provider_options: None,
        timeouts: RequestTimeouts::default(),
        budget: RequestBudget {
            time_budget_ms: Some(300_000),
            ..RequestBudget::default()
        },
        routing_profile: None,
        correlation_id: format!("corr_smoke_{}", task.id),
    }
    .with_computed_hash()
}

fn normalize(text: &str) -> String {
    text.to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Send-safe no-op sink (a capturing closure would make the spawned future
/// non-`Send`).
fn keep_going(_seq: u64, _event: &wind_model::domain::ModelStreamEvent) -> SseControl {
    SseControl::Continue
}

/// One diagnostic task: submit, follow to terminal, score the expectation.
async fn run_task(client: &RouterClient, task: TaskSpec, model: &str) -> TaskReport {
    let request = build_request(&task, model);
    let request_id = request.request_id.clone();
    let started = Instant::now();
    if let Err(error) = client.submit(&request).await {
        return TaskReport {
            id: task.id,
            category: task.category,
            state: "submit_failed".to_string(),
            elapsed_ms: started.elapsed().as_millis(),
            attempts: 0,
            reward: 0,
            error_kind: Some(error.to_string()),
            usage: serde_json::Value::Null,
        };
    }
    let _ = client
        .stream_until_terminal(&request_id, 0, &mut keep_going)
        .await;
    let status = client.status(&request_id).await.expect("terminal status");
    let text = status
        .final_response
        .as_ref()
        .map(|response| response.text.clone())
        .unwrap_or_default();
    let reward = task
        .expect
        .as_ref()
        .map(|expect| u32::from(normalize(&text).contains(&normalize(expect))))
        .unwrap_or(1);
    let usage = status
        .final_response
        .as_ref()
        .map(|response| serde_json::to_value(&response.usage).unwrap_or_default())
        .unwrap_or(serde_json::Value::Null);
    TaskReport {
        id: task.id,
        category: task.category,
        state: format!("{:?}", status.state),
        elapsed_ms: started.elapsed().as_millis(),
        attempts: status.attempts_count,
        reward: if status.state == RequestState::Succeeded {
            reward
        } else {
            0
        },
        error_kind: status
            .error
            .as_ref()
            .map(|error| format!("{:?}", error.kind)),
        usage,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "live provider smoke; requires OPENROUTER_API_KEY and network"]
async fn live_smoke_against_the_router_binary() {
    assert!(
        std::env::var("OPENROUTER_API_KEY").is_ok(),
        "OPENROUTER_API_KEY is required for the live smoke"
    );
    let root = repo_root();
    let fixture_dir = root.join("fixtures/router_live_smoke");
    let dataset_path = fixture_dir.join("dataset.json");
    let config_path = fixture_dir.join("router.json");
    let dataset: Dataset =
        serde_json::from_str(&std::fs::read_to_string(&dataset_path).expect("dataset readable"))
            .expect("dataset parses");
    assert!(
        dataset.workers >= 2,
        "the diagnostic run uses at least two workers"
    );

    let token = "live-smoke-token";
    let port = pick_port();
    let temp = tempfile::tempdir().expect("temp dir");
    let db_path = temp.path().join("router.db");
    let binary = env!("CARGO_BIN_EXE_wind-router");
    let child = Command::new(binary)
        .env("WIND_ROUTER_ADDR", format!("127.0.0.1:{port}"))
        .env("WIND_ROUTER_TOKEN", token)
        .env("WIND_ROUTER_DB", &db_path)
        .env("WIND_ROUTER_CONFIG", &config_path)
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn wind-router");
    let _guard = ChildGuard(child);

    let base_url = format!("http://127.0.0.1:{port}");
    let client = RouterClient::new(base_url, Some(token.to_string())).expect("client");
    let ready_deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if matches!(client.health_ready().await, Ok(true)) {
            break;
        }
        assert!(
            Instant::now() < ready_deadline,
            "wind-router never became ready"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let meta = client.meta().await.expect("meta");

    let tasks: Vec<TaskSpec> = dataset
        .tasks
        .iter()
        .map(|task| TaskSpec {
            id: task.id.clone(),
            category: task.category.clone(),
            prompt: task.prompt.clone(),
            expect: task.expect.clone(),
        })
        .collect();
    let model = dataset.model.clone();
    let mut reports: Vec<TaskReport> = stream::iter(tasks)
        .map(|task| run_task(&client, task, &model))
        .buffer_unordered(dataset.workers)
        .collect()
        .await;
    reports.sort_by(|left, right| left.id.cmp(&right.id));

    let metrics_text = client.metrics_text().await.unwrap_or_default();
    let succeeded = reports
        .iter()
        .filter(|report| report.state == "Succeeded")
        .count();
    let total = reports.len();
    let rewards: u32 = reports.iter().map(|report| report.reward).sum();
    let attempts_total: u32 = reports.iter().map(|report| report.attempts).sum();
    let usage_known = reports
        .iter()
        .filter(|report| {
            report
                .usage
                .get("input_tokens")
                .map(|value| !value.is_null())
                .unwrap_or(false)
        })
        .count();
    let report = serde_json::json!({
        "dataset_id": dataset.dataset_id,
        "dataset_sha256": sha256_file(&dataset_path),
        "config_sha256": sha256_file(&config_path),
        "binary_sha256": sha256_file(Path::new(binary)),
        "provider": dataset.provider,
        "model": dataset.model,
        "workers": dataset.workers,
        "service_version": meta.service_version,
        "api_version": meta.api_version,
        "finished_at_utc": Timestamp::now_utc().to_rfc3339_utc(),
        "summary": {
            "total": total,
            "succeeded": succeeded,
            "failed": total - succeeded,
            "rewards": rewards,
            "attempts_total": attempts_total,
            "usage_known": usage_known,
            "usage_unknown": total - usage_known,
        },
        "tasks": reports,
        "router_metrics": metrics_text,
    });
    let encoded = serde_json::to_string_pretty(&report).expect("report json");
    if let Ok(dir) = std::env::var("WIND_ROUTER_LIVE_EVIDENCE_DIR") {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("evidence dir");
        std::fs::write(dir.join("report.json"), &encoded).expect("report write");
    }
    println!("ROUTER_LIVE_SMOKE_REPORT {encoded}");

    assert_eq!(total, 8, "the fixed dataset has eight diagnostic tasks");
    assert!(
        succeeded * 4 >= total * 3,
        "at least 75% of the diagnostic tasks must succeed: {succeeded}/{total}"
    );
    assert!(
        reports.iter().all(|report| report.attempts >= 1),
        "every accepted request must have opened a physical attempt"
    );
    assert!(
        metrics_text.contains(&format!(
            "wind_router_requests_total{{outcome=\"submitted\"}} {total}"
        )),
        "router metrics must count every submission"
    );
}
