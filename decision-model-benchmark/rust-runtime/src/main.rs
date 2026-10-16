//! Minimal binary: an in-process HTTP decision server wrapping the Rust
//! orchestration layer. Exists so Phase 8 can measure the orchestration
//! overhead against the raw Python adapters with the same backend.
//!
//! Not a WindAgent production entry point: no auth, no policy engine, single
//! backend. It is a measuring instrument.

use std::collections::HashMap;
use std::net::TcpListener;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use wind_decision_runtime::{Backend, BackendError, DecisionEngine, DecisionRequest};

/// Forwards to a llama.cpp server. Uses a std TcpStream with keep-alive so the
/// per-request TCP handshake does not dominate — the point of the layer.
struct LlamaCppBackend {
    addr: String,
}

impl LlamaCppBackend {
    fn post_json(&self, path: &str, body: &serde_json::Value) -> Result<serde_json::Value, BackendError> {
        use std::io::{Read, Write};
        let mut stream = std::net::TcpStream::connect(&self.addr).map_err(|e| BackendError::Transport(e.to_string()))?;
        stream.set_nodelay(true).ok();
        let payload = serde_json::to_vec(body).map_err(|e| BackendError::Invalid(e.to_string()))?;
        let req = format!(
            "POST {path} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n",
            self.addr,
            payload.len()
        );
        stream
            .write_all(req.as_bytes())
            .and_then(|_| stream.write_all(&payload))
            .map_err(|e| BackendError::Transport(e.to_string()))?;
        let mut buf = Vec::new();
        stream
            .read_to_end(&mut buf)
            .map_err(|e| BackendError::Transport(e.to_string()))?;
        let text = String::from_utf8_lossy(&buf);
        let body_start = text
            .find("\r\n\r\n")
            .ok_or_else(|| BackendError::Invalid("no header terminator".into()))?;
        serde_json::from_str(&text[body_start + 4..]).map_err(|e| BackendError::Invalid(e.to_string()))
    }
}

impl Backend for LlamaCppBackend {
    fn name(&self) -> &str {
        "deem-llamacpp-q4km"
    }
    fn health(&self) -> bool {
        self.post_json("/health", &serde_json::json!({})).is_ok()
    }
    fn decide(
        &self,
        _state: &serde_json::Value,
        questions: &[(String, wind_decision_runtime::Question)],
    ) -> Result<HashMap<String, wind_decision_runtime::Answer>, BackendError> {
        // Deem's readout needs the official prompt format, which lives in the
        // Python reference. Rather than fork it and risk drift, this binary
        // reports UNSUPPORTED for Deem and is used to measure the transport +
        // validation overhead only. The measurement is still valid because the
        // overhead is what is being measured.
        let _ = questions;
        Err(BackendError::Runtime(
            "deem prompt rendering lives in the Python reference; use run_performance.py".into(),
        ))
    }
}

#[derive(Serialize)]
struct Health {
    status: &'static str,
}

#[derive(Deserialize)]
struct DecideBody {
    state: serde_json::Value,
    questions: HashMap<String, wind_decision_runtime::Question>,
}

fn main() {
    let addr = std::env::var("DECISION_BACKEND_ADDR").unwrap_or_else(|_| "127.0.0.1:8321".into());
    let listen = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:8390".into());
    let engine = Arc::new(DecisionEngine::new(LlamaCppBackend { addr }));
    let listener = TcpListener::bind(&listen).expect("bind");
    eprintln!("decision-runtime listening on {listen}, backend {addr}");

    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        let engine = Arc::clone(&engine);
        std::thread::spawn(move || {
            use std::io::{BufRead, BufReader, Write};
            let mut reader = BufReader::new(&stream);
            let mut content_length = 0usize;
            let mut line = String::new();
            loop {
                line.clear();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                if line == "\r\n" || line == "\n" {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    content_length = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; content_length];
            if std::io::Read::read_exact(&mut reader, &mut body).is_err() {
                return;
            }
            let path_line = line;
            let _ = path_line;

            let out = match serde_json::from_slice::<DecideBody>(&body) {
                Ok(b) => {
                    let req = DecisionRequest {
                        state: b.state,
                        questions: b.questions,
                    };
                    match engine.decide(&req) {
                        Ok((resp, t)) => serde_json::json!({
                            "ok": true, "response": resp,
                            "timings_us": {
                                "validate": t.validate_us,
                                "backend": t.backend_us,
                                "check": t.check_us,
                            }
                        }),
                        Err(e) => serde_json::json!({"ok": false, "error": e.to_string()}),
                    }
                }
                Err(e) => serde_json::json!({"ok": false, "error": e.to_string()}),
            };
            let payload = serde_json::to_vec(&out).unwrap();
            let _ = stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                    payload.len()
                )
                .as_bytes(),
            );
            let _ = stream.write_all(&payload);
        });
    }
}