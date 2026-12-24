//! `--dev-api <port>`: API v4 on a loopback WebSocket, so that the interface
//! can run in a plain browser and the contract suite against a real host.
//! Debug builds only.

use std::io::{self, Write as _};
use std::net::Ipv4Addr;
use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use futures_util::{SinkExt as _, StreamExt as _};
use tokio::io::AsyncReadExt as _;
use tokio::sync::mpsc;
use windagent_rpc::{MAX_FRAME_BYTES, Server};

use super::{Bridge, Host};
use windagent_host_core::state::HostState;

const PROTOCOL: &str = "windagent.v4";
const QUEUE: usize = 64;

struct Gate {
    server: Arc<Server<Bridge>>,
    token: String,
}

/// Prints `{"url", "token"}` on one line, then serves until stdin closes or a
/// client asks the host to stop.
pub async fn serve(state: Arc<HostState>, port: u16) -> io::Result<()> {
    let host = Host::start(state)?;
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
    let gate = Gate {
        server: Arc::clone(&host.server),
        token: uuid::Uuid::new_v4().simple().to_string(),
    };
    let address = serde_json::json!({
        "url": format!("ws://{}", listener.local_addr()?),
        "token": gate.token,
    });
    writeln!(io::stdout(), "{address}")?;
    io::stdout().flush()?;
    let app = Router::new()
        .route("/", any(open))
        .with_state(Arc::new(gate));
    let served = tokio::select! {
        served = async { axum::serve(listener, app).await } => served,
        () = stdin_closed() => Ok(()),
        () = host.bridge.stop.cancelled() => Ok(()),
    };
    host.shutdown().await;
    served
}

async fn stdin_closed() {
    let mut input = tokio::io::stdin();
    let mut ignored = [0; 256];
    while matches!(input.read(&mut ignored).await, Ok(read) if read > 0) {}
}

async fn open(
    State(gate): State<Arc<Gate>>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if !allowed(&headers, &gate.token) {
        return StatusCode::FORBIDDEN.into_response();
    }
    upgrade
        .protocols([PROTOCOL])
        .max_message_size(MAX_FRAME_BYTES)
        .max_frame_size(MAX_FRAME_BYTES)
        .on_upgrade(move |socket| connect(Arc::clone(&gate.server), socket))
}

/// Any page the user visits can reach a loopback port, hence the token and the
/// check of the page's address.
fn allowed(headers: &HeaderMap, token: &str) -> bool {
    let text = |name| headers.get(name).and_then(|value| value.to_str().ok());
    let expected = format!("token.{token}");
    let known = text(header::SEC_WEBSOCKET_PROTOCOL)
        .is_some_and(|offered| offered.split(',').any(|item| item.trim() == expected));
    let local = match headers.get(header::ORIGIN) {
        None => true,
        Some(_) => text(header::ORIGIN)
            .and_then(|origin| url::Url::parse(origin).ok())
            .is_some_and(|origin| matches!(origin.host_str(), Some("localhost" | "127.0.0.1"))),
    };
    known && local
}

/// One text frame is one message.
async fn connect(server: Arc<Server<Bridge>>, socket: WebSocket) {
    let (mut sink, mut stream) = socket.split();
    let (incoming, received) = mpsc::channel(QUEUE);
    let (outgoing, mut replies) = mpsc::channel::<Arc<Vec<u8>>>(QUEUE);
    let read = async move {
        while let Some(Ok(message)) = stream.next().await {
            let body = match message {
                Message::Text(text) => text.as_bytes().to_vec(),
                Message::Close(_) => break,
                _ => continue,
            };
            if incoming.send(body).await.is_err() {
                break;
            }
        }
    };
    let write = async move {
        while let Some(body) = replies.recv().await {
            let Ok(text) = std::str::from_utf8(&body) else {
                continue;
            };
            if sink.send(Message::Text(text.into())).await.is_err() {
                break;
            }
        }
        let _ = sink.close().await;
    };
    tokio::join!(read, server.connect(received, outgoing), write);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(protocol: &str, origin: Option<&str>) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::SEC_WEBSOCKET_PROTOCOL,
            protocol.parse().expect("header"),
        );
        if let Some(origin) = origin {
            headers.insert(header::ORIGIN, origin.parse().expect("header"));
        }
        headers
    }

    #[test]
    fn only_local_pages_with_the_token_get_in() {
        let good = "windagent.v4, token.abc";
        assert!(allowed(&headers(good, None), "abc"));
        assert!(allowed(
            &headers(good, Some("http://localhost:5173")),
            "abc"
        ));
        assert!(allowed(
            &headers(good, Some("http://127.0.0.1:5173")),
            "abc"
        ));
        assert!(!allowed(&headers(good, Some("https://example.com")), "abc"));
        assert!(!allowed(
            &headers(good, Some("http://localhost.example.com")),
            "abc"
        ));
        assert!(!allowed(&headers(good, Some("null")), "abc"));
        assert!(!allowed(&headers("windagent.v4, token.abcd", None), "abc"));
        assert!(!allowed(&headers("windagent.v4", None), "abc"));
    }
}
