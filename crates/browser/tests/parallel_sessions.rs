//! Hai worker web chạy song song là hai session: mỗi session có run và tab riêng,
//! thao tác của bên này không đổi trang của bên kia. Để ở tệp riêng vì test đếm
//! tiến trình Edge trong `browser_integration.rs` không chịu chạy cùng lúc.

use axum::{Router, response::Html, routing::get};
use tempfile::tempdir;
use tokio_util::sync::CancellationToken;
use windagent_browser::{BrowserManager, LaunchOptions, TabCommand};
use windagent_platform::edge::find_edge;
use windagent_protocol::v3::SessionId;

#[tokio::test]
async fn parallel_sessions_get_their_own_run_and_tabs() {
    if find_edge().is_none() {
        eprintln!("SKIPPED: Microsoft Edge (msedge.exe) is not installed on this host.");
        return;
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind local test site");
    let base_url = format!("http://{}", listener.local_addr().expect("local addr"));
    let app = Router::new()
        .route(
            "/a",
            get(|| async { Html("<title>Page A</title><p>a</p>") }),
        )
        .route(
            "/b",
            get(|| async { Html("<title>Page B</title><p>b</p>") }),
        );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve");
    });
    let temp = tempdir().expect("tempdir");
    let manager = BrowserManager::new(LaunchOptions::headless(temp.path().join("edge-profile")));
    let cancel = CancellationToken::new();
    let (a, b) = (SessionId::from("web-a"), SessionId::from("web-b"));
    let (url_a, url_b) = (format!("{base_url}/a"), format!("{base_url}/b"));

    let (first, second) = tokio::join!(
        manager.open_url(&a, &url_a, &cancel),
        manager.open_url(&b, &url_b, &cancel)
    );
    let (first, second) = (first.expect("open a"), second.expect("open b"));
    assert_ne!(first.run_id, second.run_id);

    manager
        .tabs(&b, TabCommand::New, &cancel)
        .await
        .expect("new tab in b");
    let seen_by_a = manager
        .snapshot(&a, None, &cancel)
        .await
        .expect("snapshot a");
    assert_eq!(seen_by_a.title, "Page A");
    let tabs_a = manager
        .tabs(&a, TabCommand::List, &cancel)
        .await
        .expect("tabs a");
    assert_eq!(tabs_a.tabs.len(), 1);
    manager.shutdown().await;
    server.abort();
}
