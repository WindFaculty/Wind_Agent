use windagent_agent_testkit as common;

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::{
    Router,
    http::StatusCode,
    response::{Html, Response},
    routing::get,
};
use common::*;
use serde_json::json;
use windagent_agent::session::Session;
use windagent_policy_api::PermissionDecision;
use windagent_session_api::{ContentBlock, TurnState};
use windagent_tools_web::web_fetch::{HostResolver, WebFetch};
use windagent_types::RequestId;

struct TestResolver;

impl HostResolver for TestResolver {
    fn resolve(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, String> {
        if host == "redirect.test" {
            return Ok(vec![IpAddr::from([127, 0, 0, 1])]);
        }
        (host, port)
            .to_socket_addrs()
            .map(|addresses| addresses.map(|address| address.ip()).collect())
            .map_err(|error| error.to_string())
    }
}

use std::net::ToSocketAddrs as _;

async fn start_server() -> (u16, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let app = Router::new()
        .route(
            "/hello",
            get(|| async {
                Html("<html><body><h1>Xin chào</h1><p>Nội dung <a href=\"https://e.test/x\">liên kết</a>.</p><script>bad()</script></body></html>")
            }),
        )
        .route("/big", get(|| async { "x".repeat(10_000) }))
        .route(
            "/redirect",
            get(|| async {
                let mut response = Response::new(axum::body::Body::empty());
                *response.status_mut() = StatusCode::FOUND;
                response.headers_mut().insert(
                    axum::http::header::LOCATION,
                    "/next".parse().expect("location"),
                );
                response
            }),
        )
        .route(
            "/to-other-host",
            get(move || async move {
                let mut response = Response::new(axum::body::Body::empty());
                *response.status_mut() = StatusCode::FOUND;
                response.headers_mut().insert(
                    axum::http::header::LOCATION,
                    format!("http://redirect.test:{port}/next")
                        .parse()
                        .expect("location"),
                );
                response
            }),
        )
        .route("/next", get(|| async { "trang đích" }))
        .route(
            "/binary",
            get(|| async {
                ([(axum::http::header::CONTENT_TYPE, "application/octet-stream")], vec![0u8, 1, 2])
            }),
        );
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (port, handle)
}

fn text() -> Vec<ContentBlock> {
    vec![ContentBlock::Text {
        text: "tải trang".to_string(),
    }]
}

fn allow(session: &Session, event: &PermissionEvent) {
    session
        .permissions()
        .respond(
            &RequestId::from(event.request_id.as_str()),
            PermissionDecision::AllowOnce,
            &event.token,
        )
        .expect("allow");
}

fn deny(session: &Session, event: &PermissionEvent) {
    session
        .permissions()
        .respond(
            &RequestId::from(event.request_id.as_str()),
            PermissionDecision::Deny,
            &event.token,
        )
        .expect("deny");
}

#[tokio::test]
async fn loopback_asks_private_network_and_returns_marked_text() {
    let (port, server) = start_server().await;
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[(
        "web_fetch",
        json!({"url": format!("http://127.0.0.1:{port}/hello")}),
    )]));
    gateway.push(text_reply("xong"));
    let turn = session.prompt(text(), None).await.expect("prompt");
    let run_session = Arc::clone(&session);
    let run_gateway = Arc::new(gateway.clone());
    let handle = tokio::spawn(async move { run_session.run_turn(&turn, run_gateway).await });
    assert!(
        wait_for(Duration::from_secs(3), || !permission_events(&sink)
            .is_empty())
        .await,
        "private_network ask missing"
    );
    let event = permission_events(&sink).remove(0);
    assert_eq!(event.category, "PrivateNetwork");
    allow(&session, &event);
    let state = handle.await.expect("join").expect("run").state;
    assert_eq!(state, TurnState::Completed);
    let requests = gateway.requests();
    let last = request_text(requests.last().expect("request"));
    assert!(
        last.contains("<untrusted source=\"web\" url=\"http://127.0.0.1"),
        "{last}"
    );
    assert!(last.contains("Xin chào"), "{last}");
    assert!(last.contains("liên kết (https://e.test/x)"), "{last}");
    assert!(!last.contains("bad()"), "{last}");
    server.abort();
}

#[tokio::test]
async fn deny_refuses_the_fetch_and_the_turn_continues() {
    let (port, server) = start_server().await;
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[(
        "web_fetch",
        json!({"url": format!("http://127.0.0.1:{port}/hello")}),
    )]));
    gateway.push(text_reply("xong"));
    let turn = session.prompt(text(), None).await.expect("prompt");
    let run_session = Arc::clone(&session);
    let run_gateway = Arc::new(gateway.clone());
    let handle = tokio::spawn(async move { run_session.run_turn(&turn, run_gateway).await });
    assert!(
        wait_for(Duration::from_secs(3), || !permission_events(&sink)
            .is_empty())
        .await,
        "ask missing"
    );
    let event = permission_events(&sink).remove(0);
    deny(&session, &event);
    let state = handle.await.expect("join").expect("run").state;
    assert_eq!(state, TurnState::Completed);
    let last = request_text(gateway.requests().last().expect("request"));
    assert!(last.contains("Người dùng từ chối"), "{last}");
    server.abort();
}

#[tokio::test]
async fn redirect_to_another_host_is_resolved_and_rechecked() {
    let (port, server) = start_server().await;
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    session
        .register_tool(Arc::new(WebFetch::with_resolver(Arc::new(TestResolver))))
        .expect("register");
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[(
        "web_fetch",
        json!({"url": format!("http://127.0.0.1:{port}/to-other-host")}),
    )]));
    gateway.push(text_reply("xong"));
    let turn = session.prompt(text(), None).await.expect("prompt");
    let run_session = Arc::clone(&session);
    let run_gateway = Arc::new(gateway.clone());
    let handle = tokio::spawn(async move { run_session.run_turn(&turn, run_gateway).await });
    assert!(
        wait_for(Duration::from_secs(3), || !permission_events(&sink)
            .is_empty())
        .await,
        "first ask missing"
    );
    let first = permission_events(&sink)[0].clone();
    assert_eq!(first.category, "PrivateNetwork");
    allow(&session, &first);
    assert!(
        wait_for(Duration::from_secs(3), || permission_events(&sink).len()
            >= 2)
        .await,
        "redirect host was not re-checked: {:?}",
        permission_categories(&sink)
    );
    let redirect_event = permission_events(&sink)[1].clone();
    assert_eq!(redirect_event.category, "PrivateNetwork");
    allow(&session, &redirect_event);
    let state = handle.await.expect("join").expect("run").state;
    assert_eq!(state, TurnState::Completed);
    let last = request_text(gateway.requests().last().expect("request"));
    assert!(last.contains("trang đích"), "{last}");
    server.abort();
}

#[tokio::test]
async fn body_cap_truncates_and_binary_is_metadata_only() {
    let (port, server) = start_server().await;
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[
        (
            "web_fetch",
            json!({"url": format!("http://127.0.0.1:{port}/big"), "max_bytes": 100}),
        ),
        (
            "web_fetch",
            json!({"url": format!("http://127.0.0.1:{port}/binary")}),
        ),
    ]));
    gateway.push(text_reply("xong"));
    let turn = session.prompt(text(), None).await.expect("prompt");
    let run_session = Arc::clone(&session);
    let run_gateway = Arc::new(gateway.clone());
    let handle = tokio::spawn(async move { run_session.run_turn(&turn, run_gateway).await });
    assert!(
        wait_for(Duration::from_secs(3), || !permission_events(&sink)
            .is_empty())
        .await,
        "first ask missing"
    );
    allow(&session, &permission_events(&sink)[0].clone());
    assert!(
        wait_for(Duration::from_secs(3), || permission_events(&sink).len()
            >= 2)
        .await,
        "second ask missing"
    );
    allow(&session, &permission_events(&sink)[1].clone());
    let state = handle.await.expect("join").expect("run").state;
    assert_eq!(state, TurnState::Completed);
    let requests = gateway.requests();
    let second = request_text(&requests[1]);
    assert!(second.contains("đã cắt ở 100 byte"), "{second}");
    assert!(second.contains("không phải văn bản"), "{second}");
    server.abort();
}

#[tokio::test]
async fn file_scheme_is_denied_by_the_policy_hard_rule() {
    let fixture = fixture(&[("a.txt", "a\n")]);
    let (session, sink) = new_session(&fixture, "mock-1").await;
    let gateway = ScriptedGateway::new();
    gateway.push(tool_calls(&[(
        "web_fetch",
        json!({"url": "file:///C:/Windows/win.ini"}),
    )]));
    gateway.push(text_reply("xong"));
    let turn = session.prompt(text(), None).await.expect("prompt");
    let state = session
        .run_turn(&turn, Arc::new(gateway.clone()))
        .await
        .expect("run")
        .state;
    assert_eq!(state, TurnState::Completed);
    assert!(permission_events(&sink).is_empty());
    let last = request_text(gateway.requests().last().expect("request"));
    assert!(last.contains("Bị chặn bởi chính sách"), "{last}");
    assert!(
        last.contains("Chỉ cho phép tải bằng http hoặc https"),
        "{last}"
    );
}
