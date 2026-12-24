//! API v4 on top of the host as it is now.
//!
//! A handler translates its parameters to v3, runs the v3 handler and
//! translates the result. Every v3 notification passes through one feed; the
//! [`project`] loop turns it into v4 events. When a domain moves to its own
//! crate, its handlers here call the domain instead and the contract stays.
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
mod vm;
mod workspace;
mod worktrees;

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;

use serde::{Serialize, de::DeserializeOwned};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;
use windagent_api_v4::error::{ApiError, ErrorCode};
use windagent_events::{AnyEvent, Listener};
use windagent_rpc::{EventHub, HostDescription, Jobs, Router, Server};

use crate::host::HostRuntime;
use crate::rpc::{self, HostContext, handlers};
use crate::state::HostState;

type Result<T> = std::result::Result<T, ApiError>;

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
    v3: Arc<HostContext>,
    v3_handlers: rpc::Router,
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
    /// Calls a v3 method.
    async fn v3<P: Serialize, R: DeserializeOwned>(&self, method: &str, params: &P) -> Result<R> {
        let params = serde_json::to_value(params).map_err(error::internal)?;
        let params = without_nulls(params);
        let reply = self
            .v3_handlers
            .call(Arc::clone(&self.v3), method, params)
            .ok_or_else(|| ApiError::new(ErrorCode::Unsupported, "Host chưa hỗ trợ việc này."))?;
        let result = reply.await.map_err(error::from_v3)?;
        serde_json::from_value(result).map_err(error::internal)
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

/// Bỏ các trường `null` khi gọi handler v3: v3 phân biệt vắng mặt với `null`.
fn without_nulls(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => serde_json::Value::Object(
            map.into_iter()
                .filter(|(_, value)| !value.is_null())
                .map(|(key, value)| (key, without_nulls(value)))
                .collect(),
        ),
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.into_iter().map(without_nulls).collect())
        }
        other => other,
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
    pub fn start(runtime: Arc<HostRuntime>) -> io::Result<Self> {
        let state = runtime.v3_state()?;
        let notifications = notification::Notifications::open(state.profile_root.root())?;
        let vm = vm::Vm::open(&state)?;
        let assistant = assistant::Assistant::open(state.profile_root.root())?;
        let notes = notes::Notes::open(state.profile_root.root())?;
        let models = model::Models::new(&state);
        let (feed, events) = mpsc::unbounded_channel();
        state.events.listen(Arc::new(Feed(feed.clone())));
        let v3 = HostContext::detached(runtime, Arc::clone(&state));
        v3.install_host_shutdown_hook();
        let hub = Arc::new(EventHub::default());
        let bridge = Arc::new(Bridge {
            state: Arc::clone(&state),
            v3: Arc::new(v3),
            v3_handlers: handlers::router().0,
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
        notification::register(&mut router);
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
        self.bridge.v3.begin_shutdown().await;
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
