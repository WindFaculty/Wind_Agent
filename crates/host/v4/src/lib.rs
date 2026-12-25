//! API v4: translates between the contract and the domains.
//!
//! A handler calls the operation of a domain and translates the result; it
//! decides nothing itself. Every event of the host passes through one feed; the
//! [`project`] loop turns it into v4 events.
//!
//! One namespace is one module with `register` and, when it has events of its
//! own, `project`.

mod approval;
mod assistant;
mod browser;
mod change;
mod checkpoints;
mod code;
mod company;
mod convert;
#[cfg(debug_assertions)]
pub mod dev;
mod error;
mod extension;
mod file;
mod git;
mod history;
mod inbox;
mod memory;
mod model;
mod notes;
mod notification;
mod orchestration;
mod overview;
mod run;
mod session;
mod setting;
mod system;
mod turn;
mod usage;
mod value;
mod vm;
mod workspace;
mod worktrees;

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{Notify, OnceCell, mpsc};
use tokio_util::sync::CancellationToken;
use windagent_api_v4::error::{ApiError, ErrorCode};
use windagent_events::{AnyEvent, Listener};
use windagent_rpc::{EventHub, HostDescription, Jobs, Router, Server};

use windagent_host_core::state::HostState;

type Result<T> = std::result::Result<T, ApiError>;

/// How long a host that is asked to stop may take to store its state.
const SHUTDOWN_DEADLINE: Duration = Duration::from_secs(2);

/// What waits for the projection.
enum Fed {
    Event(AnyEvent),
    /// Tells the sender that everything before it is projected.
    Barrier(Arc<Notify>),
}

/// Never blocks: a projection calls handlers that emit events in turn.
struct Feed(mpsc::UnboundedSender<Fed>);

impl Listener for Feed {
    fn hear(&self, event: AnyEvent) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        let _ = self.0.send(Fed::Event(event));
        Box::pin(std::future::ready(()))
    }
}

/// What every v4 handler works with.
pub struct Bridge {
    state: Arc<HostState>,
    /// Set once the state is stored for good.
    ended: OnceCell<()>,
    feed: mpsc::UnboundedSender<Fed>,
    hub: Arc<EventHub>,
    jobs: Arc<Jobs>,
    sessions: session::Sessions,
    approvals: approval::Approvals,
    notifications: notification::Notifications,
    vm: vm::Vm,
    assistant: assistant::Assistant,
    voice: assistant::Voice,
    browser: browser::Browser,
    notes: notes::Notes,
    orchestration: orchestration::Orchestration,
    overviews: overview::OverviewFeed,
    run: run::RunFeed,
    system: system::SystemFeed,
    previews: file::Previews,
    workspaces: workspace::Workspaces,
    models: model::Models,
    extensions: extension::Extensions,
    /// Ends the connections of this host.
    stop: CancellationToken,
}

impl Bridge {
    /// Finishes running work and stores it. Everyone who asks waits for the
    /// same end.
    async fn shut_down(&self) {
        let finish = async {
            let end = tokio::time::timeout(SHUTDOWN_DEADLINE, self.state.shutdown());
            if end.await.is_err() {
                eprintln!("windagent-runtime-host: shutdown exceeded {SHUTDOWN_DEADLINE:?}");
            }
        };
        self.ended.get_or_init(|| finish).await;
    }

    /// Resolves after everything the host has reported so far is projected, so
    /// that a snapshot includes the caller's own changes.
    async fn settled(&self) {
        let reached = Arc::new(Notify::new());
        if self.feed.send(Fed::Barrier(Arc::clone(&reached))).is_ok() {
            tokio::select! {
                () = reached.notified() => {}
                () = self.stop.cancelled() => {}
            }
        }
    }
}

/// API v4 of one host process, ready to serve connections.
pub struct Host {
    bridge: Arc<Bridge>,
    server: Arc<Server<Bridge>>,
}

impl Host {
    /// Takes over the events of the host, so a process speaks either v3
    /// or v4.
    pub fn start(state: Arc<HostState>) -> io::Result<Self> {
        let notifications = notification::Notifications::open(Arc::clone(&state.library))?;
        let vm = vm::Vm::open(&state)?;
        let assistant = assistant::Assistant::open(Arc::clone(&state.library))?;
        let notes = notes::Notes::open(Arc::clone(&state.library))?;
        let models = model::Models::new(&state);
        let (feed, events) = mpsc::unbounded_channel();
        state.events.listen(Arc::new(Feed(feed.clone())));
        let hub = Arc::new(EventHub::default());
        let bridge = Arc::new(Bridge {
            state: Arc::clone(&state),
            ended: OnceCell::new(),
            feed,
            hub: Arc::clone(&hub),
            jobs: Jobs::new(Arc::clone(&hub)),
            sessions: session::Sessions::default(),
            approvals: approval::Approvals::default(),
            notifications,
            vm,
            assistant,
            voice: assistant::Voice::new(),
            browser: browser::Browser::default(),
            notes,
            orchestration: orchestration::Orchestration::default(),
            overviews: overview::OverviewFeed::default(),
            run: run::RunFeed::default(),
            system: system::SystemFeed::new(&state),
            previews: file::Previews::default(),
            workspaces: workspace::Workspaces::default(),
            models,
            extensions: extension::Extensions::new(),
            stop: CancellationToken::new(),
        });
        tokio::spawn(project(Arc::clone(&bridge), events));
        state.models().kick_catalog_probe();
        vm::spawn(Arc::clone(&bridge));
        assistant::spawn(Arc::clone(&bridge));
        state.start_recovery();

        let mut router = Router::default();
        bridge.jobs.register(&mut router);
        system::register(&mut router);
        session::register(&mut router);
        turn::register(&mut router);
        approval::register(&mut router);
        orchestration::register(&mut router);
        overview::register(&mut router);
        run::register(&mut router);
        inbox::register(&mut router);
        vm::register(&mut router);
        assistant::register(&mut router);
        browser::register(&mut router);
        company::register(&mut router);
        change::register(&mut router);
        checkpoints::register(&mut router);
        code::register(&mut router);
        notes::register(&mut router);
        file::register(&mut router);
        git::register(&mut router);
        workspace::register(&mut router);
        worktrees::register(&mut router);
        workspace::start(&bridge);
        overview::start(&bridge);
        system::spawn(Arc::clone(&bridge));
        model::register(&mut router);
        usage::register(&mut router);
        setting::register(&mut router);
        extension::register(&mut router);
        memory::register(&mut router);
        router.wrap(code::traced);
        let describe = Arc::clone(&bridge);
        let server = Server::new(Arc::clone(&bridge), router, hub, move || HostDescription {
            build_id: system::build_id(),
            host_version: env!("CARGO_PKG_VERSION").to_owned(),
            services: system::services(&describe.state),
        });
        Ok(Self { bridge, server })
    }

    /// Serves length-prefixed frames until the client leaves or asks the host
    /// to stop.
    pub async fn serve<R, W>(&self, first: Option<Vec<u8>>, input: R, output: W) -> io::Result<()>
    where
        R: AsyncRead + Unpin + Send,
        W: AsyncWrite + Unpin + Send,
    {
        tokio::select! {
            served = self.server.serve(first, input, output) => served,
            () = self.bridge.stop.cancelled() => Ok(()),
        }
    }

    /// Finishes running work and stores it.
    pub async fn shutdown(&self) {
        self.bridge.shut_down().await;
        self.bridge.stop.cancel();
    }
}

/// What a client is told when another host already works on the profile.
#[must_use]
pub fn profile_in_use() -> ApiError {
    ApiError::new(
        ErrorCode::InvalidState,
        "WindAgent đang chạy ở một nơi khác với cùng dữ liệu. Hãy đóng nơi đó rồi mở lại.",
    )
}

/// Whether the first frame of a connection comes from a v4 client.
#[must_use]
pub fn is_first_frame(body: &[u8]) -> bool {
    use windagent_api_v4::{method::Method, ns::system::SystemHandshake};
    serde_json::from_slice::<windagent_api_v4::frame::Request>(body)
        .is_ok_and(|request| request.method == SystemHandshake::SPEC.name)
}

/// One event at a time and in the order of the host, which is what makes
/// [`Bridge::settled`] and the numbers of a topic meaningful.
async fn project(bridge: Arc<Bridge>, mut events: mpsc::UnboundedReceiver<Fed>) {
    loop {
        let event = tokio::select! {
            event = events.recv() => event,
            () = bridge.stop.cancelled() => None,
        };
        match event {
            None => break,
            Some(Fed::Barrier(reached)) => reached.notify_one(),
            Some(Fed::Event(event)) => {
                session::project(&bridge, &event).await;
                approval::project(&bridge, &event).await;
                orchestration::project(&bridge, &event).await;
                run::project(&bridge, &event).await;
                notification::project(&bridge, &event).await;
                assistant::project(&bridge, &event).await;
                assistant::voice_project(&bridge, &event);
                browser::project(&bridge, &event);
                system::project(&bridge, &event);
                workspace::project(&bridge, &event).await;
                notes::project(&bridge, &event).await;
                model::project(&bridge, &event).await;
                overview::project(&bridge);
                extension::project(&bridge, &event).await;
            }
        }
    }
}
