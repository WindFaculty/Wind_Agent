//! PH20 (TASK-ORCH-020): GitHub polling triggers and local loopback webhooks,
//! exercised through the real host binary with a fake `gh` on PATH (no
//! network), mock providers and a local HTTP client.

mod common;

use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use common::{HostProcess, MockProvider, MockStep, ProfileFixture, error_code, tool};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const SECRET: &str = "0123456789abcdef";

fn hidden_command(program: &str, args: &[&str], cwd: &Path) -> Output {
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(0x08000000);
    }
    command
        .args(args)
        .current_dir(cwd)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .env("GIT_TERMINAL_PROMPT", "0");
    command.output().expect("run command")
}

fn git(cwd: &Path, args: &[&str]) {
    let output = hidden_command("git", args, cwd);
    assert!(
        output.status.success(),
        "git {args:?} failed: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn git_repo(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("repo temp");
    let root = dir.path();
    for (path, content) in files {
        let target = root.join(path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).expect("dir");
        }
        fs::write(&target, content).expect("write file");
    }
    git(root, &["init", "--quiet"]);
    git(root, &["config", "user.name", "Test"]);
    git(root, &["config", "user.email", "test@example.com"]);
    git(root, &["branch", "-M", "main"]);
    git(root, &["add", "."]);
    git(root, &["commit", "--quiet", "-m", "init"]);
    dir
}

fn fake_gh_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("fake gh temp");
    #[cfg(windows)]
    {
        let script = dir.path().join("gh.cmd");
        let content = r#"@echo off
setlocal
if "%1"=="run" if "%2"=="view" goto run_view
if not "%1"=="api" exit /b 1
if "%2"=="user" goto user
>>"%PH20_FAKE_GH_DIR%\calls.log" echo "%*"
set "MODE=200"
if exist "%PH20_FAKE_GH_DIR%\mode.txt" set /p MODE=<"%PH20_FAKE_GH_DIR%\mode.txt"
echo "%*" | findstr /C:"actions/runs" >nul && goto actions
echo "%*" | findstr /C:"pulls/comments" >nul && goto comments
echo "%*" | findstr /C:"issues/comments" >nul && goto comments
echo "%*" | findstr /C:"repos/owner/repo/issues" >nul && goto issue_bodies
echo "%*" | findstr /C:"repos/owner/repo/pulls" >nul && goto pulls
exit /b 1
:user
echo alice
exit /b 0
:run_view
set "MODE=200"
if exist "%PH20_FAKE_GH_DIR%\mode.txt" set /p MODE=<"%PH20_FAKE_GH_DIR%\mode.txt"
if "%MODE%"=="nolog" (
  echo gh: run view failed 1>&2
  exit /b 1
)
echo FAIL_FIXTURE_MARKER tests::thing failed
exit /b 0
:actions
if "%MODE%"=="304" goto not_modified
if "%MODE%"=="auth" goto auth
if "%MODE%"=="ratelimit" goto ratelimit
echo HTTP/1.1 200 OK
echo ETag: "e1"
echo.
echo {"workflow_runs":[{"id":12345,"name":"CI","head_branch":"main","conclusion":"failure","html_url":"https://example.invalid/12345","actor":{"login":"alice"},"updated_at":"2026-01-01T00:00:00Z"}]}
exit /b 0
:not_modified
echo HTTP/1.1 304 Not Modified
echo ETag: "e1"
echo.
exit /b 0
:auth
echo To get started with GitHub CLI, please run: gh auth login 1>&2
exit /b 1
:ratelimit
echo HTTP/1.1 403 Forbidden
echo x-ratelimit-remaining: 0
echo x-ratelimit-reset: 4102444800
echo.
echo {"message":"API rate limit exceeded"}
exit /b 0
:pulls
echo HTTP/1.1 200 OK
echo ETag: "p1"
echo.
echo []
exit /b 0
:comments
echo HTTP/1.1 200 OK
echo ETag: "c1"
echo.
echo []
exit /b 0
:issue_bodies
echo HTTP/1.1 200 OK
echo ETag: "i1"
echo.
type "%PH20_FAKE_GH_DIR%\issues.json"
exit /b 0
"#;
        fs::write(&script, content.replace('\n', "\r\n")).expect("write fake gh.cmd");
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let script = dir.path().join("gh");
        let content = r#"#!/bin/sh
DIR="$PH20_FAKE_GH_DIR"
MODE=200
[ -f "$DIR/mode.txt" ] && MODE=$(cat "$DIR/mode.txt")
if [ "$1" = "run" ] && [ "$2" = "view" ]; then
  if [ "$MODE" = "nolog" ]; then echo "gh: run view failed" >&2; exit 1; fi
  echo "FAIL_FIXTURE_MARKER tests::thing failed"
  exit 0
fi
if [ "$1" = "api" ] && [ "$2" = "user" ]; then echo alice; exit 0; fi
echo "$@" >> "$DIR/calls.log"
case "$*" in
  *actions/runs*)
    case "$MODE" in
      304) printf 'HTTP/1.1 304 Not Modified\nETag: "e1"\n\n' ;;
      auth) echo "To get started with GitHub CLI, please run: gh auth login" >&2; exit 1 ;;
      ratelimit) printf 'HTTP/1.1 403 Forbidden\nx-ratelimit-remaining: 0\nx-ratelimit-reset: 4102444800\n\n{"message":"API rate limit exceeded"}' ;;
      *) printf 'HTTP/1.1 200 OK\nETag: "e1"\n\n{"workflow_runs":[{"id":12345,"name":"CI","head_branch":"main","conclusion":"failure","html_url":"https://example.invalid/12345","actor":{"login":"alice"},"updated_at":"2026-01-01T00:00:00Z"}]}' ;;
    esac
    exit 0 ;;
  *pulls/comments*|*issues/comments*) printf 'HTTP/1.1 200 OK\nETag: "c1"\n\n[]'; exit 0 ;;
  *repos/owner/repo/issues*)
    printf 'HTTP/1.1 200 OK\nETag: "i1"\n\n'
    cat "$DIR/issues.json"
    exit 0 ;;
  *repos/owner/repo/pulls*) printf 'HTTP/1.1 200 OK\nETag: "p1"\n\n[]'; exit 0 ;;
esac
exit 1
"#;
        fs::write(&script, content).expect("write fake gh");
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();
    }
    dir
}

fn set_mode(fake: &tempfile::TempDir, mode: &str) {
    fs::write(fake.path().join("mode.txt"), format!("{mode}\n")).expect("mode");
}

fn calls_log(fake: &tempfile::TempDir) -> String {
    fs::read_to_string(fake.path().join("calls.log")).unwrap_or_default()
}

fn set_mock_credential(host: &mut HostProcess, provider: &str) {
    let res = host.request(
        "debug/set_test_credential",
        json!({ "provider_id": provider, "value": "wa-test-key" }),
    );
    assert!(res.get("error").is_none(), "{res}");
}

fn configure_settings(
    host: &mut HostProcess,
    triggers_enabled: bool,
    webhook_port: u16,
    webhook_bind: &str,
    rate_limit: u64,
) {
    let mut settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    settings["git_ai"] = json!({
        "enabled": true,
        "model_ref": { "provider_id": "mock", "model_id": "mock" }
    });
    settings["orchestration"] = json!({
        "enabled": true,
        "min_free_disk_gb": 0,
        "triggers": {
            "enabled": triggers_enabled,
            "webhook_bind": webhook_bind,
            "webhook_port": webhook_port,
            "webhook_rate_limit_per_min": rate_limit,
            "default_poll_interval_secs": 60
        }
    });
    let saved = host.request("settings/update", json!({ "settings": settings }));
    assert!(saved.get("error").is_none(), "{saved}");
}

fn template(model_ref: &str) -> Value {
    let (provider, model) = model_ref.split_once('/').expect("provider/model");
    json!({
        "objective_template": "Xử lý {event_type} {repo}",
        "task_title_template": "Trigger {event_id}",
        "task_spec_template": "Làm việc:\n{untrusted_content}",
        "model_ref": { "provider_id": provider, "model_id": model },
        "max_runs_per_hour": 10,
        "cooldown_secs": 0
    })
}

fn spawn_trigger_host(
    profile: &ProfileFixture,
    workspace: &Path,
    fake: &tempfile::TempDir,
    triggers_enabled: bool,
    webhook_port: u16,
) -> (HostProcess, String) {
    let system_path = std::env::var("PATH").unwrap_or_default();
    let sep = if cfg!(windows) { ";" } else { ":" };
    let path = format!("{}{sep}{system_path}", fake.path().display());
    let mut host = HostProcess::spawn_with_env(
        profile,
        true,
        &[
            ("PATH", path),
            (
                "PH20_FAKE_GH_DIR",
                fake.path().to_string_lossy().into_owned(),
            ),
        ],
    );
    host.initialize();
    set_mock_credential(&mut host, "mock");
    set_mock_credential(&mut host, "mock-worker");
    set_mock_credential(&mut host, "mock-bg");
    let workspace_id = host.open_workspace(workspace);
    configure_settings(&mut host, triggers_enabled, webhook_port, "127.0.0.1", 60);
    (host, workspace_id)
}

fn orch_runs(host: &mut HostProcess) -> Vec<Value> {
    let response = host.request("orch/run.list", json!({}));
    assert!(response.get("error").is_none(), "{response}");
    response["result"]["runs"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn wait_for_orch_runs(host: &mut HostProcess, count: usize, timeout: Duration) -> Vec<Value> {
    let deadline = Instant::now() + timeout;
    loop {
        let runs = orch_runs(host);
        if runs.len() >= count || Instant::now() >= deadline {
            return runs;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn wait_for_task_completed(host: &mut HostProcess, run_id: &str, timeout: Duration) -> Value {
    let deadline = Instant::now() + timeout;
    loop {
        let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
        if detail["result"]["tasks"][0]["state"] == "completed" {
            return detail["result"].clone();
        }
        if Instant::now() >= deadline {
            panic!("timeout waiting for trigger run {run_id}: {detail}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn wait_for_attention_item(
    host: &mut HostProcess,
    run_id: &str,
    predicate: impl Fn(&Value) -> bool,
    timeout: Duration,
) -> Value {
    let deadline = Instant::now() + timeout;
    loop {
        let response = host.request("orch/attention.list", json!({}));
        if let Some(item) = response["result"]["items"]
            .as_array()
            .and_then(|items| {
                items
                    .iter()
                    .find(|item| item["run_id"] == run_id && predicate(item))
            })
            .cloned()
        {
            return item;
        }
        if Instant::now() >= deadline {
            let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
            panic!("timeout waiting for attention item {run_id}: {response} detail {detail}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn worker_done_step() -> MockStep {
    MockStep::ToolCalls(vec![tool(
        "orch_done",
        json!({
            "outcome": "succeeded",
            "summary": "Đã xử lý sự kiện. Kiểm tra xong. Không còn gì.",
            "files_modified": []
        }),
    )])
}

fn hmac_sha256_hex(secret: &str, body: &[u8]) -> String {
    let mut block = [0u8; 64];
    let key = secret.as_bytes();
    if key.len() > 64 {
        let digest = Sha256::digest(key);
        block[..digest.len()].copy_from_slice(&digest);
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    for byte in block {
        inner.update([byte ^ 0x36]);
    }
    inner.update(body);
    let inner_digest = inner.finalize();
    let mut outer = Sha256::new();
    for byte in block {
        outer.update([byte ^ 0x5c]);
    }
    outer.update(inner_digest);
    let digest = outer.finalize();
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn free_loopback_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind probe port");
    listener.local_addr().expect("probe addr").port()
}

struct WebhookResponse {
    status: u16,
    body: Value,
}

async fn post_webhook(
    client: &reqwest::Client,
    url: &str,
    event: &str,
    signature: Option<String>,
    body: &Value,
) -> WebhookResponse {
    let raw = serde_json::to_vec(body).expect("encode body");
    let mut request = client
        .post(url)
        .header("content-type", "application/json")
        .header("x-github-event", event)
        .body(raw);
    if let Some(signature) = signature {
        request = request.header("x-hub-signature-256", signature);
    }
    let response = request.send().await.expect("webhook request");
    let status = response.status().as_u16();
    let body: Value = response.json().await.unwrap_or(Value::Null);
    WebhookResponse { status, body }
}

async fn signed_post(
    client: &reqwest::Client,
    url: &str,
    event: &str,
    secret: &str,
    body: &Value,
) -> WebhookResponse {
    let raw = serde_json::to_vec(body).expect("encode body");
    let signature = format!("sha256={}", hmac_sha256_hex(secret, &raw));
    post_webhook(client, url, event, Some(signature), body).await
}

// ---------------------------------------------------------------------------
// F20 poll: check failure -> one Run with log in spec; 304 -> nothing
// ---------------------------------------------------------------------------

#[test]
fn f20_poll_check_failure_creates_one_run_and_304_does_nothing() {
    let mock = MockProvider::start(vec![worker_done_step()]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let repo = git_repo(&[("README.md", "hello\n")]);
    let fake = fake_gh_dir();
    set_mode(&fake, "200");
    let (mut host, workspace_id) = spawn_trigger_host(&profile, repo.path(), &fake, true, 0);

    let upsert = host.request(
        "orch/trigger.upsert",
        json!({
            "trigger": {
                "id": "gh-ci",
                "name": "GitHub CI",
                "enabled": true,
                "kind": "github_poll",
                "workspace_id": workspace_id,
                "github_poll": {
                    "repo": "owner/repo",
                    "events": ["check_failed"],
                    "branch": "main",
                    "poll_interval_secs": 60
                },
                "template": template("mock/mock"),
                "allowed_actors": ["Alice"]
            }
        }),
    );
    assert!(upsert.get("error").is_none(), "{upsert}");
    assert_eq!(upsert["result"]["trigger"]["allowed_actors"][0], "alice");
    assert_eq!(upsert["result"]["trigger"]["has_secret"], false);

    let polled = host.request("orch/trigger.poll", json!({ "trigger_id": "gh-ci" }));
    assert!(polled.get("error").is_none(), "{polled}");
    assert_eq!(polled["result"]["status"], "polled", "{polled}");
    assert_eq!(polled["result"]["runs_created"], 1, "{polled}");
    let runs = wait_for_orch_runs(&mut host, 1, Duration::from_secs(10));
    assert_eq!(runs.len(), 1, "{runs:?}");
    let run_id = runs[0]["id"].as_str().expect("run id").to_string();
    let detail = wait_for_task_completed(&mut host, &run_id, Duration::from_secs(60));
    assert_eq!(detail["dispatches"][0]["state"], "completed", "{detail}");
    assert_eq!(detail["dispatches"][0]["worker"]["state"], "succeeded");
    assert_eq!(detail["dispatches"][0]["worker"]["isolation"], "worktree");
    // The worker sees the CI log inside the untrusted block, and the
    // coordinator session is not woken (exactly one model request).
    let requests = mock.requests();
    assert_eq!(
        requests.len(),
        1,
        "coordinator must not be woken: {requests:?}"
    );
    let first = requests[0].to_string();
    assert!(first.contains("FAIL_FIXTURE_MARKER"), "{first}");
    assert!(first.contains("<<<UNTRUSTED_EVENT_CONTENT"), "{first}");
    assert!(
        first.contains("<<<END_UNTRUSTED_EVENT_CONTENT>>>"),
        "{first}"
    );
    assert!(
        calls_log(&fake).contains("actions/runs"),
        "gh api not called: {}",
        calls_log(&fake)
    );

    // Terminal trigger Run creates one persisted attention result item.
    let attention = host.request("orch/attention.list", json!({}));
    assert!(attention.get("error").is_none(), "{attention}");
    let items = attention["result"]["items"]
        .as_array()
        .expect("attention items");
    assert_eq!(items.len(), 1, "{attention}");
    assert_eq!(items[0]["id"], format!("attn_{run_id}"));
    assert_eq!(items[0]["kind"], "trigger_result");
    assert_eq!(items[0]["run_id"], run_id);
    assert_eq!(items[0]["trigger_id"], "gh-ci");
    assert_eq!(items[0]["trigger_name"], "GitHub CI");
    assert_eq!(items[0]["trigger_kind"], "github_poll");
    assert_eq!(items[0]["event_type"], "check_failed");
    assert_eq!(items[0]["event_id"], "check_failed:owner/repo:12345");
    assert_eq!(items[0]["repo"], "owner/repo");
    assert_eq!(items[0]["check_id"], "12345");
    assert!(
        items[0]["event_title"]
            .as_str()
            .is_some_and(|title| title.contains("CI run 12345")),
        "{attention}"
    );
    assert_eq!(items[0]["outcome"], "succeeded");
    assert_eq!(
        items[0]["summary"],
        "Đã xử lý sự kiện. Kiểm tra xong. Không còn gì."
    );
    assert!(items[0]["worktree_id"].as_str().is_some(), "{attention}");
    assert!(items[0].get("changeset_id").is_none(), "{attention}");
    assert!(items[0].get("dismissed_ms").is_none(), "{attention}");
    let item_id = items[0]["id"].as_str().expect("item id").to_string();

    // 304 Not Modified: no new Run, ETag is sent back via If-None-Match.
    let listed = host.request("orch/trigger.list", json!({}));
    assert!(
        listed["result"]["states"][0]["etag"]
            .as_str()
            .is_some_and(|etag| etag.contains("e1")),
        "{listed}"
    );
    assert_eq!(listed["result"]["states"][0]["runs_created"], 1, "{listed}");
    set_mode(&fake, "304");
    let not_modified = host.request("orch/trigger.poll", json!({ "trigger_id": "gh-ci" }));
    assert!(not_modified.get("error").is_none(), "{not_modified}");
    assert_eq!(
        not_modified["result"]["status"], "not_modified",
        "{not_modified}"
    );
    assert_eq!(not_modified["result"]["runs_created"], 0, "{not_modified}");
    assert_eq!(not_modified["result"]["events"], 0, "{not_modified}");
    assert_eq!(orch_runs(&mut host).len(), 1);
    let log = calls_log(&fake);
    assert!(
        log.contains("If-None-Match") && log.contains("e1"),
        "missing If-None-Match header in gh calls: {log}"
    );

    // Same 200 payload again: dedup by event id, still one Run.
    set_mode(&fake, "200");
    let duplicate = host.request("orch/trigger.poll", json!({ "trigger_id": "gh-ci" }));
    assert!(duplicate.get("error").is_none(), "{duplicate}");
    assert_eq!(duplicate["result"]["runs_created"], 0, "{duplicate}");
    assert_eq!(duplicate["result"]["events"], 0, "{duplicate}");
    assert_eq!(orch_runs(&mut host).len(), 1);
    assert_eq!(mock.requests().len(), 1);
    let still_one = host.request("orch/attention.list", json!({}));
    assert_eq!(
        still_one["result"]["items"].as_array().map(Vec::len),
        Some(1),
        "{still_one}"
    );

    // Dismiss is idempotent and keeps the dedup row with dismissed_ms.
    let dismissed = host.request("orch/attention.dismiss", json!({ "item_id": item_id }));
    assert!(dismissed.get("error").is_none(), "{dismissed}");
    assert_eq!(dismissed["result"]["item_id"], item_id);
    let dismissed_ms = dismissed["result"]["dismissed_ms"]
        .as_u64()
        .expect("dismissed_ms");
    let again = host.request("orch/attention.dismiss", json!({ "item_id": item_id }));
    assert_eq!(again["result"]["dismissed_ms"], dismissed_ms, "{again}");
    let missing = host.request(
        "orch/attention.dismiss",
        json!({ "item_id": "attn_missing" }),
    );
    assert_eq!(error_code(&missing), "not_found", "{missing}");
    let blank = host.request("orch/attention.dismiss", json!({ "item_id": " " }));
    assert_eq!(error_code(&blank), "invalid_params", "{blank}");
    let after_dismiss = host.request("orch/attention.list", json!({}));
    assert_eq!(
        after_dismiss["result"]["items"][0]["dismissed_ms"].as_u64(),
        Some(dismissed_ms),
        "{after_dismiss}"
    );

    assert_eq!(host.shutdown().code(), Some(0));

    // The item is durable across a host restart.
    let (mut restarted, _) = spawn_trigger_host(&profile, repo.path(), &fake, true, 0);
    let persisted = restarted.request("orch/attention.list", json!({}));
    assert!(persisted.get("error").is_none(), "{persisted}");
    let persisted_items = persisted["result"]["items"]
        .as_array()
        .expect("persisted items");
    assert_eq!(persisted_items.len(), 1, "{persisted}");
    assert_eq!(persisted_items[0]["id"], item_id);
    assert_eq!(
        persisted_items[0]["dismissed_ms"].as_u64(),
        Some(dismissed_ms)
    );
    assert_eq!(persisted_items[0]["outcome"], "succeeded");
    assert_eq!(restarted.shutdown().code(), Some(0));
}

// ---------------------------------------------------------------------------
// F20 webhook: HMAC, dedup, allowlist, loopback, size and rate limits
// ---------------------------------------------------------------------------

#[test]
fn f20_webhook_hmac_dedup_allowlist_and_limits() {
    let mock = MockProvider::start(vec![worker_done_step()]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let repo = git_repo(&[("README.md", "hello\n")]);
    let fake = fake_gh_dir();
    let port = free_loopback_port();
    let (mut host, workspace_id) = spawn_trigger_host(&profile, repo.path(), &fake, true, port);

    // Non-loopback webhook bind is rejected by settings validation.
    let settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    let mut bad_settings = settings.clone();
    bad_settings["orchestration"]["triggers"]["webhook_bind"] = json!("0.0.0.0");
    let rejected = host.request("settings/update", json!({ "settings": bad_settings }));
    assert!(rejected.get("error").is_some(), "{rejected}");
    assert_eq!(error_code(&rejected), "invalid_params", "{rejected}");

    let upsert = host.request(
        "orch/trigger.upsert",
        json!({
            "trigger": {
                "id": "wh-1",
                "name": "Webhook 1",
                "enabled": true,
                "kind": "webhook",
                "workspace_id": workspace_id,
                "webhook": { "event_filter": ["pull_request.opened"] },
                "template": template("mock/mock"),
                "allowed_actors": ["alice"]
            },
            "webhook_secret": SECRET
        }),
    );
    assert!(upsert.get("error").is_none(), "{upsert}");
    assert_eq!(upsert["result"]["trigger"]["has_secret"], true);
    // The secret is never returned by list/upsert.
    let listed = host.request("orch/trigger.list", json!({}));
    assert!(!listed.to_string().contains(SECRET), "{listed}");

    let url = format!("http://127.0.0.1:{port}/webhook/wh-1");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("client");
    let pr_payload = json!({
        "action": "opened",
        "repository": { "full_name": "owner/repo" },
        "sender": { "login": "alice" },
        "pull_request": {
            "number": 7, "title": "Feature PR", "html_url": "https://example.invalid/pr/7",
            "head": { "sha": "abc123" }, "body": "Mô tả PR"
        }
    });

    // Valid delivery creates one Run.
    let first = runtime
        .block_on(async { signed_post(&client, &url, "pull_request", SECRET, &pr_payload).await });
    assert_eq!(first.status, 202, "{:?}", first.body);
    assert_eq!(first.body["ok"], true, "{:?}", first.body);
    let runs = wait_for_orch_runs(&mut host, 1, Duration::from_secs(10));
    assert_eq!(runs.len(), 1, "{runs:?}");
    let run_id = runs[0]["id"].as_str().expect("run id").to_string();
    let detail = wait_for_task_completed(&mut host, &run_id, Duration::from_secs(60));
    assert_eq!(detail["dispatches"][0]["state"], "completed");
    let first_request = mock.requests()[0].to_string();
    assert!(first_request.contains("Feature PR"), "{first_request}");
    assert!(first_request.contains("Mô tả PR"), "{first_request}");
    assert!(
        first_request.contains("<<<UNTRUSTED_EVENT_CONTENT"),
        "{first_request}"
    );

    // Webhook PR event produces a result attention item with repo + PR number.
    let attention = host.request("orch/attention.list", json!({}));
    let items = attention["result"]["items"]
        .as_array()
        .expect("attention items");
    assert_eq!(items.len(), 1, "{attention}");
    assert_eq!(items[0]["trigger_id"], "wh-1", "{attention}");
    assert_eq!(items[0]["trigger_name"], "Webhook 1", "{attention}");
    assert_eq!(items[0]["trigger_kind"], "webhook", "{attention}");
    assert_eq!(items[0]["event_type"], "pr_opened", "{attention}");
    assert_eq!(items[0]["event_id"], "pr_opened:owner/repo:7:abc123");
    assert_eq!(items[0]["repo"], "owner/repo", "{attention}");
    assert_eq!(items[0]["pr_number"], 7, "{attention}");
    assert!(items[0].get("check_id").is_none(), "{attention}");
    assert!(
        items[0]["event_title"]
            .as_str()
            .is_some_and(|title| title.contains("Feature PR")),
        "{attention}"
    );
    assert_eq!(items[0]["outcome"], "succeeded", "{attention}");

    // Same event twice: duplicate, still one Run.
    let duplicate = runtime
        .block_on(async { signed_post(&client, &url, "pull_request", SECRET, &pr_payload).await });
    assert_eq!(duplicate.status, 202, "{:?}", duplicate.body);
    assert_eq!(duplicate.body["duplicate"], true, "{:?}", duplicate.body);
    assert_eq!(orch_runs(&mut host).len(), 1);

    // Missing and wrong signatures are rejected without creating Runs.
    let missing = runtime
        .block_on(async { post_webhook(&client, &url, "pull_request", None, &pr_payload).await });
    assert_eq!(missing.status, 401, "{:?}", missing.body);
    let wrong = runtime.block_on(async {
        signed_post(
            &client,
            &url,
            "pull_request",
            "wrong-secret-value",
            &pr_payload,
        )
        .await
    });
    assert_eq!(wrong.status, 401, "{:?}", wrong.body);
    assert_eq!(orch_runs(&mut host).len(), 1);

    // Actor outside the allowlist: accepted/ignored, no Run, logged.
    let outsider = json!({
        "action": "opened",
        "repository": { "full_name": "owner/repo" },
        "sender": { "login": "mallory" },
        "pull_request": {
            "number": 8, "title": "Outsider PR", "html_url": "https://example.invalid/pr/8",
            "head": { "sha": "def456" }, "body": ""
        }
    });
    let denied = runtime
        .block_on(async { signed_post(&client, &url, "pull_request", SECRET, &outsider).await });
    assert_eq!(denied.status, 202, "{:?}", denied.body);
    assert_eq!(
        denied.body["ignored"], "actor_not_allowed",
        "{:?}",
        denied.body
    );
    assert_eq!(orch_runs(&mut host).len(), 1);

    // Oversized body -> 413 (before HMAC/JSON).
    let huge = format!("{{\"pad\":\"{}\"}}", "x".repeat(1024 * 1024 + 16));
    let huge_response = runtime.block_on(async {
        client
            .post(&url)
            .header("content-type", "application/json")
            .header("x-github-event", "pull_request")
            .header("x-hub-signature-256", "sha256=deadbeef")
            .body(huge)
            .send()
            .await
            .expect("huge request")
    });
    assert_eq!(huge_response.status().as_u16(), 413);

    // Rate limit: use a second trigger so its bucket is empty, set 1/min,
    // then the second valid delivery gets 429.
    let upsert_wh2 = host.request(
        "orch/trigger.upsert",
        json!({
            "trigger": {
                "id": "wh-2",
                "name": "Webhook 2",
                "enabled": true,
                "kind": "webhook",
                "workspace_id": workspace_id,
                "webhook": { "event_filter": ["pull_request.opened"] },
                "template": template("mock/mock"),
                "allowed_actors": ["alice"]
            },
            "webhook_secret": SECRET
        }),
    );
    assert!(upsert_wh2.get("error").is_none(), "{upsert_wh2}");
    configure_settings(&mut host, true, port, "127.0.0.1", 1);
    // Give reconfigure a moment to settle (same bind/port keeps the listener).
    std::thread::sleep(Duration::from_millis(100));
    let url2 = format!("http://127.0.0.1:{port}/webhook/wh-2");
    let limited_payload = json!({
        "action": "opened",
        "repository": { "full_name": "owner/repo" },
        "sender": { "login": "alice" },
        "pull_request": {
            "number": 9, "title": "Rate PR", "html_url": "https://example.invalid/pr/9",
            "head": { "sha": "aaa999" }, "body": ""
        }
    });
    let accepted = runtime.block_on(async {
        signed_post(&client, &url2, "pull_request", SECRET, &limited_payload).await
    });
    assert_eq!(accepted.status, 202, "{:?}", accepted.body);
    let limited = runtime
        .block_on(async { signed_post(&client, &url2, "pull_request", SECRET, &pr_payload).await });
    assert_eq!(limited.status, 429, "{:?}", limited.body);

    let _ = settings;
    assert_eq!(host.shutdown().code(), Some(0));
}

// ---------------------------------------------------------------------------
// Shared CI-fix dedup with PH19 + unavailable log note
// ---------------------------------------------------------------------------

#[test]
fn f20_ci_fix_dedup_shared_with_git_ci_task_and_log_unavailable() {
    let mock = MockProvider::start(vec![
        worker_done_step(),
        MockStep::Text("noted".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let repo = git_repo(&[("README.md", "hello\n")]);
    let fake = fake_gh_dir();
    set_mode(&fake, "200");
    let (mut host, workspace_id) = spawn_trigger_host(&profile, repo.path(), &fake, true, 0);

    let upsert = host.request(
        "orch/trigger.upsert",
        json!({
            "trigger": {
                "id": "gh-ci",
                "name": "GitHub CI",
                "enabled": true,
                "kind": "github_poll",
                "workspace_id": workspace_id,
                "github_poll": { "repo": "owner/repo", "events": ["check_failed"] },
                "template": template("mock/mock"),
                "allowed_actors": ["alice"]
            }
        }),
    );
    assert!(upsert.get("error").is_none(), "{upsert}");

    // Manual PH19 CI fix first.
    let manual = host.request(
        "git/ci_fix_task",
        json!({ "workspace_id": workspace_id, "run_id": "12345" }),
    );
    assert!(manual.get("error").is_none(), "{manual}");
    let run_id = manual["result"]["run_id"].as_str().unwrap().to_string();
    wait_for_task_completed(&mut host, &run_id, Duration::from_secs(60));
    assert_eq!(orch_runs(&mut host).len(), 1);

    // Poll sees the same failed check run: shared dedup_key suppresses it.
    let polled = host.request("orch/trigger.poll", json!({ "trigger_id": "gh-ci" }));
    assert!(polled.get("error").is_none(), "{polled}");
    assert_eq!(polled["result"]["runs_created"], 0, "{polled}");
    assert_eq!(polled["result"]["events"], 0, "{polled}");
    assert_eq!(orch_runs(&mut host).len(), 1);

    // Repeating the manual RPC is idempotent and returns the existing Run.
    let manual_again = host.request(
        "git/ci_fix_task",
        json!({ "workspace_id": workspace_id, "run_id": "12345" }),
    );
    assert!(manual_again.get("error").is_none(), "{manual_again}");
    assert_eq!(manual_again["result"], manual["result"]);
    assert_eq!(orch_runs(&mut host).len(), 1);

    // Log unavailable: the Run is still created with an explicit note.
    set_mode(&fake, "nolog");
    let fallback = host.request(
        "git/ci_fix_task",
        json!({ "workspace_id": workspace_id, "run_id": "22222" }),
    );
    assert!(fallback.get("error").is_none(), "{fallback}");
    let fallback_run = fallback["result"]["run_id"].as_str().unwrap().to_string();
    wait_for_task_completed(&mut host, &fallback_run, Duration::from_secs(60));
    assert_eq!(orch_runs(&mut host).len(), 2);
    let requests = mock.requests();
    assert!(
        requests
            .iter()
            .any(|request| request.to_string().contains("CI log unavailable:")),
        "worker request must note the unavailable log"
    );
    // Manual `git/ci_fix_task` Runs are not marked in orch_trigger_runs (the
    // coordinator path stays unchanged), so they create no trigger attention.
    let attention = host.request("orch/attention.list", json!({}));
    assert_eq!(
        attention["result"]["items"].as_array().map(Vec::len),
        Some(0),
        "{attention}"
    );

    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn f20_trigger_attention_failed_then_retry_keeps_one_item_and_links_changeset() {
    let mock = MockProvider::start(vec![MockStep::ToolCalls(vec![tool(
        "orch_done",
        json!({
            "outcome": "failed",
            "summary": "Không sửa được lỗi CI.",
            "files_modified": []
        }),
    )])]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let repo = git_repo(&[("README.md", "hello\n")]);
    let fake = fake_gh_dir();
    set_mode(&fake, "200");
    let (mut host, workspace_id) = spawn_trigger_host(&profile, repo.path(), &fake, true, 0);

    let upsert = host.request(
        "orch/trigger.upsert",
        json!({
            "trigger": {
                "id": "gh-ci",
                "name": "GitHub CI",
                "enabled": true,
                "kind": "github_poll",
                "workspace_id": workspace_id,
                "github_poll": { "repo": "owner/repo", "events": ["check_failed"] },
                "template": template("mock/mock"),
                "allowed_actors": ["alice"]
            }
        }),
    );
    assert!(upsert.get("error").is_none(), "{upsert}");
    let polled = host.request("orch/trigger.poll", json!({ "trigger_id": "gh-ci" }));
    assert!(polled.get("error").is_none(), "{polled}");
    assert_eq!(polled["result"]["runs_created"], 1, "{polled}");
    let runs = wait_for_orch_runs(&mut host, 1, Duration::from_secs(10));
    let run_id = runs[0]["id"].as_str().expect("run id").to_string();

    let failed = wait_for_attention_item(
        &mut host,
        &run_id,
        |item| item["outcome"] == "failed",
        Duration::from_secs(60),
    );
    assert_eq!(failed["summary"], "Không sửa được lỗi CI.", "{failed}");
    assert_eq!(failed["trigger_name"], "GitHub CI", "{failed}");
    assert_eq!(failed["check_id"], "12345", "{failed}");
    assert!(failed["worktree_id"].as_str().is_some(), "{failed}");
    assert_eq!(failed["dismissed_ms"], Value::Null, "{failed}");

    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    let dispatch_id = detail["result"]["dispatches"][0]["id"]
        .as_str()
        .expect("dispatch id")
        .to_string();
    assert_eq!(detail["result"]["dispatches"][0]["state"], "failed");
    // The retry launches a fresh worker session (zero assistant turns), so the
    // mock provider is re-armed for the successful attempt.
    mock.set_steps(vec![
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({ "path": "fixed.txt", "content": "fixed\n" }),
        )]),
        MockStep::ToolCalls(vec![tool(
            "orch_done",
            json!({
                "outcome": "succeeded",
                "summary": "Đã sửa xong lỗi CI.",
                "files_modified": ["fixed.txt"]
            }),
        )]),
    ]);
    let retried = host.request(
        "orch/worker.retry",
        json!({ "dispatch_id": dispatch_id, "request_id": "attn-retry-1" }),
    );
    assert!(retried.get("error").is_none(), "{retried}");
    assert_eq!(retried["result"]["dispatch"]["retry_of"], dispatch_id);

    let succeeded = wait_for_attention_item(
        &mut host,
        &run_id,
        |item| item["outcome"] == "succeeded",
        Duration::from_secs(60),
    );
    assert_eq!(succeeded["summary"], "Đã sửa xong lỗi CI.", "{succeeded}");
    assert_eq!(succeeded["id"], failed["id"], "{succeeded}");
    assert_eq!(succeeded["created_ms"], failed["created_ms"], "{succeeded}");
    assert!(
        succeeded["updated_ms"].as_u64() >= failed["updated_ms"].as_u64(),
        "{succeeded} / {failed}"
    );
    assert!(succeeded["changeset_id"].as_str().is_some(), "{succeeded}");
    assert!(succeeded["worktree_id"].as_str().is_some(), "{succeeded}");
    let changeset_id = succeeded["changeset_id"].as_str().expect("changeset id");
    let changeset = host.request("changeset/get", json!({ "changeset_id": changeset_id }));
    assert!(changeset.get("error").is_none(), "{changeset}");
    assert!(
        changeset["result"]["files"]
            .as_array()
            .is_some_and(|files| files.iter().any(|file| file["path"] == "fixed.txt")),
        "{changeset}"
    );

    // One item per Run: the retry updated the same row instead of adding one.
    let listed = host.request("orch/attention.list", json!({}));
    assert_eq!(
        listed["result"]["items"].as_array().map(Vec::len),
        Some(1),
        "{listed}"
    );
    assert_eq!(listed["result"]["items"][0]["run_id"], run_id, "{listed}");
    assert_eq!(host.shutdown().code(), Some(0));
}

// ---------------------------------------------------------------------------
// Kill switch: triggers off -> no gh poll, listener closed, cron still runs
// ---------------------------------------------------------------------------

#[test]
fn f20_kill_switch_disables_triggers_while_cron_keeps_running() {
    let worker_mock = MockProvider::start(vec![worker_done_step()]);
    let bg_mock = MockProvider::start(vec![MockStep::Text("background done".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock".to_string(), worker_mock.port),
        ("mock-worker".to_string(), worker_mock.port),
        ("mock-bg".to_string(), bg_mock.port),
    ]);
    let repo = git_repo(&[("README.md", "hello\n")]);
    let fake = fake_gh_dir();
    set_mode(&fake, "200");
    let port = free_loopback_port();
    let (mut host, workspace_id) = spawn_trigger_host(&profile, repo.path(), &fake, false, port);

    let upsert = host.request(
        "orch/trigger.upsert",
        json!({
            "trigger": {
                "id": "gh-ci",
                "name": "GitHub CI",
                "enabled": true,
                "kind": "github_poll",
                "workspace_id": workspace_id,
                "github_poll": { "repo": "owner/repo", "events": ["check_failed"] },
                "template": template("mock-worker/mock-worker"),
                "allowed_actors": ["alice"]
            }
        }),
    );
    assert!(upsert.get("error").is_none(), "{upsert}");
    let upsert_wh = host.request(
        "orch/trigger.upsert",
        json!({
            "trigger": {
                "id": "wh-1",
                "name": "Webhook 1",
                "enabled": true,
                "kind": "webhook",
                "workspace_id": workspace_id,
                "webhook": {},
                "template": template("mock-worker/mock-worker"),
                "allowed_actors": ["alice"]
            },
            "webhook_secret": SECRET
        }),
    );
    assert!(upsert_wh.get("error").is_none(), "{upsert_wh}");

    // Kill switch off: poll is policy_denied, no gh call, no listener bound.
    let poll = host.request("orch/trigger.poll", json!({ "trigger_id": "gh-ci" }));
    assert_eq!(error_code(&poll), "policy_denied", "{poll}");
    assert!(calls_log(&fake).is_empty(), "gh must not be called");
    let addr = format!("127.0.0.1:{port}");
    let refused = std::net::TcpStream::connect_timeout(
        &addr.parse().expect("addr"),
        Duration::from_millis(300),
    );
    assert!(
        refused.is_err(),
        "webhook listener must be closed when disabled"
    );

    // Scheduler cron / background runs still work while triggers are off.
    let schedule = host.request(
        "schedule/upsert",
        json!({
            "schedule": {
                "name": "cron-still-runs",
                "enabled": true,
                "paused": false,
                "trigger": { "type": "every", "every_seconds": 3600 },
                "prompt": "run the background task",
                "model_ref": { "provider_id": "mock-bg", "model_id": "mock-bg" },
                "isolation": "shared",
                "workspace_id": workspace_id
            }
        }),
    );
    assert!(schedule.get("error").is_none(), "{schedule}");
    let schedule_id = schedule["result"]["schedule"]["id"]
        .as_str()
        .expect("schedule id")
        .to_string();
    let run_now = host.request("schedule/run_now", json!({ "schedule_id": schedule_id }));
    assert!(run_now.get("error").is_none(), "{run_now}");
    let run_id = run_now["result"]["run_id"].as_str().unwrap().to_string();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let detail = host.request("run/get", json!({ "run_id": run_id }));
        if detail["result"]["run"]["state"] == "done" {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "background run did not complete: {detail}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    // Enable triggers: listener binds and a valid webhook creates a Run.
    configure_settings(&mut host, true, port, "127.0.0.1", 60);
    let url = format!("http://127.0.0.1:{port}/webhook/wh-1");
    let payload = json!({
        "action": "opened",
        "repository": { "full_name": "owner/repo" },
        "sender": { "login": "alice" },
        "pull_request": {
            "number": 1, "title": "Kill switch PR", "html_url": "https://example.invalid/pr/1",
            "head": { "sha": "k1" }, "body": ""
        }
    });
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("client");
    let mut delivered = None;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let response = runtime
            .block_on(async { signed_post(&client, &url, "pull_request", SECRET, &payload).await });
        if response.status == 202 {
            delivered = Some(response);
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let delivered = delivered.expect("webhook listener did not start");
    assert_eq!(delivered.body["ok"], true, "{:?}", delivered.body);
    let runs = wait_for_orch_runs(&mut host, 1, Duration::from_secs(10));
    assert_eq!(runs.len(), 1, "{runs:?}");
    let trigger_run = runs[0]["id"].as_str().unwrap().to_string();
    wait_for_task_completed(&mut host, &trigger_run, Duration::from_secs(60));

    // Disable again: listener closes.
    configure_settings(&mut host, false, port, "127.0.0.1", 60);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let attempt = std::net::TcpStream::connect_timeout(
            &addr.parse().expect("addr"),
            Duration::from_millis(200),
        );
        if attempt.is_err() {
            break;
        }
        assert!(Instant::now() < deadline, "webhook listener still open");
        std::thread::sleep(Duration::from_millis(50));
    }

    assert_eq!(host.shutdown().code(), Some(0));
}

// ---------------------------------------------------------------------------
// U20 extras: auth-required gh does not spam; bad trigger configs rejected
// ---------------------------------------------------------------------------

#[test]
fn u20_gh_auth_required_is_reported_once_and_configs_are_validated() {
    let mock = MockProvider::start(vec![worker_done_step()]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let repo = git_repo(&[("README.md", "hello\n")]);
    let fake = fake_gh_dir();
    set_mode(&fake, "auth");
    let (mut host, workspace_id) = spawn_trigger_host(&profile, repo.path(), &fake, true, 0);

    // Invalid configs are rejected before persisting anything.
    for (body, expected) in [
        (
            json!({
                "trigger": {
                    "id": "bad-agent", "name": "x", "kind": "github_poll",
                    "workspace_id": workspace_id,
                    "github_poll": { "repo": "owner/repo", "events": ["check_failed"] },
                    "template": { "objective_template": "o", "task_title_template": "t",
                        "task_spec_template": "{untrusted_content}", "agent": "bogus" },
                    "allowed_actors": ["alice"]
                }
            }),
            "invalid_params",
        ),
        (
            // PH13: external agents require isolation=worktree.
            json!({
                "trigger": {
                    "id": "bad-ext-shared", "name": "x", "kind": "github_poll",
                    "workspace_id": workspace_id,
                    "github_poll": { "repo": "owner/repo", "events": ["check_failed"] },
                    "template": { "objective_template": "o", "task_title_template": "t",
                        "task_spec_template": "{untrusted_content}", "agent": "codex",
                        "isolation": "shared" },
                    "allowed_actors": ["alice"]
                }
            }),
            "invalid_params",
        ),
        (
            json!({
                "trigger": {
                    "id": "bad-actors", "name": "x", "kind": "github_poll",
                    "workspace_id": workspace_id,
                    "github_poll": { "repo": "owner/repo", "events": ["check_failed"] },
                    "template": template("mock/mock"),
                    "allowed_actors": []
                }
            }),
            "invalid_params",
        ),
        (
            json!({
                "trigger": {
                    "id": "bad-repo", "name": "x", "kind": "github_poll",
                    "workspace_id": workspace_id,
                    "github_poll": { "repo": "-bad/repo", "events": ["check_failed"] },
                    "template": template("mock/mock"),
                    "allowed_actors": ["alice"]
                }
            }),
            "invalid_params",
        ),
        (
            json!({
                "trigger": {
                    "id": "no-secret", "name": "x", "kind": "webhook",
                    "workspace_id": workspace_id,
                    "webhook": {},
                    "template": template("mock/mock"),
                    "allowed_actors": ["alice"]
                }
            }),
            "invalid_params",
        ),
    ] {
        let response = host.request("orch/trigger.upsert", body);
        assert_eq!(error_code(&response), expected, "{response}");
    }

    // PH13: external_workers_enabled=false rejects external agents with
    // policy_denied at upsert; internal stays allowed.
    let mut settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    settings["orchestration"]["external_workers_enabled"] = json!(false);
    let saved = host.request("settings/update", json!({ "settings": settings }));
    assert!(saved.get("error").is_none(), "{saved}");
    let disabled = host.request(
        "orch/trigger.upsert",
        json!({
            "trigger": {
                "id": "ext-disabled", "name": "x", "kind": "github_poll",
                "workspace_id": workspace_id,
                "github_poll": { "repo": "owner/repo", "events": ["check_failed"] },
                "template": { "objective_template": "o", "task_title_template": "t",
                    "task_spec_template": "{untrusted_content}", "agent": "acp:opencode" },
                "allowed_actors": ["alice"]
            }
        }),
    );
    assert_eq!(error_code(&disabled), "policy_denied", "{disabled}");
    let mut settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    settings["orchestration"]["external_workers_enabled"] = json!(true);
    let saved = host.request("settings/update", json!({ "settings": settings }));
    assert!(saved.get("error").is_none(), "{saved}");

    let upsert = host.request(
        "orch/trigger.upsert",
        json!({
            "trigger": {
                "id": "gh-ci", "name": "GitHub CI", "kind": "github_poll",
                "workspace_id": workspace_id,
                "github_poll": { "repo": "owner/repo", "events": ["check_failed"] },
                "template": template("mock/mock"),
                "allowed_actors": ["alice"]
            }
        }),
    );
    assert!(upsert.get("error").is_none(), "{upsert}");

    // gh not logged in: error state, no Run, and repeated polls do not spam
    // the host log with auth_required entries.
    for _ in 0..3 {
        let poll = host.request("orch/trigger.poll", json!({ "trigger_id": "gh-ci" }));
        assert!(poll.get("error").is_none(), "{poll}");
        assert_eq!(poll["result"]["status"], "error", "{poll}");
        assert!(
            poll["result"]["error"]
                .as_str()
                .is_some_and(|text| text.contains("gh auth login")),
            "{poll}"
        );
    }
    assert_eq!(orch_runs(&mut host).len(), 0);
    let listed = host.request("orch/trigger.list", json!({}));
    assert_eq!(
        listed["result"]["states"][0]["auth_required"], true,
        "{listed}"
    );
    let mut log_text = String::new();
    if let Ok(entries) = std::fs::read_dir(profile.root().join("logs")) {
        for entry in entries.flatten() {
            if let Ok(content) = std::fs::read_to_string(entry.path()) {
                log_text.push_str(&content);
            }
        }
    }
    assert_eq!(
        log_text.matches("trigger_gh_auth_required").count(),
        1,
        "auth error must be logged once: {log_text}"
    );

    assert_eq!(host.shutdown().code(), Some(0));
}

// ---------------------------------------------------------------------------
// F20 follow-up: @mention in issue/PR body (poll + webhook), opened/edited
// ---------------------------------------------------------------------------

fn write_issues_payload(fake: &tempfile::TempDir, payload: &Value) {
    fs::write(
        fake.path().join("issues.json"),
        serde_json::to_vec(payload).expect("encode issues"),
    )
    .expect("write issues.json");
}

#[test]
fn f20_poll_issue_and_pr_body_mentions_dedup_and_edit() {
    let mock = MockProvider::start(vec![
        worker_done_step(),
        worker_done_step(),
        worker_done_step(),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let repo = git_repo(&[("README.md", "hello\n")]);
    let fake = fake_gh_dir();
    set_mode(&fake, "200");
    write_issues_payload(
        &fake,
        &json!([
            {
                "number": 11, "title": "Bug report", "state": "open",
                "html_url": "https://example.invalid/issues/11",
                "body": "Xin chào @alice xem giúp", "user": { "login": "alice" },
                "updated_at": "2026-01-02T00:00:00Z"
            },
            {
                "number": 12, "title": "No mention", "state": "open",
                "html_url": "https://example.invalid/issues/12",
                "body": "không có gì", "user": { "login": "alice" },
                "updated_at": "2026-01-02T00:00:01Z"
            },
            {
                "number": 21, "title": "PR body", "state": "open",
                "html_url": "https://example.invalid/pr/21",
                "body": "cc @alice", "user": { "login": "alice" },
                "updated_at": "2026-01-02T00:00:02Z", "pull_request": {}
            },
            {
                "number": 22, "title": "PR by outsider", "state": "open",
                "html_url": "https://example.invalid/pr/22",
                "body": "ping @alice", "user": { "login": "mallory" },
                "updated_at": "2026-01-02T00:00:03Z", "pull_request": {}
            }
        ]),
    );
    let (mut host, workspace_id) = spawn_trigger_host(&profile, repo.path(), &fake, true, 0);
    let upsert = host.request(
        "orch/trigger.upsert",
        json!({
            "trigger": {
                "id": "gh-mention",
                "name": "GitHub mention",
                "enabled": true,
                "kind": "github_poll",
                "workspace_id": workspace_id,
                "github_poll": {
                    "repo": "owner/repo",
                    "events": ["mention"],
                    "mention_login": "alice"
                },
                "template": template("mock/mock"),
                "allowed_actors": ["alice"]
            }
        }),
    );
    assert!(upsert.get("error").is_none(), "{upsert}");

    // First poll: issue #11 + PR #21 mention events create Runs; PR #22 by an
    // actor outside the allowlist is denied; issue #12 has no mention.
    let first = host.request("orch/trigger.poll", json!({ "trigger_id": "gh-mention" }));
    assert!(first.get("error").is_none(), "{first}");
    assert_eq!(first["result"]["status"], "polled", "{first}");
    assert_eq!(first["result"]["runs_created"], 2, "{first}");
    assert_eq!(first["result"]["events"], 3, "{first}");
    let runs = wait_for_orch_runs(&mut host, 2, Duration::from_secs(30));
    assert_eq!(runs.len(), 2, "{runs:?}");
    for run in &runs {
        let run_id = run["id"].as_str().expect("run id");
        wait_for_task_completed(&mut host, run_id, Duration::from_secs(60));
    }
    let requests = mock.requests();
    assert_eq!(requests.len(), 2, "{requests:?}");
    let all_requests = requests
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        all_requests.contains("Xin chào @alice xem giúp"),
        "{all_requests}"
    );
    assert!(all_requests.contains("cc @alice"), "{all_requests}");
    assert!(
        all_requests.contains("<<<UNTRUSTED_EVENT_CONTENT"),
        "{all_requests}"
    );
    let log = calls_log(&fake);
    assert!(log.contains("repos/owner/repo/issues"), "{log}");

    // Same payload again: dedup by id + updated_at -> no new events/Runs, and
    // the request carries If-None-Match + cursor since.
    let second = host.request("orch/trigger.poll", json!({ "trigger_id": "gh-mention" }));
    assert!(second.get("error").is_none(), "{second}");
    assert_eq!(second["result"]["runs_created"], 0, "{second}");
    assert_eq!(second["result"]["events"], 0, "{second}");
    assert_eq!(orch_runs(&mut host).len(), 2);
    let log = calls_log(&fake);
    assert!(log.matches("repos/owner/repo/issues").count() >= 2, "{log}");
    assert!(log.contains("If-None-Match") && log.contains("i1"), "{log}");
    assert!(
        log.contains("since=2026-01-02T00:00:03Z"),
        "cursor since missing: {log}"
    );

    // Edited body: updated_at changes -> a new event/Run for that revision.
    write_issues_payload(
        &fake,
        &json!([
            {
                "number": 11, "title": "Bug report", "state": "open",
                "html_url": "https://example.invalid/issues/11",
                "body": "Sửa lại: @alice xem lại nhé", "user": { "login": "alice" },
                "updated_at": "2026-01-02T00:05:00Z"
            }
        ]),
    );
    let edited = host.request("orch/trigger.poll", json!({ "trigger_id": "gh-mention" }));
    assert!(edited.get("error").is_none(), "{edited}");
    assert_eq!(edited["result"]["runs_created"], 1, "{edited}");
    assert_eq!(edited["result"]["events"], 1, "{edited}");
    let runs = wait_for_orch_runs(&mut host, 3, Duration::from_secs(30));
    assert_eq!(runs.len(), 3, "{runs:?}");
    // Wait for the edited-run worker request and check the body + wrapper.
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let all = mock
            .requests()
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        if all.contains("Sửa lại: @alice xem lại nhé") {
            assert!(all.contains("<<<UNTRUSTED_EVENT_CONTENT"), "{all}");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "edited body never reached worker"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    // Polling the edited revision again is deduplicated.
    let repeat = host.request("orch/trigger.poll", json!({ "trigger_id": "gh-mention" }));
    assert!(repeat.get("error").is_none(), "{repeat}");
    assert_eq!(repeat["result"]["runs_created"], 0, "{repeat}");
    assert_eq!(repeat["result"]["events"], 0, "{repeat}");
    assert_eq!(orch_runs(&mut host).len(), 3);
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn f20_webhook_body_mentions_issue_and_pr_opened_edited() {
    let mock = MockProvider::start(vec![
        worker_done_step(),
        worker_done_step(),
        worker_done_step(),
        worker_done_step(),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let repo = git_repo(&[("README.md", "hello\n")]);
    let fake = fake_gh_dir();
    let port = free_loopback_port();
    let (mut host, workspace_id) = spawn_trigger_host(&profile, repo.path(), &fake, true, port);

    let upsert = host.request(
        "orch/trigger.upsert",
        json!({
            "trigger": {
                "id": "wh-body",
                "name": "Webhook body mention",
                "enabled": true,
                "kind": "webhook",
                "workspace_id": workspace_id,
                "webhook": {
                    "event_filter": [
                        "issues.opened",
                        "issues.edited",
                        "pull_request.opened",
                        "pull_request.edited"
                    ],
                    "mention_login": "alice"
                },
                "template": template("mock/mock"),
                "allowed_actors": ["alice"]
            },
            "webhook_secret": SECRET
        }),
    );
    assert!(upsert.get("error").is_none(), "{upsert}");
    let url = format!("http://127.0.0.1:{port}/webhook/wh-body");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("client");

    // issues.opened: actor is the issue author (alice), not the sender
    // (maintainer); body reaches the worker inside the untrusted block.
    let issue_opened = json!({
        "action": "opened",
        "repository": { "full_name": "owner/repo" },
        "sender": { "login": "maintainer" },
        "issue": {
            "number": 31, "title": "Bug", "html_url": "https://example.invalid/issues/31",
            "body": "Nhờ @alice xem giúp", "user": { "login": "alice" },
            "updated_at": "2026-01-03T00:00:00Z"
        }
    });
    let response = runtime
        .block_on(async { signed_post(&client, &url, "issues", SECRET, &issue_opened).await });
    assert_eq!(response.status, 202, "{:?}", response.body);
    assert_eq!(response.body["ok"], true, "{:?}", response.body);
    let runs = wait_for_orch_runs(&mut host, 1, Duration::from_secs(30));
    assert_eq!(runs.len(), 1, "{runs:?}");
    let run_id = runs[0]["id"].as_str().expect("run id").to_string();
    wait_for_task_completed(&mut host, &run_id, Duration::from_secs(60));
    let first_request = mock.requests()[0].to_string();
    assert!(
        first_request.contains("Nhờ @alice xem giúp"),
        "{first_request}"
    );
    assert!(
        first_request.contains("<<<UNTRUSTED_EVENT_CONTENT"),
        "{first_request}"
    );

    // Same delivery twice: duplicate, still one Run.
    let duplicate = runtime
        .block_on(async { signed_post(&client, &url, "issues", SECRET, &issue_opened).await });
    assert_eq!(duplicate.status, 202, "{:?}", duplicate.body);
    assert_eq!(duplicate.body["duplicate"], true, "{:?}", duplicate.body);
    assert_eq!(orch_runs(&mut host).len(), 1);

    // Author outside the allowlist: ignored even if the sender is allowed.
    let outsider = json!({
        "action": "opened",
        "repository": { "full_name": "owner/repo" },
        "sender": { "login": "alice" },
        "issue": {
            "number": 32, "title": "Outsider", "html_url": "https://example.invalid/issues/32",
            "body": "ping @alice", "user": { "login": "mallory" },
            "updated_at": "2026-01-03T00:00:01Z"
        }
    });
    let denied =
        runtime.block_on(async { signed_post(&client, &url, "issues", SECRET, &outsider).await });
    assert_eq!(denied.status, 202, "{:?}", denied.body);
    assert_eq!(
        denied.body["ignored"], "actor_not_allowed",
        "{:?}",
        denied.body
    );
    assert_eq!(orch_runs(&mut host).len(), 1);

    // issues.edited with a new updated_at creates a new Run.
    let issue_edited = json!({
        "action": "edited",
        "repository": { "full_name": "owner/repo" },
        "sender": { "login": "maintainer" },
        "issue": {
            "number": 31, "title": "Bug", "html_url": "https://example.invalid/issues/31",
            "body": "Sửa: @alice xem lại", "user": { "login": "alice" },
            "updated_at": "2026-01-03T00:05:00Z"
        }
    });
    let edited = runtime
        .block_on(async { signed_post(&client, &url, "issues", SECRET, &issue_edited).await });
    assert_eq!(edited.status, 202, "{:?}", edited.body);
    let runs = wait_for_orch_runs(&mut host, 2, Duration::from_secs(30));
    assert_eq!(runs.len(), 2, "{runs:?}");
    let edited_run = runs
        .iter()
        .find(|run| run["id"].as_str() != Some(run_id.as_str()))
        .and_then(|run| run["id"].as_str())
        .expect("edited run id")
        .to_string();
    wait_for_task_completed(&mut host, &edited_run, Duration::from_secs(60));

    // pull_request.edited and pull_request.opened with a body mention.
    let pr_edited = json!({
        "action": "edited",
        "repository": { "full_name": "owner/repo" },
        "sender": { "login": "maintainer" },
        "pull_request": {
            "number": 41, "title": "Feature", "html_url": "https://example.invalid/pr/41",
            "body": "cc @alice", "user": { "login": "alice" },
            "updated_at": "2026-01-03T00:10:00Z"
        }
    });
    let response = runtime
        .block_on(async { signed_post(&client, &url, "pull_request", SECRET, &pr_edited).await });
    assert_eq!(response.status, 202, "{:?}", response.body);
    let runs = wait_for_orch_runs(&mut host, 3, Duration::from_secs(30));
    assert_eq!(runs.len(), 3, "{runs:?}");

    let pr_opened = json!({
        "action": "opened",
        "repository": { "full_name": "owner/repo" },
        "sender": { "login": "alice" },
        "pull_request": {
            "number": 42, "title": "New PR", "html_url": "https://example.invalid/pr/42",
            "head": { "sha": "abc123" }, "body": "ping @alice",
            "user": { "login": "alice" }, "updated_at": "2026-01-03T00:11:00Z"
        }
    });
    let response = runtime
        .block_on(async { signed_post(&client, &url, "pull_request", SECRET, &pr_opened).await });
    assert_eq!(response.status, 202, "{:?}", response.body);
    let runs = wait_for_orch_runs(&mut host, 4, Duration::from_secs(30));
    assert_eq!(runs.len(), 4, "{runs:?}");
    for run in &runs {
        let id = run["id"].as_str().expect("run id");
        wait_for_task_completed(&mut host, id, Duration::from_secs(60));
    }
    let all = mock
        .requests()
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(all.contains("Sửa: @alice xem lại"), "{all}");
    assert!(all.contains("cc @alice"), "{all}");
    assert!(all.contains("ping @alice"), "{all}");
    assert_eq!(host.shutdown().code(), Some(0));
}
