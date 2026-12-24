//! Bounded JSON-RPC over LSP stdio. Each pipe has a single owner.
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::uri::normalize_uri;
use lsp_types::PublishDiagnosticsParams;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

use windagent_platform::supervisor::ManagedProcess;

const MAX_FRAME: usize = 8 * 1024 * 1024;
const MAX_HEADER: usize = 8192;

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

#[derive(Default)]
pub(super) struct Publications {
    entries: Mutex<HashMap<String, Publication>>,
    changed: watch::Sender<()>,
}

#[derive(Default)]
pub(super) struct Publication {
    pub version: i32,
    pub accept_unversioned: bool,
    pub diagnostics: Option<Vec<lsp_types::Diagnostic>>,
}

impl Publications {
    pub fn expect(&self, uri: &str, version: i32, first: bool) {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let previous = entries.get(uri);
        let accept_unversioned = first || previous.is_some_and(|entry| entry.diagnostics.is_some());
        entries.insert(
            uri.into(),
            Publication {
                version,
                accept_unversioned,
                diagnostics: None,
            },
        );
        self.changed.send_replace(());
    }

    pub fn remove(&self, uri: &str) {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(uri);
        self.changed.send_replace(());
    }

    pub fn get(&self, uri: &str, version: i32) -> Option<Publication> {
        let map = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = map.get(uri).filter(|entry| entry.version == version)?;
        Some(Publication {
            version,
            accept_unversioned: entry.accept_unversioned,
            diagnostics: entry.diagnostics.clone(),
        })
    }

    pub fn subscribe(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }

    fn publish(&self, report: PublishDiagnosticsParams) {
        let Ok(uri) = normalize_uri(report.uri.as_str()) else {
            return;
        };
        let mut map = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(entry) = map.get_mut(&uri) else {
            return;
        };
        if report
            .version
            .map_or(entry.accept_unversioned, |version| version == entry.version)
        {
            entry.diagnostics = Some(report.diagnostics);
            self.changed.send_replace(());
        }
    }
}

pub(super) struct Rpc {
    outbound: mpsc::Sender<Value>,
    pending: Pending,
    next_id: AtomicU64,
    pub publications: Arc<Publications>,
    pub closed: CancellationToken,
}

impl Rpc {
    pub fn new(mut process: ManagedProcess) -> Result<Self, String> {
        let stdin = process.take_stdin().ok_or("Missing LSP stdin pipe")?;
        let stdout = process.take_stdout().ok_or("Missing LSP stdout pipe")?;
        let (outbound, mut queue) = mpsc::channel(32);
        let rpc = Self {
            outbound,
            pending: Arc::new(Mutex::new(HashMap::new())),
            next_id: AtomicU64::new(1),
            publications: Arc::new(Publications::default()),
            closed: CancellationToken::new(),
        };
        let closed = rpc.closed.clone();
        tokio::task::spawn_blocking(move || {
            let mut writer = stdin;
            while let Some(message) = queue.blocking_recv() {
                if write_frame(&mut writer, &message).is_err() {
                    break;
                }
            }
            closed.cancel();
        });
        let closed = rpc.closed.clone();
        let outbound = rpc.outbound.clone();
        let pending = Arc::clone(&rpc.pending);
        let publications = Arc::clone(&rpc.publications);
        tokio::task::spawn_blocking(move || {
            let mut reader = BufReader::new(stdout);
            while let Ok(message) = read_frame(&mut reader) {
                if let Some(method) = message.get("method").and_then(Value::as_str) {
                    if let Some(id) = message.get("id") {
                        if outbound
                            .try_send(server_response(id, method, &message["params"]))
                            .is_err()
                        {
                            break;
                        }
                    } else if method == "textDocument/publishDiagnostics"
                        && let Ok(report) = serde_json::from_value(message["params"].clone())
                    {
                        publications.publish(report);
                    }
                } else if let Some(id) = message["id"].as_u64()
                    && let Some(waiter) = pending
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .remove(&id)
                {
                    let result = if let Some(error) = message.get("error") {
                        Err(format!(
                            "LSP request failed: {}",
                            error["message"].as_str().unwrap_or("unknown server error")
                        ))
                    } else {
                        Ok(message["result"].clone())
                    };
                    let _ = waiter.send(result);
                }
            }
            closed.cancel();
        });
        Ok(rpc)
    }

    pub async fn notify(&self, method: &str, params: Value) -> Result<(), String> {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params}))
            .await
    }

    pub async fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id, sender);
        let _pending = PendingRequest {
            id,
            map: &self.pending,
        };
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await?;
        tokio::select! {
            biased;
            response = receiver => response.map_err(|_| "LSP connection closed")?,
            () = self.closed.cancelled() => Err("LSP connection closed".into()),
        }
    }

    async fn send(&self, message: Value) -> Result<(), String> {
        tokio::select! {
            biased;
            () = self.closed.cancelled() => Err("LSP connection closed".into()),
            queued = self.outbound.send(message) => queued.map_err(|_| "LSP connection closed".into()),
        }
    }
}

struct PendingRequest<'a> {
    id: u64,
    map: &'a Pending,
}

impl Drop for PendingRequest<'_> {
    fn drop(&mut self) {
        self.map
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.id);
    }
}

fn server_response(id: &Value, method: &str, params: &Value) -> Value {
    let result = match method {
        "workspace/configuration" => {
            let count = params["items"].as_array().map_or(0, Vec::len).min(1024);
            json!(vec![json!({}); count])
        }
        "workspace/applyEdit" => {
            json!({"applied": false, "failureReason": "Edits require the agent ChangeSet policy"})
        }
        "client/registerCapability"
        | "client/unregisterCapability"
        | "window/workDoneProgress/create" => Value::Null,
        _ => {
            return json!({
                "jsonrpc": "2.0", "id": id,
                "error": {"code": -32601, "message": "Client method not supported"},
            });
        }
    };
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn read_frame(reader: &mut impl BufRead) -> io::Result<Value> {
    let mut remaining = MAX_HEADER;
    let mut length = None;
    loop {
        let mut line = Vec::new();
        let read = reader
            .take((remaining + 1) as u64)
            .read_until(b'\n', &mut line)?;
        if read == 0 || read > remaining || !line.ends_with(b"\r\n") {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid LSP header",
            ));
        }
        remaining -= read;
        if line == b"\r\n" {
            break;
        }
        let line = std::str::from_utf8(&line[..read - 2]).map_err(io::Error::other)?;
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("Content-Length")
        {
            if length.is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Duplicate LSP content length",
                ));
            }
            length = value
                .trim()
                .parse::<usize>()
                .ok()
                .filter(|&size| (1..=MAX_FRAME).contains(&size));
            if length.is_none() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Invalid LSP content length",
                ));
            }
        }
    }
    let mut body = vec![
        0;
        length.ok_or_else(|| io::Error::new(
            io::ErrorKind::InvalidData,
            "Missing LSP content length"
        ))?
    ];
    reader.read_exact(&mut body)?;
    serde_json::from_slice(&body).map_err(io::Error::other)
}

fn write_frame(writer: &mut impl Write, message: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(message).map_err(io::Error::other)?;
    if body.len() > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "LSP frame too large",
        ));
    }
    write!(writer, "Content-Length: {}\r\n\r\n", body.len())?;
    writer.write_all(&body)?;
    writer.flush()
}
