//! A host inside the test process, for tests that reach into [`HostState`] or
//! set a debug flag the host process would not see.

use std::collections::VecDeque;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, DuplexStream};
use windagent_runtime_host::base::paths::HostPaths;
use windagent_runtime_host::state::HostState;
use windagent_types::Profile;

use super::v4::{Client, Link};
use super::{ProfileFixture, configure_test_profile_settings};

pub struct InProcess {
    pub runtime: tokio::runtime::Runtime,
    pub state: Arc<HostState>,
    writer: Option<DuplexStream>,
    frames: mpsc::Receiver<Value>,
    serve_task: Option<tokio::task::JoinHandle<()>>,
    pending: VecDeque<Value>,
}

/// The providers of the profile answer without a key: this process has no
/// in-memory credential store.
fn drop_provider_auth(profile: &ProfileFixture) {
    let path = profile.root().join("catalog").join("models.user.json");
    let Ok(catalog) = std::fs::read(&path) else {
        return;
    };
    let mut catalog: Value = serde_json::from_slice(&catalog).expect("catalog json");
    for provider in catalog["providers"].as_array_mut().into_iter().flatten() {
        provider["auth"] = json!("none");
    }
    std::fs::write(
        &path,
        serde_json::to_vec_pretty(&catalog).expect("encode catalog"),
    )
    .expect("write catalog");
}

impl InProcess {
    fn start(profile: &ProfileFixture) -> Self {
        drop_provider_auth(profile);
        configure_test_profile_settings(profile);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        let root = profile.root().to_path_buf();
        let (state, writer, frames, serve_task) = runtime.block_on(async move {
            let paths = HostPaths::new(
                Profile::Dev,
                root.join("config"),
                root.join("data"),
                root.join("logs"),
            )
            .expect("host paths");
            let state = HostState::new(paths).expect("host state");
            state.gateway.ready().await.expect("gateway");
            let host =
                windagent_runtime_host::v4::Host::start(Arc::clone(&state)).expect("v4 host");
            let (client_write, host_read) = tokio::io::duplex(256 * 1024);
            let (host_write, mut client_read) = tokio::io::duplex(256 * 1024);
            let serve_task = tokio::spawn(async move {
                let _ = host.serve(None, host_read, host_write).await;
            });
            let (tx, rx) = mpsc::channel::<Value>();
            tokio::spawn(async move {
                while let Ok(size) = client_read.read_u32_le().await {
                    let mut body = vec![0u8; size as usize];
                    if client_read.read_exact(&mut body).await.is_err() {
                        break;
                    }
                    let frame = serde_json::from_slice(&body).expect("frame json");
                    if tx.send(frame).is_err() {
                        break;
                    }
                }
            });
            (state, client_write, rx, serve_task)
        });
        Self {
            runtime,
            state,
            writer: Some(writer),
            frames,
            serve_task: Some(serve_task),
            pending: VecDeque::new(),
        }
    }
}

impl Link for InProcess {
    fn send(&mut self, message: &Value) {
        let body = serde_json::to_vec(message).expect("encode request");
        let writer = self.writer.as_mut().expect("the connection is open");
        self.runtime.block_on(async {
            writer
                .write_u32_le(body.len() as u32)
                .await
                .expect("write frame length");
            writer.write_all(&body).await.expect("write frame body");
            writer.flush().await.expect("flush frame");
        });
    }

    fn wait_for(&mut self, timeout: Duration, predicate: impl Fn(&Value) -> bool) -> Option<Value> {
        if let Some(position) = self.pending.iter().position(&predicate) {
            return self.pending.remove(position);
        }
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let frame = self.frames.recv_timeout(remaining).ok()?;
            if predicate(&frame) {
                return Some(frame);
            }
            self.pending.push_back(frame);
        }
    }
}

impl Client<InProcess> {
    pub fn in_process(profile: &ProfileFixture) -> Self {
        Self::with_link(InProcess::start(profile)).0
    }

    pub fn close(mut self) {
        self.call("system.shutdown", json!({}));
        let mut host = self.host;
        host.writer.take();
        if let Some(task) = host.serve_task.take() {
            host.runtime.block_on(async {
                let _ = tokio::time::timeout(Duration::from_secs(10), task).await;
            });
        }
        host.runtime.shutdown_timeout(Duration::from_secs(5));
    }
}
