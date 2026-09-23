//! `wind-host` — the standalone WindAgent host process (WA03.P2.T1/T4).
//!
//! The host owns the durable runtime exactly once (the storage layer's
//! exclusive writer lock and the pipe's first-instance flag both refuse a
//! second host), and serves the control plane over a local named pipe. It is
//! intentionally independent of the UI process lifetime: killing the desktop
//! client closes a pipe connection, not the host.

#![allow(clippy::result_large_err)]

pub mod args;

pub use args::{ArgError, HostArgs};

use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wind_platform::ipc::{
    IpcError, NamedPipeConnection, NamedPipeListener, PeerPolicy, PipeOptions,
};
use wind_runtime::control::{ControlServer, RouterProgressStore, RuntimeControl};
use wind_runtime::{AppError, LoggingMode, RuntimeOptions, WindRuntime};

/// Default ceiling on control clients served at the same time. The host is a
/// long-lived service: a held connection (a long task, a paused client) must
/// never block a second client's health/cancel (WP03/AC03). The bound keeps a
/// misbehaving client from exhausting host threads.
pub const DEFAULT_MAX_CONCURRENT_CLIENTS: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostOptions {
    pub channel: String,
    pub workspace_root: std::path::PathBuf,
    pub max_connections: Option<u64>,
    pub max_concurrent_clients: Option<usize>,
    pub offline: bool,
    pub generation: Option<u64>,
}

impl HostOptions {
    pub fn from_args(args: HostArgs) -> Self {
        Self {
            channel: args.channel,
            workspace_root: args.workspace,
            max_connections: args.max_connections,
            max_concurrent_clients: args.max_concurrent_clients,
            offline: args.offline,
            generation: args.generation,
        }
    }

    /// Time-derived host generation; a restart yields a different value so
    /// clients resnapshot.
    pub fn default_generation() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos() as u64)
            .unwrap_or(1)
            .max(1)
    }

    fn effective_generation(&self) -> u64 {
        self.generation.unwrap_or_else(Self::default_generation)
    }

    fn effective_max_clients(&self) -> usize {
        self.max_concurrent_clients
            .unwrap_or(DEFAULT_MAX_CONCURRENT_CLIENTS)
            .max(1)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostReport {
    pub pid: u32,
    pub generation: u64,
    pub connections_served: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum HostError {
    #[error("runtime failed to start: {0}")]
    Runtime(#[from] AppError),
    #[error("control transport failed: {0}")]
    Ipc(#[from] IpcError),
}

/// Open the runtime, bind the control pipe and serve until stopped.
pub fn run(options: HostOptions) -> Result<HostReport, HostError> {
    // Diagnostics go to stderr; the host never writes protocol data to stdout.
    let _ = wind_runtime::init_diagnostics_logging();

    let mut runtime_options = RuntimeOptions::new(options.workspace_root.clone());
    runtime_options.logging_mode = LoggingMode::External;
    let router_progress = RouterProgressStore::default();
    runtime_options.router_progress = Some(Arc::new(router_progress.clone()));
    if options.offline {
        runtime_options.env = Some(BTreeMap::new());
    }
    let runtime = WindRuntime::open(runtime_options)?;
    // P02 item 9: resolve every configured credential reference at startup so a
    // missing OS-store entry is visible before the first dispatch. Only the
    // instance id and the reference scheme are printed; the value is never
    // resolved into the log.
    for instance in &runtime.models.providers_config().instances {
        let Some(reference) = instance.credential_ref.as_deref() else {
            continue;
        };
        let scheme = reference
            .split_once("://")
            .map(|(scheme, _)| scheme)
            .unwrap_or("secret");
        match runtime.models.credential_present(&instance.id) {
            Some(true) => eprintln!(
                "wind-host credential ready instance={} scheme={scheme}",
                instance.id
            ),
            Some(false) => eprintln!(
                "wind-host credential MISSING instance={} scheme={scheme} \
                 (use credential_put over the control plane or `wind auth set`)",
                instance.id
            ),
            None => {}
        }
    }
    let generation = options.effective_generation();
    let control = RuntimeControl::new_with_router_progress(
        Arc::new(runtime),
        options.workspace_root.clone(),
        generation,
        router_progress,
    );
    let server = Arc::new(ControlServer::new(control));
    let gate = Arc::new(ConnectionGate::new(options.effective_max_clients()));

    let listener = NamedPipeListener::bind(
        &options.channel,
        PipeOptions::default().with_client_timeout(Duration::from_secs(2)),
    )?;
    eprintln!(
        "wind-host ready channel={} pid={} generation={} max_clients={}",
        options.channel,
        std::process::id(),
        generation,
        gate.limit()
    );

    let mut served = 0u64;
    let mut workers = Vec::new();
    loop {
        if let Some(max) = options.max_connections {
            if served >= max {
                break;
            }
        }
        match listener.accept(&PeerPolicy::current_user_only()) {
            Ok(connection) => {
                // Acquire a bounded worker slot before spawning so at most
                // `max_clients` connections are serviced concurrently.
                gate.acquire();
                let server = Arc::clone(&server);
                let gate = Arc::clone(&gate);
                workers.push(std::thread::spawn(move || {
                    serve_connection(&server, connection);
                    gate.release();
                }));
                served += 1;
            }
            Err(IpcError::Denied(reason)) => {
                eprintln!("wind-host refused a peer: {reason}");
                continue;
            }
            Err(other) => {
                for worker in workers {
                    let _ = worker.join();
                }
                return Err(HostError::Ipc(other));
            }
        }
    }

    // The accept loop has stopped (connection ceiling reached). Wait for the
    // in-flight workers so every response they were writing is flushed.
    for worker in workers {
        let _ = worker.join();
    }

    Ok(HostReport {
        pid: std::process::id(),
        generation,
        connections_served: served,
    })
}

/// Bounded concurrency gate: at most `limit` connections are serviced at once.
/// The blocked accept loop applies backpressure instead of spawning unbounded
/// threads.
struct ConnectionGate {
    active: Mutex<usize>,
    available: Condvar,
    limit: usize,
}

impl ConnectionGate {
    fn new(limit: usize) -> Self {
        Self {
            active: Mutex::new(0),
            available: Condvar::new(),
            limit: limit.max(1),
        }
    }

    fn limit(&self) -> usize {
        self.limit
    }

    fn acquire(&self) {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        while *active >= self.limit {
            active = self
                .available
                .wait(active)
                .unwrap_or_else(|error| error.into_inner());
        }
        *active += 1;
    }

    fn release(&self) {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        *active = active.saturating_sub(1);
        self.available.notify_one();
    }
}

/// Serve one connection until the peer disconnects or breaks framing. A broken
/// peer closes only its connection; the host keeps accepting.
fn serve_connection(server: &ControlServer<RuntimeControl>, mut connection: NamedPipeConnection) {
    loop {
        match connection.recv() {
            Ok(Some(frame)) => {
                let response = server.respond(&frame);
                if let Err(error) = connection.send(&response) {
                    eprintln!("wind-host: failed to write a response: {error}");
                    return;
                }
            }
            Ok(None) => return,
            Err(error) => {
                eprintln!("wind-host: closing a connection after a framing error: {error}");
                return;
            }
        }
    }
}
