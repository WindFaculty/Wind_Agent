//! The main function of a service process.

use std::fmt;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use windagent_ipc::{Bootstrap, IpcError};
use windagent_platform::job::SpawnedProcess;

use crate::config::build_id;
use crate::door::{Door, door_argument, write_log};
use crate::link::Link;
use crate::peer::Peer;
use windagent_service::Handler;

/// How long a stopping service may take to answer what it has begun.
const LAST_WORDS: Duration = Duration::from_millis(100);

#[derive(Debug)]
pub enum ServeError {
    /// The process was not started by the app.
    NoBootstrap(IpcError),
    Connect(IpcError),
    /// The next host could not find the service.
    Door(std::io::Error),
}

impl fmt::Display for ServeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoBootstrap(error) => {
                write!(formatter, "this program is started by WindAgent: {error}")
            }
            Self::Connect(error) => write!(formatter, "cannot reach WindAgent: {error}"),
            Self::Door(error) => write!(formatter, "cannot say where to reach it: {error}"),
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
    finish(runtime, ended)
}

fn finish(runtime: tokio::runtime::Runtime, ended: Result<(), ServeError>) -> ExitCode {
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

/// The main function of a service that runs detached: [`run_detached`] on a
/// runtime of its own. What it would say on stderr goes to a file beside its
/// door.
pub fn main_detached<F>(alone: Duration, make: F) -> ExitCode
where
    F: FnOnce(Arc<Link>) -> Arc<dyn Handler>,
{
    let Some(door) = door_argument() else {
        eprintln!("this program is started by WindAgent with --door <file>");
        return ExitCode::from(2);
    };
    let log = door.clone();
    std::panic::set_hook(Box::new(move |panic| write_log(&log, &panic.to_string())));
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            write_log(&door, &error.to_string());
            return ExitCode::FAILURE;
        }
    };
    let ended = runtime.block_on(run_detached(&door, alone, make));
    if let Err(error) = &ended {
        write_log(&door, &error.to_string());
    }
    finish(runtime, ended)
}

/// Serves one host after the other. Ends when a host asks for it, when a host
/// of another build comes, or when it has been without a host for `alone` and
/// its handler is not busy.
///
/// # Errors
/// When it cannot listen or cannot write the file `door`.
#[cfg(windows)]
pub async fn run_detached<F>(door: &Path, alone: Duration, make: F) -> Result<(), ServeError>
where
    F: FnOnce(Arc<Link>) -> Arc<dyn Handler>,
{
    let listener = windagent_ipc::PipeListener::bind(build_id()).map_err(ServeError::Connect)?;
    let pid = std::process::id();
    let link = Arc::new(Link::default());
    let handler = make(Arc::clone(&link));
    let myself = std::env::current_exe().map_err(ServeError::Door)?;
    Door {
        pid,
        began: SpawnedProcess::open(pid, &myself).and_then(|process| process.began()),
        pipe: listener.bootstrap(),
    }
    .write(door)
    .map_err(ServeError::Door)?;
    // A task of its own: a handshake must not be cut off by what the present
    // host does.
    let (send, mut hosts) = tokio::sync::mpsc::channel(1);
    let accepting = tokio::spawn(async move {
        loop {
            let host = listener.accept().await;
            let failed = host.is_err();
            if send.send(host).await.is_err() {
                return;
            }
            if failed {
                tokio::time::sleep(LAST_WORDS).await;
            }
        }
    });
    let mut host: Option<Arc<Peer>> = None;
    let mut left = Instant::now();
    loop {
        let present = host.clone();
        let asked = async {
            match &present {
                Some(peer) => peer.stop_requested().cancelled_owned().await,
                None => std::future::pending().await,
            }
        };
        let gone = async {
            match &present {
                Some(peer) => peer.closed().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            next = hosts.recv() => match next {
                Some(Ok((connection, incoming))) => {
                    let peer = Peer::new(connection);
                    if let Some(old) = host.replace(Arc::clone(&peer)) {
                        old.close();
                    }
                    link.set(Some(Arc::clone(&peer)));
                    tokio::spawn(peer.serve(incoming, Arc::clone(&handler)));
                }
                // It knew the token: a new version of the app has come.
                Some(Err(IpcError::BuildMismatch { .. })) | None => break,
                Some(Err(_)) => {}
            },
            () = asked => {
                tokio::time::sleep(LAST_WORDS).await;
                break;
            }
            () = gone => {
                link.set(None);
                host = None;
                left = Instant::now();
            }
            () = tokio::time::sleep(alone / 4), if host.is_none() => {
                if left.elapsed() >= alone && !handler.busy() {
                    break;
                }
            }
        }
    }
    accepting.abort();
    Door::remove(door, pid);
    if let Some(host) = host {
        host.close();
    }
    Ok(())
}

/// Named pipes need Windows.
///
/// # Errors
/// Always.
#[cfg(not(windows))]
pub async fn run_detached<F>(door: &Path, _alone: Duration, _make: F) -> Result<(), ServeError>
where
    F: FnOnce(Arc<Link>) -> Arc<dyn Handler>,
{
    Door::remove(door, std::process::id());
    Err(ServeError::Connect(IpcError::Unsupported(
        "named pipes need Windows".into(),
    )))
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
