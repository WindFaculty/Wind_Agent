//! Local OpenAI-compatible mock: SSE scenarios on `/chat/completions`
//! sub-paths, per-instance request and disconnect counters.

use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::Response;
use axum::routing::post;
use serde_json::json;
use tokio::sync::mpsc;

#[derive(Clone, Default)]
pub struct Mock {
    pub requests: Arc<AtomicUsize>,
    pub disconnects: Arc<AtomicUsize>,
}

pub struct MockServer {
    pub base_url: String,
    pub mock: Mock,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub async fn start_mock() -> MockServer {
    let mock = Mock::default();
    let app = Router::new()
        .route("/text/chat/completions", post(text))
        .route("/tools/chat/completions", post(tools))
        .route("/stall/chat/completions", post(stall))
        .route("/forever/chat/completions", post(forever))
        .route("/status/{code}/chat/completions", post(status))
        .route("/ratelimit/{seconds}/chat/completions", post(ratelimit))
        .with_state(mock.clone());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    MockServer {
        base_url: format!("http://{addr}"),
        mock,
        task,
    }
}

async fn text(State(mock): State<Mock>) -> Response {
    mock.requests.fetch_add(1, Ordering::SeqCst);
    let mut chunks = vec![": keep-alive\r\n\r\n".to_string()];
    for i in 0..5 {
        chunks.push(sse(&json!({
            "choices": [{"index": 0, "delta": {"content": format!("tok{i} ")}, "finish_reason": null}]
        })));
    }
    chunks.push(sse(&json!({
        "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]
    })));
    chunks.push(sse(&json!({
        "choices": [],
        "usage": {"prompt_tokens": 3, "completion_tokens": 5, "total_tokens": 8}
    })));
    chunks.push("data: [DONE]\r\n\r\n".to_string());
    sse_response(sse_body(chunks, Duration::from_millis(60), None))
}

async fn tools(State(mock): State<Mock>) -> Response {
    mock.requests.fetch_add(1, Ordering::SeqCst);
    const FRAGMENTS: [&str; 5] = [
        r#"{"city":"Shang"#,
        r#"hai","unit":"#,
        r##""c","note":""##,
        r#"split acro"#,
        r#"ss chunks"}"#,
    ];
    let mut chunks = vec![sse(&json!({
        "choices": [{"index": 0, "delta": {"tool_calls": [{
            "index": 0, "id": "call_abc", "type": "function",
            "function": {"name": "get_weather", "arguments": FRAGMENTS[0]}
        }]}, "finish_reason": null}]
    }))];
    for fragment in &FRAGMENTS[1..] {
        chunks.push(sse(&json!({
            "choices": [{"index": 0, "delta": {"tool_calls": [{
                "index": 0, "function": {"arguments": fragment}
            }]}, "finish_reason": null}]
        })));
    }
    chunks.push(sse(&json!({
        "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]
    })));
    chunks.push("data: [DONE]\r\n\r\n".to_string());
    sse_response(sse_body(chunks, Duration::from_millis(30), None))
}

async fn stall(State(mock): State<Mock>) -> Response {
    mock.requests.fetch_add(1, Ordering::SeqCst);
    let first = sse(&json!({
        "choices": [{"index": 0, "delta": {"content": "first "}, "finish_reason": null}]
    }));
    let (tx, mut rx) = mpsc::channel::<Result<Bytes, Infallible>>(1);
    tokio::spawn(async move {
        let _ = tx.send(Ok(Bytes::from(first))).await;
        tokio::time::sleep(Duration::from_secs(60)).await;
    });
    sse_response(Body::from_stream(futures_util::stream::poll_fn(
        move |cx| rx.poll_recv(cx),
    )))
}

async fn forever(State(mock): State<Mock>) -> Response {
    mock.requests.fetch_add(1, Ordering::SeqCst);
    let (tx, mut rx) = mpsc::channel::<Result<Bytes, Infallible>>(8);
    let mock = mock.clone();
    tokio::spawn(async move {
        for tick in 0.. {
            let chunk = sse(&json!({
                "choices": [{"index": 0, "delta": {"content": format!("tick{tick} ")}, "finish_reason": null}]
            }));
            if tx.send(Ok(Bytes::from(chunk))).await.is_err() {
                mock.disconnects.fetch_add(1, Ordering::SeqCst);
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    sse_response(Body::from_stream(futures_util::stream::poll_fn(
        move |cx| rx.poll_recv(cx),
    )))
}

async fn status(Path(code): Path<u16>, State(mock): State<Mock>) -> Response {
    mock.requests.fetch_add(1, Ordering::SeqCst);
    let status = StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_REQUEST);
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(format!(
            "{{\"error\":{{\"message\":\"mock {code}\"}}}}"
        )))
        .unwrap()
}

async fn ratelimit(Path(seconds): Path<u32>, State(mock): State<Mock>) -> Response {
    mock.requests.fetch_add(1, Ordering::SeqCst);
    Response::builder()
        .status(StatusCode::TOO_MANY_REQUESTS)
        .header(header::RETRY_AFTER, seconds.to_string())
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{\"error\":{\"message\":\"slow down\"}}"))
        .unwrap()
}

fn sse(value: &serde_json::Value) -> String {
    format!("data: {value}\r\n\r\n")
}

fn sse_response(body: Body) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache")
        .body(body)
        .unwrap()
}

/// Spawn a sender task and expose its channel as a streaming body. When the
/// client drops the connection the channel closes, so the next send fails.
fn sse_body(chunks: Vec<String>, delay: Duration, mock: Option<Mock>) -> Body {
    let (tx, mut rx) = mpsc::channel::<Result<Bytes, Infallible>>(8);
    tokio::spawn(async move {
        for chunk in chunks {
            if tx.send(Ok(Bytes::from(chunk))).await.is_err() {
                if let Some(mock) = &mock {
                    mock.disconnects.fetch_add(1, Ordering::SeqCst);
                }
                return;
            }
            tokio::time::sleep(delay).await;
        }
    });
    Body::from_stream(futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx)))
}
