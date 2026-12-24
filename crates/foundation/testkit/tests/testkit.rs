use std::time::Duration;

use axum::Router;
use axum::routing::get;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use windagent_testkit::{
    MockProvider, MockStep, TempDir, TestServer, git, start_scripted_provider, tool,
    wait_for_value, wait_until, wait_until_or_panic,
};

async fn http_get(url: &str, path: &str) -> String {
    let addr = url.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    stream
        .write_all(
            format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n").as_bytes(),
        )
        .await
        .expect("write request");
    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .await
        .expect("read response");
    response
}

#[test]
fn temp_dir_creates_unique_prefixed_directory_and_removes_it() {
    let first = TempDir::with_prefix("sample");
    let second = TempDir::with_prefix("sample");
    assert!(first.path().is_dir());
    assert_ne!(first.path(), second.path());
    assert!(
        first
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("windagent-sample-")
    );
    let path = first.path().to_path_buf();
    drop(first);
    assert!(!path.exists());
}

#[test]
fn wait_helpers_preserve_timeout_and_final_probe() {
    let mut probes = 0;
    assert!(wait_until(Duration::from_millis(60), || {
        probes += 1;
        probes >= 1
    }));
    assert!(!wait_until(Duration::from_millis(10), || false));
    wait_until_or_panic(Duration::from_millis(50), Duration::from_millis(5), || true);
    let value = wait_for_value("sample", Duration::from_millis(50), || Some(7));
    assert_eq!(value, 7);
}

#[test]
fn git_repo_commits_fixture_files_with_windowless_git() {
    let repo = git::git_repo(&[("src/a.txt", "hello\n")]);
    let head = git::stdout(repo.path(), &["rev-parse", "HEAD"]);
    assert_eq!(head.len(), 40);
    assert!(repo.path().join("src/a.txt").is_file());
}

#[test]
fn mock_provider_binds_and_updates_script() {
    let provider = MockProvider::start(vec![MockStep::Text("ok".into())]);
    assert!(provider.port > 0);
    provider.set_steps(vec![MockStep::ToolCalls(vec![tool(
        "read_file",
        json!({"path": "a"}),
    )])]);
    assert!(provider.requests().is_empty());
}

#[tokio::test]
async fn test_server_serves_route_and_aborts_on_drop() {
    let app = Router::new().route("/ping", get(|| async { "pong" }));
    let server = TestServer::start(app).await;
    let url = server.base_url.clone();
    let response = http_get(&url, "/ping").await;
    assert!(response.contains("200 OK"), "{response}");
    assert!(response.ends_with("pong"), "{response}");
    let addr = url.trim_start_matches("http://").to_string();
    drop(server);
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(tokio::net::TcpStream::connect(addr).await.is_err());
}

#[tokio::test]
async fn scripted_provider_checks_bearer_token_and_records_bodies() {
    let script = vec![(Duration::ZERO, "data: [DONE]\n\n".to_string())];
    let (base_url, state, task) = start_scripted_provider("secret", script).await;
    let addr = base_url
        .trim_start_matches("http://")
        .trim_end_matches("/v1");
    let body = r#"{"messages":[{"role":"user","content":"hi"}]}"#;
    let mut stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    stream
        .write_all(
            format!(
                "POST /v1/chat/completions HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer secret\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .expect("write request");
    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .await
        .expect("read response");
    assert!(response.contains("200 OK"), "{response}");
    assert_eq!(state.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(state.received_bodies.lock().await.len(), 1);
    *state.expected_token.lock().await = "rotated".to_string();
    task.abort();
}
