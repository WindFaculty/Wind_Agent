//! The main function of a service process.

use std::fmt;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use windagent_ipc::{Bootstrap, IpcError};

use crate::peer::Peer;
use windagent_service::Handler;

/// How long a stopping service may take to answer what it has begun.
const LAST_WORDS: Duration = Duration::from_millis(100);

/// The build both sides must share. A service of another build is started again
/// rather than talked to.
#[must_use]
pub fn build_id() -> &'static str {
    match option_env!("WINDAGENT_BUILD_COMMIT") {
        Some(commit) => commit,
        None => concat!("dev-", env!("CARGO_PKG_VERSION")),
    }
}

#[derive(Debug)]
pub enum ServeError {
    /// The process was not started by the app.
    NoBootstrap(IpcError),
    Connect(IpcError),
}

impl fmt::Display for ServeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoBootstrap(error) => {
                write!(formatter, "this program is started by WindAgent: {error}")
            }
            Self::Connect(error) => write!(formatter, "cannot reach WindAgent: {error}"),
        }
    }
}

impl std::error::Error for ServeError {}

/// The main function of a service program: [`run`] on a runtime of its own.
pub fn main<F>(make: F) -> ExitCode
where
    F: FnOnce(Arc<Peer>) -> Arc<dyn Handler>,
{
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let ended = runtime.block_on(run(make));
    // Work on a blocking thread must not keep a stopped service alive.
    runtime.shutdown_background();
    match ended {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// Serves the process that started this one until it goes away or asks to
/// stop. `make` builds the service; it can keep the peer to call its host.
///
/// # Errors
/// When the first line of stdin or the connection it names is not usable.
pub async fn run<F>(make: F) -> Result<(), ServeError>
where
    F: FnOnce(Arc<Peer>) -> Arc<dyn Handler>,
{
    let bootstrap = tokio::task::spawn_blocking(|| Bootstrap::read(&mut std::io::stdin().lock()))
        .await
        .unwrap_or(Err(IpcError::Closed))
        .map_err(ServeError::NoBootstrap)?;
    let (connection, incoming) = connect(&bootstrap).await.map_err(ServeError::Connect)?;
    let peer = Peer::new(connection);
    let handler = make(Arc::clone(&peer));
    let stop = peer.stop_requested();
    let serving = tokio::spawn(Arc::clone(&peer).serve(incoming, handler));
    tokio::select! {
        () = stop.cancelled() => {
            tokio::time::sleep(LAST_WORDS).await;
            peer.close();
        }
        () = peer.closed() => {}
    }
    let _ = serving.await;
    Ok(())
}

#[cfg(windows)]
async fn connect(
    bootstrap: &Bootstrap,
) -> windagent_ipc::Result<(
    windagent_ipc::Connection,
    tokio::sync::mpsc::UnboundedReceiver<windagent_ipc::Incoming>,
)> {
    windagent_ipc::PipeClient::connect_bootstrap(bootstrap, build_id()).await
}

#[cfg(not(windows))]
async fn connect(
    _bootstrap: &Bootstrap,
) -> windagent_ipc::Result<(
    windagent_ipc::Connection,
    tokio::sync::mpsc::UnboundedReceiver<windagent_ipc::Incoming>,
)> {
    Err(IpcError::Unsupported("named pipes need Windows".into()))
}
