//! The user's side of a service that runs in a process of its own.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use futures_util::StreamExt as _;
use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;
use serde_json::Value;
use tokio::sync::{broadcast, watch};
use tokio_util::sync::CancellationToken;
use windagent_platform::job::SpawnedProcess;
use windagent_platform::supervisor::{
    LongLivedSpec, ManagedProcess, ProcessKey, ProcessState, ProcessStateEvent, ProcessSupervisor,
};

use crate::config::{Connected, ServiceConfig, Start, described};
use crate::detached;
use crate::peer::{self, Peer};
use windagent_service::{CallError, Caller, Failure, Handler};

/// From starting the program to the end of the handshake.
const START_LIMIT: Duration = Duration::from_secs(20);
const PING_EVERY: Duration = Duration::from_secs(10);
/// A machine under heavy load answers late; only silence for longer is a hang.
const PING_LIMIT: Duration = Duration::from_secs(30);
/// How long a service may take to finish before it is killed.
const STOP_LIMIT: Duration = Duration::from_secs(5);
const FIRST_PAUSE: Duration = Duration::from_millis(500);
const LONGEST_PAUSE: Duration = Duration::from_secs(30);
/// A run of this length forgets the crashes before it.
const STABLE_AFTER: Duration = Duration::from_secs(60);
/// A call waits this long for a restart; for a longer pause it fails at once.
const WAIT_FOR_RESTART: Duration = Duration::from_secs(3);
/// From here on the service counts as failed, though it is still tried.
const FAILED_AFTER: u32 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceState {
    Stopped,
    Starting,
    Running,
    /// It ended by itself and starts again after a pause; one that runs on
    /// demand is then [`Self::Stopped`] until the next call.
    Restarting,
    /// It ended by itself several times in a row. It is still tried, seldom.
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceStatus {
    pub name: &'static str,
    pub state: ServiceState,
    pub pid: Option<u32>,
    /// Times it ended by itself since the app started.
    pub crashes: u32,
    /// Why it last ended by itself.
    pub error: Option<String>,
}

/// What the service is told each time it starts, before any call reaches it.
type Introduce = dyn Fn(Arc<Peer>) -> BoxFuture<'static, Result<(), String>> + Send + Sync;

/// A supervised service process. It is a [`Caller`], so a generated client
/// works on it.
pub struct Service {
    config: ServiceConfig,
    processes: Arc<ProcessSupervisor>,
    handler: Arc<dyn Handler>,
    introduce: Box<Introduce>,
    /// Held while the process starts or stops.
    turn: tokio::sync::Mutex<Trouble>,
    live: Mutex<Option<Run>>,
    status: watch::Sender<ServiceStatus>,
    in_use: Arc<InUse>,
    stopped: CancellationToken,
}

/// One run of the process.
#[derive(Clone)]
struct Run {
    peer: Arc<Peer>,
    /// The process when it is not a child the supervisor owns.
    detached: Option<Arc<SpawnedProcess>>,
    started: Instant,
}

#[derive(Default)]
struct Trouble {
    /// Crashes without a long run between them.
    in_a_row: u32,
    retry_at: Option<Instant>,
}

struct InUse {
    calls: AtomicUsize,
    last: Mutex<Instant>,
}

/// Counts as use while it exists.
struct Using(Arc<InUse>);

impl Using {
    fn new(in_use: &Arc<InUse>) -> Self {
        in_use.calls.fetch_add(1, Ordering::SeqCst);
        Self(Arc::clone(in_use))
    }
}

impl Drop for Using {
    fn drop(&mut self) {
        *lock(&self.0.last) = Instant::now();
        self.0.calls.fetch_sub(1, Ordering::SeqCst);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn pause_after(crashes: u32) -> Duration {
    let factor = 1u32 << crashes.saturating_sub(1).min(16);
    FIRST_PAUSE.saturating_mul(factor).min(LONGEST_PAUSE)
}

impl Service {
    /// `handler` answers what the service asks. `introduce` runs after each
    /// start and gives the service what it must know first.
    pub fn new(
        config: ServiceConfig,
        processes: Arc<ProcessSupervisor>,
        handler: Arc<dyn Handler>,
        introduce: impl Fn(Arc<Peer>) -> BoxFuture<'static, Result<(), String>> + Send + Sync + 'static,
    ) -> Arc<Self> {
        let status = ServiceStatus {
            name: config.name,
            state: ServiceState::Stopped,
            pid: None,
            crashes: 0,
            error: None,
        };
        Arc::new(Self {
            config,
            processes,
            handler,
            introduce: Box::new(introduce),
            turn: tokio::sync::Mutex::default(),
            live: Mutex::default(),
            status: watch::Sender::new(status),
            in_use: Arc::new(InUse {
                calls: AtomicUsize::new(0),
                last: Mutex::new(Instant::now()),
            }),
            stopped: CancellationToken::new(),
        })
    }

    pub fn status(&self) -> watch::Receiver<ServiceStatus> {
        self.status.subscribe()
    }

    /// Whether the current connection can still accept calls.
    pub fn is_running(&self) -> bool {
        self.running().is_some()
    }

    /// Keeps the process running, unless it runs on demand: a crash is followed by
    /// a new start without waiting for a call.
    pub fn keep_running(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let stopped = self.stopped.clone();
        tokio::spawn(async move {
            while let Some(service) = weak.upgrade() {
                if service.stopped.is_cancelled() {
                    return;
                }
                let peer = service.peer().await;
                drop(service);
                tokio::select! {
                    () = stopped.cancelled() => return,
                    () = async {
                        match peer {
                            Ok(peer) => peer.closed().await,
                            Err(_) => tokio::time::sleep(FIRST_PAUSE).await,
                        }
                    } => {}
                }
            }
        });
    }

    /// Ends the process for good. A detached one that is busy is left alone:
    /// the next host takes it over.
    pub async fn stop(&self) {
        self.stopped.cancel();
        let _turn = self.turn.lock().await;
        self.end().await;
    }

    fn key(&self) -> ProcessKey {
        ProcessKey::Service {
            name: self.config.name.to_string(),
        }
    }

    fn set(&self, change: impl FnOnce(&mut ServiceStatus)) {
        self.status.send_if_modified(|status| {
            let before = status.clone();
            change(status);
            *status != before
        });
    }

    fn running(&self) -> Option<Arc<Peer>> {
        let live = lock(&self.live);
        let peer = &live.as_ref()?.peer;
        (!peer.is_closed()).then(|| Arc::clone(peer))
    }

    /// The live connection; starts the process if there is none.
    async fn peer(self: &Arc<Self>) -> Result<Arc<Peer>, CallError> {
        if self.stopped.is_cancelled() {
            return Err(self.unavailable("it was stopped"));
        }
        if let Some(peer) = self.running() {
            return Ok(peer);
        }
        // Startup owns the process even if the call that requested it is dropped.
        let service = Arc::clone(self);
        tokio::spawn(async move { service.start_peer().await })
            .await
            .map_err(|error| self.unavailable(&error.to_string()))?
    }

    async fn start_peer(self: &Arc<Self>) -> Result<Arc<Peer>, CallError> {
        let mut trouble = self.turn.lock().await;
        if self.stopped.is_cancelled() {
            return Err(self.unavailable("it was stopped"));
        }
        if let Some(peer) = self.running() {
            return Ok(peer);
        }
        // It ended a moment ago and `watch` has not come to it yet.
        let run = lock(&self.live).take();
        if let Some(run) = run {
            let end = self.end_of(run.detached.as_deref(), std::future::pending());
            let limit = match run.detached {
                Some(_) => Duration::from_secs(1),
                None => Duration::ZERO,
            };
            let reason = tokio::time::timeout(limit, end)
                .await
                .unwrap_or_else(|_| "the connection closed".into());
            self.ended(&mut trouble, &run, &reason);
        }
        if let Some(retry_at) = trouble.retry_at {
            let left = retry_at.saturating_duration_since(Instant::now());
            if left > WAIT_FOR_RESTART && matches!(self.config.start, Start::OnDemand { .. }) {
                let reason = self.status.borrow().error.clone().unwrap_or_default();
                return Err(self.unavailable(&format!(
                    "it starts again in {} s; it ended because: {reason}",
                    left.as_secs()
                )));
            }
            tokio::select! {
                () = self.stopped.cancelled() => return Err(self.unavailable("it was stopped")),
                () = tokio::time::sleep(left) => {}
            }
        }
        match self.start().await {
            Ok((peer, detached, pid)) => {
                *lock(&self.live) = Some(Run {
                    peer: Arc::clone(&peer),
                    detached: detached.clone(),
                    started: Instant::now(),
                });
                trouble.retry_at = None;
                self.set(|status| {
                    status.state = ServiceState::Running;
                    status.pid = Some(pid);
                });
                tokio::spawn(watch(Arc::downgrade(self), Arc::clone(&peer), detached));
                Ok(peer)
            }
            Err(reason) => {
                self.processes.close(&self.key());
                self.crashed(&mut trouble, &reason);
                Err(self.unavailable(&reason))
            }
        }
    }

    fn unavailable(&self, reason: &str) -> CallError {
        CallError::Unavailable(format!("{}: {reason}", self.config.name))
    }

    /// Resolves with the reason when the process of a run has ended;
    /// `supervised` says it for a child of the supervisor.
    async fn end_of(
        &self,
        detached: Option<&SpawnedProcess>,
        supervised: impl Future<Output = String>,
    ) -> String {
        match (detached, &self.config.start) {
            (Some(process), Start::Detached { door, .. }) => {
                detached::ended(process).await;
                detached::reason(process, door)
            }
            _ => supervised.await,
        }
    }

    /// A run ended by itself.
    fn ended(&self, trouble: &mut Trouble, run: &Run, reason: &str) {
        self.kill(run);
        if run.started.elapsed() >= STABLE_AFTER {
            *trouble = Trouble::default();
        }
        self.crashed(trouble, reason);
    }

    fn kill(&self, run: &Run) {
        self.processes.close(&self.key());
        if let Some(process) = &run.detached
            && process.is_running()
        {
            let _ = process.terminate(1);
        }
    }

    fn crashed(&self, trouble: &mut Trouble, reason: &str) {
        trouble.in_a_row += 1;
        trouble.retry_at = Some(Instant::now() + pause_after(trouble.in_a_row));
        let state = if trouble.in_a_row >= FAILED_AFTER {
            ServiceState::Failed
        } else {
            ServiceState::Restarting
        };
        self.set(|status| {
            status.state = state;
            status.pid = None;
            status.crashes += 1;
            status.error = Some(reason.to_string());
        });
    }

    async fn start(self: &Arc<Self>) -> Result<Started, String> {
        self.set(|status| status.state = ServiceState::Starting);
        if let Start::Detached { door, inherit } = &self.config.start {
            let connect = async {
                let (connected, starting) =
                    detached::reach(&self.config, door, inherit, &self.stopped).await?;
                let peer = self.meet(connected).await?;
                let pid = starting.pid().unwrap_or_default();
                Ok::<_, String>((peer, starting.done(), pid))
            };
            return tokio::select! {
                result = connect => result,
                () = tokio::time::sleep(START_LIMIT) => Err("it did not start in time".into()),
                () = self.stopped.cancelled() => Err("it was stopped".into()),
            };
        }
        let mut events = self.processes.subscribe();
        let program = self.config.program.to_string_lossy().into_owned();
        let spec = LongLivedSpec::service(self.config.name, program, self.config.args.clone())
            .with_env(self.config.env.clone());
        let key = spec.key.clone();
        let connect = async {
            let (process, connecting) = self.launch(spec)?;
            let peer = self.meet(connecting.await?).await?;
            Ok::<_, String>((peer, None, process.pid()))
        };
        tokio::select! {
            result = connect => result,
            reason = exited(&mut events, &key) => Err(reason),
            () = tokio::time::sleep(START_LIMIT) => Err("it did not start in time".into()),
            () = self.stopped.cancelled() => Err("it was stopped".into()),
        }
    }

    /// The first words on a new connection.
    async fn meet(&self, (connection, incoming): Connected) -> Result<Arc<Peer>, String> {
        let peer = Peer::new(connection);
        tokio::spawn(Arc::clone(&peer).serve(incoming, Arc::clone(&self.handler)));
        (self.introduce)(Arc::clone(&peer)).await?;
        Ok(peer)
    }

    /// Starts the program and hands it the pipe and token on stdin.
    #[cfg(windows)]
    fn launch(
        &self,
        spec: LongLivedSpec,
    ) -> Result<
        (
            ManagedProcess,
            impl Future<Output = Result<Connected, String>> + use<>,
        ),
        String,
    > {
        let listener = windagent_ipc::PipeListener::bind(crate::config::build_id())
            .map_err(|error| error.to_string())?;
        let mut process = self
            .processes
            .spawn_long_lived(spec)
            .map_err(|error| error.to_string())?;
        let mut stdin = process.take_stdin().ok_or("the process has no stdin")?;
        let connecting = async move {
            let bootstrap = listener.bootstrap();
            tokio::task::spawn_blocking(move || bootstrap.write(&mut stdin))
                .await
                .map_err(|error| error.to_string())?
                .map_err(|error| error.to_string())?;
            listener.accept().await.map_err(|error| error.to_string())
        };
        Ok((process, connecting))
    }

    #[cfg(not(windows))]
    fn launch(
        &self,
        _spec: LongLivedSpec,
    ) -> Result<
        (
            ManagedProcess,
            impl Future<Output = Result<Connected, String>> + use<>,
        ),
        String,
    > {
        Err::<(ManagedProcess, std::future::Pending<_>), _>("named pipes need Windows".into())
    }

    /// Ends the running process: asks first, kills what is left.
    async fn end(&self) {
        let run = lock(&self.live).take();
        self.end_run(run).await;
    }

    async fn end_run(&self, run: Option<Run>) {
        if let Some(run) = run {
            let peer = &run.peer;
            let ended = tokio::time::timeout(STOP_LIMIT, async {
                if run.detached.is_some() && !matches!(peer.ping().await, Ok(false)) {
                    return false;
                }
                peer.ask_to_stop().await;
                peer.closed().await;
                if let Some(process) = &run.detached {
                    detached::ended(process).await;
                }
                true
            })
            .await;
            peer.close();
            // Whether a detached one that does not answer is busy is not known.
            if ended == Ok(true) || run.detached.is_none() {
                self.kill(&run);
            }
        }
        self.set(|status| {
            status.state = ServiceState::Stopped;
            status.pid = None;
        });
    }

    /// After the pause that follows a crash, a service nobody has called is as
    /// good as stopped: the next call starts it.
    async fn rest(&self, retry_at: Instant) {
        let trouble = self.turn.lock().await;
        if trouble.retry_at == Some(retry_at) && self.running().is_none() {
            self.set(|status| status.state = ServiceState::Stopped);
        }
    }

    fn unused_for(&self) -> Duration {
        if self.in_use.calls.load(Ordering::SeqCst) > 0 {
            return Duration::ZERO;
        }
        lock(&self.in_use.last).elapsed()
    }

    /// Stops a process nobody needs. False when it was used meanwhile.
    async fn end_if_unused(&self, idle: Duration) -> bool {
        let _turn = self.turn.lock().await;
        let run = {
            let mut live = lock(&self.live);
            // A call that began before this line is counted by now; one that
            // begins later finds no connection and waits for the turn.
            if self.unused_for() < idle {
                return false;
            }
            live.take()
        };
        self.end_run(run).await;
        true
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.stopped.cancel();
        if let Some(run) = lock(&self.live).take() {
            run.peer.close();
        }
        self.processes.close(&self.key());
    }
}

type Started = (Arc<Peer>, Option<Arc<SpawnedProcess>>, u32);

/// Resolves when the process ends, with what it left on stderr.
async fn exited(events: &mut broadcast::Receiver<ProcessStateEvent>, key: &ProcessKey) -> String {
    loop {
        match events.recv().await {
            Ok(event) if event.key == *key => match event.state {
                ProcessState::Failed {
                    reason,
                    stderr_tail,
                    ..
                } => return described(&reason, &stderr_tail),
                ProcessState::Stopped => return "it was stopped".into(),
                _ => {}
            },
            Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(broadcast::error::RecvError::Closed) => std::future::pending().await,
        }
    }
}

/// Follows one run of the process: notices its end, a hang, and that nobody
/// uses it any more.
async fn watch(service: Weak<Service>, peer: Arc<Peer>, detached: Option<Arc<SpawnedProcess>>) {
    let mut events = match service.upgrade() {
        Some(service) => service.processes.subscribe(),
        None => return,
    };
    let reason = loop {
        tokio::select! {
            () = peer.closed() => {
                let Some(service) = service.upgrade() else { return };
                // The exit code and stderr follow a moment after the pipe.
                let key = service.key();
                break tokio::time::timeout(Duration::from_secs(1), service.end_of(detached.as_deref(), exited(&mut events, &key)))
                    .await
                    .unwrap_or_else(|_| "the connection closed".into());
            }
            () = tokio::time::sleep(PING_EVERY) => {}
        }
        match tokio::time::timeout(PING_LIMIT, peer.ping()).await {
            Ok(Ok(busy)) => {
                let Some(service) = service.upgrade() else {
                    return;
                };
                if let &Start::OnDemand { idle } = &service.config.start
                    && !busy
                    && service.unused_for() >= idle
                    && service.end_if_unused(idle).await
                {
                    return;
                }
            }
            Ok(Err(_)) => {}
            Err(_) => {
                peer.close();
                break format!("it did not answer for {} s", PING_LIMIT.as_secs());
            }
        }
    };
    let Some(service) = service.upgrade() else {
        return;
    };
    let mut trouble = service.turn.lock().await;
    let run = lock(&service.live).take_if(|run| Arc::ptr_eq(&run.peer, &peer));
    // Otherwise it was stopped on purpose, or its end is known already.
    if let Some(run) = run {
        service.ended(&mut trouble, &run, &reason);
    }
    let retry_at = trouble.retry_at;
    drop(trouble);
    if let (Start::OnDemand { .. }, Some(retry_at)) = (&service.config.start, retry_at) {
        let service = Arc::downgrade(&service);
        tokio::time::sleep_until(retry_at.into()).await;
        if let Some(service) = service.upgrade() {
            service.rest(retry_at).await;
        }
    }
}

impl Caller for Service {
    fn call(
        self: Arc<Self>,
        method: &'static str,
        params: Value,
    ) -> BoxFuture<'static, Result<Value, Failure>> {
        Box::pin(async move {
            let _using = Using::new(&self.in_use);
            let peer = self.peer().await?;
            peer::call(&peer, method, params).await
        })
    }

    fn open(
        self: Arc<Self>,
        method: &'static str,
        params: Value,
    ) -> BoxStream<'static, Result<Value, Failure>> {
        let using = Using::new(&self.in_use);
        peer::flatten(async move {
            let peer = self.peer().await?;
            peer::open(peer, method, params).await
        })
        .map(move |item| {
            let _ = &using;
            item
        })
        .boxed()
    }

    /// Reaches only a running service: what it must know when it starts is
    /// given by `introduce`.
    fn post(&self, method: &'static str, params: Value) {
        if let Some(peer) = self.running() {
            Caller::post(&*peer, method, params);
        }
    }
}
