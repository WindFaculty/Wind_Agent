//! The host's side of the contracts: the same traits as in process, over the
//! service. It keeps what must outlive the service: the runs it was told
//! about, and the tokens handed out for them.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures_util::future::BoxFuture;
use futures_util::stream::StreamExt as _;
use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::{mpsc, oneshot};
use tokio::task::AbortHandle;
use tokio_util::sync::CancellationToken;
use windagent_types::{ContentRef, SessionId};

use crate::{
    ActionPageResult, AxSnapshot, Browser, BrowserClient, BrowserError, BrowserRunInfo,
    BrowserRunState, BrowserSearchItem, BrowserStatusResult, BrowserTargetFacts, BrowserUpdate,
    BrowserUpdateSink, BrowserWire as _, Bytes, CaptureTarget, CapturedFrame, CompletedDownload,
    ControlClient, ControlWire as _, DesktopControl, DesktopFault, DesktopHost, DownloadRetrigger,
    FrameStore, InputEvent, MouseButton, RequestGuard, ResearchTab, RunWaitOutcome,
    ScreenshotResult, SnapshotResult, TabCommand, TabsResult, WindowInfo,
};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Run {
    session_id: SessionId,
    url: Option<String>,
    title: Option<String>,
    /// Cancelled when the run closes.
    cancel: CancellationToken,
}

#[derive(Default)]
struct Guarded {
    allow: Option<RequestGuard>,
    blocked: Arc<Mutex<Vec<String>>>,
}

#[derive(Default)]
struct Seen {
    runs: Mutex<Runs>,
    tabs: Mutex<HashMap<u64, Guarded>>,
}

#[derive(Default)]
struct Runs {
    active: HashMap<String, Run>,
    closed: u64,
}

/// What reaches the object store and the interface, in the order it came.
enum Out {
    Frame(Vec<u8>, oneshot::Sender<Result<Option<ContentRef>, String>>),
    Remove(ContentRef),
    Update(BrowserUpdate),
    Lost,
}

/// The browser of the service, as the host sees it.
pub struct RemoteBrowser {
    client: BrowserClient,
    /// Whether the process runs or is starting. Without it there is no run, and
    /// a call that only tidies up must not start it.
    up: Box<dyn Fn() -> bool + Send + Sync>,
    seen: Arc<Seen>,
    next_tab: AtomicU64,
}

/// Answers what the service asks of the host, and holds what the host was told.
pub struct BrowserHost {
    seen: Arc<Seen>,
    out: UnboundedSender<Out>,
    previous_connection: Mutex<Option<CancellationToken>>,
}

impl BrowserHost {
    /// `frames` keeps screencast frames and `sink` receives the updates, both
    /// on a thread of their own.
    #[must_use]
    pub fn new(frames: Arc<dyn FrameStore>, sink: Arc<dyn BrowserUpdateSink>) -> Arc<Self> {
        let (out, mut received) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut stored = HashSet::new();
            while let Some(item) = received.recv().await {
                match item {
                    Out::Frame(bytes, kept) => {
                        let result = frames.put_frame(&bytes).await;
                        if let Ok(Some(content)) = &result {
                            stored.insert(content.clone());
                        }
                        let _ = kept.send(result);
                    }
                    Out::Remove(content) => {
                        stored.remove(&content);
                        frames.remove_frame(&content);
                    }
                    Out::Update(update) => sink.send(update),
                    Out::Lost => {
                        for content in stored.drain() {
                            frames.remove_frame(&content);
                        }
                    }
                }
            }
        });
        Arc::new(Self {
            seen: Arc::default(),
            out,
            previous_connection: Mutex::default(),
        })
    }

    /// Called during the service handshake, before it starts browser work.
    pub async fn watch_connection(
        self: &Arc<Self>,
        drained: impl Future<Output = ()> + Send + 'static,
    ) {
        let previous = lock(&self.previous_connection).clone();
        if let Some(previous) = previous {
            previous.cancelled().await;
        }
        let cleaned = CancellationToken::new();
        *lock(&self.previous_connection) = Some(cleaned.clone());
        let host = Arc::clone(self);
        tokio::spawn(async move {
            let _cleaned = cleaned.drop_guard();
            drained.await;
            host.lost();
        });
    }

    /// The process of the service is gone and its browser with it: every run it
    /// had is closed, for the interface and for whoever holds its token.
    pub fn lost(&self) {
        let mut runs = lock(&self.seen.runs);
        runs.closed += 1;
        for (run_id, run) in runs.active.drain() {
            run.cancel.cancel();
            let _ = self.out.send(Out::Update(BrowserUpdate {
                session_id: run.session_id,
                run_id,
                url: run.url.unwrap_or_else(|| "about:blank".to_string()),
                title: run.title,
                frame: None,
                state: BrowserRunState::Closed,
            }));
        }
        let _ = self.out.send(Out::Lost);
    }
}

impl RemoteBrowser {
    /// `host` answers the service behind `client`; `up` says whether its
    /// process runs or is starting.
    #[must_use]
    pub fn new(
        client: BrowserClient,
        up: impl Fn() -> bool + Send + Sync + 'static,
        host: &BrowserHost,
    ) -> Arc<Self> {
        Arc::new(Self {
            client,
            up: Box::new(up),
            seen: Arc::clone(&host.seen),
            next_tab: AtomicU64::new(1),
        })
    }
}

impl DesktopHost for BrowserHost {
    fn research_allows(&self, tab: u64, url: String) -> BoxFuture<'_, Result<bool, DesktopFault>> {
        let found = lock(&self.seen.tabs)
            .get(&tab)
            .map(|tab| (tab.allow.clone(), Arc::clone(&tab.blocked)));
        Box::pin(async move {
            let Some((Some(allow), blocked)) = found else {
                return Ok(false);
            };
            let allowed = allow(url.clone()).await;
            if !allowed {
                lock(&blocked).push(url);
            }
            Ok(allowed)
        })
    }

    fn frame_put(&self, frame: Bytes) -> BoxFuture<'_, Result<Option<ContentRef>, DesktopFault>> {
        Box::pin(async move {
            let (send, kept) = oneshot::channel();
            let _ = self.out.send(Out::Frame(frame.0, send));
            kept.await
                .map_err(|_| DesktopFault("Kho khung hình đã đóng.".to_string()))?
                .map_err(DesktopFault)
        })
    }

    fn frame_remove(&self, content: ContentRef) {
        let _ = self.out.send(Out::Remove(content));
    }

    fn browser_update(&self, update: BrowserUpdate) {
        let mut runs = lock(&self.seen.runs);
        if update.state == BrowserRunState::Closed {
            runs.closed += 1;
            if let Some(run) = runs.active.remove(&update.run_id) {
                run.cancel.cancel();
            }
            let _ = self.out.send(Out::Update(update));
            return;
        }
        let run = runs
            .active
            .entry(update.run_id.clone())
            .or_insert_with(|| Run {
                session_id: update.session_id.clone(),
                url: None,
                title: None,
                cancel: CancellationToken::new(),
            });
        run.url = Some(update.url.clone());
        run.title.clone_from(&update.title);
        let _ = self.out.send(Out::Update(update));
    }
}

impl RemoteBrowser {
    /// The token of a run, cancelled already when the run is known closed.
    fn token(&self, info: &BrowserRunInfo, before: u64) -> CancellationToken {
        let mut runs = lock(&self.seen.runs);
        if info.state == BrowserRunState::Closed
            || !(self.up)()
            || (runs.closed != before && !runs.active.contains_key(&info.run_id))
        {
            let cancelled = CancellationToken::new();
            cancelled.cancel();
            return cancelled;
        }
        let run = runs
            .active
            .entry(info.run_id.clone())
            .or_insert_with(|| Run {
                session_id: info.session_id.clone(),
                url: info.url.clone(),
                title: None,
                cancel: CancellationToken::new(),
            });
        run.cancel.clone()
    }
}

/// Gives up the call, and with it the step, when `cancel` fires.
async fn unless_cancelled<T>(
    cancel: &CancellationToken,
    call: BoxFuture<'_, Result<T, BrowserError>>,
) -> Result<T, BrowserError> {
    tokio_util::future::FutureExt::with_cancellation_token(call, cancel)
        .await
        .unwrap_or(Err(BrowserError::Cancelled))
}

impl Browser for RemoteBrowser {
    fn status(&self) -> BoxFuture<'_, Result<BrowserStatusResult, BrowserError>> {
        self.client.status()
    }

    fn open_profile<'a>(&'a self) -> BoxFuture<'a, Result<(), BrowserError>> {
        self.client.open_profile()
    }

    fn takeover<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, Result<(), BrowserError>> {
        self.client.takeover(run_id.to_string())
    }

    fn resume<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, Result<(), BrowserError>> {
        self.client.resume(run_id.to_string())
    }

    fn stop<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, Result<(), BrowserError>> {
        self.client.stop(run_id.to_string())
    }

    fn discard_session<'a>(&'a self, session_id: &'a SessionId) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            lock(&self.seen.runs).active.retain(|_, run| {
                if run.session_id == *session_id {
                    run.cancel.cancel();
                    false
                } else {
                    true
                }
            });
            if (self.up)() {
                let _ = self.client.discard_session(session_id.clone()).await;
            }
        })
    }

    fn stop_session<'a>(&'a self, session_id: &'a SessionId) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if (self.up)() {
                let _ = self.client.stop_session(session_id.clone()).await;
            }
        })
    }

    fn set_waiting_owner<'a>(
        &'a self,
        session_id: &'a SessionId,
        waiting: bool,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if (self.up)() {
                let _ = self
                    .client
                    .set_waiting_owner(session_id.clone(), waiting)
                    .await;
            }
        })
    }

    fn wait_if_paused_for_session<'a>(
        &'a self,
        session_id: &'a SessionId,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<RunWaitOutcome, BrowserError>> {
        Box::pin(async move {
            if !(self.up)() {
                return Ok(RunWaitOutcome::Active);
            }
            unless_cancelled(cancel, self.client.wait_if_paused(session_id.clone())).await
        })
    }

    fn run_cancel_token<'a>(
        &'a self,
        session_id: &'a SessionId,
    ) -> BoxFuture<'a, Option<CancellationToken>> {
        Box::pin(async move {
            let before = lock(&self.seen.runs).closed;
            let info = self.current_run_info(session_id).await?;
            Some(self.token(&info, before))
        })
    }

    fn current_run_info<'a>(
        &'a self,
        session_id: &'a SessionId,
    ) -> BoxFuture<'a, Option<BrowserRunInfo>> {
        Box::pin(async move {
            if !(self.up)() {
                return None;
            }
            self.client
                .current_run_info(session_id.clone())
                .await
                .ok()
                .flatten()
        })
    }

    fn next_step<'a>(&'a self, session_id: &'a SessionId) -> BoxFuture<'a, (String, u64)> {
        Box::pin(async move {
            let none = ("browser-none".to_string(), 1);
            if !(self.up)() {
                return none;
            }
            self.client
                .next_step(session_id.clone())
                .await
                .unwrap_or(none)
        })
    }

    fn open_url<'a>(
        &'a self,
        session_id: &'a SessionId,
        url: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ActionPageResult, BrowserError>> {
        Box::pin(unless_cancelled(
            cancel,
            self.client.open_url(session_id.clone(), url.to_string()),
        ))
    }

    fn snapshot<'a>(
        &'a self,
        session_id: &'a SessionId,
        max_chars: Option<usize>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<SnapshotResult, BrowserError>> {
        Box::pin(unless_cancelled(
            cancel,
            self.client.snapshot(session_id.clone(), max_chars),
        ))
    }

    fn extract_search_results<'a>(
        &'a self,
        session_id: &'a SessionId,
        max_results: usize,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<BrowserSearchItem>, BrowserError>> {
        Box::pin(unless_cancelled(
            cancel,
            self.client
                .extract_search_results(session_id.clone(), max_results),
        ))
    }

    fn classify_ref<'a>(
        &'a self,
        session_id: &'a SessionId,
        element_ref: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(i64, BrowserTargetFacts), BrowserError>> {
        Box::pin(unless_cancelled(
            cancel,
            self.client
                .classify_ref(session_id.clone(), element_ref.to_string()),
        ))
    }

    fn classify_active<'a>(
        &'a self,
        session_id: &'a SessionId,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<BrowserTargetFacts, BrowserError>> {
        Box::pin(unless_cancelled(
            cancel,
            self.client.classify_active(session_id.clone()),
        ))
    }

    fn click<'a>(
        &'a self,
        session_id: &'a SessionId,
        element_ref: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ActionPageResult, BrowserError>> {
        Box::pin(unless_cancelled(
            cancel,
            self.client
                .click(session_id.clone(), element_ref.to_string()),
        ))
    }

    fn type_text<'a>(
        &'a self,
        session_id: &'a SessionId,
        element_ref: &'a str,
        text: &'a str,
        submit: bool,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ActionPageResult, BrowserError>> {
        Box::pin(unless_cancelled(
            cancel,
            self.client.type_text(
                session_id.clone(),
                element_ref.to_string(),
                text.to_string(),
                submit,
            ),
        ))
    }

    fn press_key<'a>(
        &'a self,
        session_id: &'a SessionId,
        key: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ActionPageResult, BrowserError>> {
        Box::pin(unless_cancelled(
            cancel,
            self.client.press_key(session_id.clone(), key.to_string()),
        ))
    }

    fn select<'a>(
        &'a self,
        session_id: &'a SessionId,
        element_ref: &'a str,
        value: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ActionPageResult, BrowserError>> {
        Box::pin(unless_cancelled(
            cancel,
            self.client.select(
                session_id.clone(),
                element_ref.to_string(),
                value.to_string(),
            ),
        ))
    }

    fn scroll<'a>(
        &'a self,
        session_id: &'a SessionId,
        up: bool,
        amount: u64,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ActionPageResult, BrowserError>> {
        Box::pin(unless_cancelled(
            cancel,
            self.client.scroll(session_id.clone(), up, amount),
        ))
    }

    fn back<'a>(
        &'a self,
        session_id: &'a SessionId,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ActionPageResult, BrowserError>> {
        Box::pin(unless_cancelled(
            cancel,
            self.client.back(session_id.clone()),
        ))
    }

    fn screenshot<'a>(
        &'a self,
        session_id: &'a SessionId,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ScreenshotResult, BrowserError>> {
        Box::pin(unless_cancelled(
            cancel,
            self.client.screenshot(session_id.clone()),
        ))
    }

    fn tabs<'a>(
        &'a self,
        session_id: &'a SessionId,
        command: TabCommand,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<TabsResult, BrowserError>> {
        Box::pin(unless_cancelled(
            cancel,
            self.client.tabs(session_id.clone(), command),
        ))
    }

    fn complete_approved_download<'a>(
        &'a self,
        session_id: &'a SessionId,
        downloads_dir: &'a Path,
        retrigger: DownloadRetrigger,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<CompletedDownload, BrowserError>> {
        Box::pin(unless_cancelled(
            cancel,
            self.client.complete_approved_download(
                session_id.clone(),
                downloads_dir.to_path_buf(),
                retrigger,
            ),
        ))
    }

    fn shutdown<'a>(&'a self) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if (self.up)() {
                let _ = self.client.shutdown().await;
            }
        })
    }

    fn open_research_tab(
        &self,
        guard: RequestGuard,
    ) -> BoxFuture<'_, Result<Box<dyn ResearchTab>, BrowserError>> {
        let id = self.next_tab.fetch_add(1, Ordering::SeqCst);
        let blocked = Arc::default();
        lock(&self.seen.tabs).insert(
            id,
            Guarded {
                allow: Some(guard),
                blocked: Arc::clone(&blocked),
            },
        );
        let tab = RemoteTab {
            client: BrowserClient(Arc::clone(&self.client.0)),
            seen: Arc::clone(&self.seen),
            id,
            blocked,
            closed: false,
        };
        Box::pin(async move {
            // Dropped here or half way, the tab is forgotten on both sides.
            tab.client.research_open(id).await?;
            Ok(Box::new(tab) as Box<dyn ResearchTab>)
        })
    }
}

struct RemoteTab {
    client: BrowserClient,
    seen: Arc<Seen>,
    id: u64,
    /// Addresses the guard refused; the guard runs here.
    blocked: Arc<Mutex<Vec<String>>>,
    closed: bool,
}

impl ResearchTab for RemoteTab {
    fn navigate<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<(), BrowserError>> {
        lock(&self.blocked).clear();
        self.client.research_navigate(self.id, url.to_string())
    }

    fn blocked(&self) -> Vec<String> {
        lock(&self.blocked).clone()
    }

    fn search_results(&self) -> BoxFuture<'_, Result<Value, BrowserError>> {
        self.client.research_search_results(self.id)
    }

    fn page_content(&self) -> BoxFuture<'_, Result<Value, BrowserError>> {
        self.client.research_page_content(self.id)
    }

    fn close(mut self: Box<Self>) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            let _ = self.client.research_close(self.id).await;
            self.closed = true;
        })
    }
}

impl Drop for RemoteTab {
    fn drop(&mut self) {
        lock(&self.seen.tabs).remove(&self.id);
        if !self.closed {
            self.client.research_drop(self.id);
        }
    }
}

/// The desktop of the service, as the host sees it.
pub struct RemoteDesktop {
    client: ControlClient,
    /// The desktop as the host's own process reaches it, for what must not be
    /// done by the service: opening apps, and preparing to measure the screen.
    local: Arc<dyn DesktopControl>,
}

impl RemoteDesktop {
    #[must_use]
    pub fn new(client: ControlClient, local: Arc<dyn DesktopControl>) -> Self {
        Self { client, local }
    }
}

/// Stops the stream of input events when dropped.
struct Listening(AbortHandle);

impl Drop for Listening {
    fn drop(&mut self) {
        self.0.abort();
    }
}

macro_rules! remote {
    ($($name:ident($($arg:ident: $ty:ty => $value:expr),*) -> $ok:ty;)*) => {$(
        fn $name<'a>(&'a self $(, $arg: $ty)*) -> BoxFuture<'a, Result<$ok, String>> {
            let call = self.client.$name($($value),*);
            Box::pin(async move { call.await.map_err(|fault| fault.0) })
        }
    )*};
}

impl DesktopControl for RemoteDesktop {
    fn release_inputs(&self, keys: Vec<String>, buttons: Vec<MouseButton>) -> BoxFuture<'_, ()> {
        self.local.release_inputs(keys, buttons)
    }

    fn prepare(&self) {
        self.local.prepare();
    }

    remote! {
        capture(target: &'a CaptureTarget => target.clone(), max_width: u32 => max_width)
            -> CapturedFrame;
        window(window_id: &'a str => window_id.to_string()) -> WindowInfo;
        focus_window(window_id: &'a str => window_id.to_string()) -> ();
        read_ax(window_id: &'a str => window_id.to_string(), max_elements: usize => max_elements)
            -> AxSnapshot;
        invoke(snapshot_id: &'a str => snapshot_id.to_string(), index: u32 => index) -> String;
        set_value(
            snapshot_id: &'a str => snapshot_id.to_string(),
            index: u32 => index,
            text: &'a str => text.to_string()
        ) -> String;
        focus_element(snapshot_id: &'a str => snapshot_id.to_string(), index: u32 => index)
            -> String;
        move_to(x: i32 => x, y: i32 => y) -> ();
        click(x: i32 => x, y: i32 => y, button: MouseButton => button, count: u32 => count) -> ();
        drag(from: (i32, i32) => from, to: (i32, i32) => to, button: MouseButton => button) -> ();
        scroll(x: i32 => x, y: i32 => y, dx: i32 => dx, dy: i32 => dy) -> ();
        type_text(text: &'a str => text.to_string()) -> ();
        press(chord: &'a str => chord.to_string()) -> ();
        key_down(key: &'a str => key.to_string()) -> ();
        key_up(key: &'a str => key.to_string()) -> ();
        mouse_down(button: MouseButton => button) -> ();
        mouse_up(button: MouseButton => button) -> ();
    }

    fn open<'a>(&'a self, target: &'a str) -> BoxFuture<'a, Result<String, String>> {
        self.local.open(target)
    }

    fn cursor<'a>(&'a self) -> BoxFuture<'a, Option<(i32, i32)>> {
        Box::pin(async move { self.client.cursor().await.ok().flatten() })
    }

    fn foreground_window<'a>(&'a self) -> BoxFuture<'a, Option<WindowInfo>> {
        Box::pin(async move { self.client.foreground_window().await.ok().flatten() })
    }

    fn windows<'a>(&'a self) -> BoxFuture<'a, Vec<WindowInfo>> {
        Box::pin(async move { self.client.windows().await.unwrap_or_default() })
    }

    fn process_path<'a>(&'a self, pid: u32) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move { self.client.process_path(pid).await.ok().flatten() })
    }

    fn hosted_pid<'a>(&'a self, hwnd: usize) -> BoxFuture<'a, Option<u32>> {
        Box::pin(async move { self.client.hosted_pid(hwnd).await.ok().flatten() })
    }

    fn watch_input<'a>(
        &'a self,
        events: UnboundedSender<InputEvent>,
    ) -> BoxFuture<'a, Result<Box<dyn Send>, String>> {
        let mut input = self.client.input();
        Box::pin(async move {
            match input.next().await {
                Some(Ok(_)) => {}
                Some(Err(fault)) => return Err(fault.0),
                None => {
                    return Err(DesktopFault::from(windagent_service::CallError::Lost(
                        "the input monitor ended".to_string(),
                    ))
                    .0);
                }
            }
            let task = tokio::spawn(async move {
                while let Some(Ok(event)) = input.next().await {
                    if let Some(event) = event
                        && events.send(event).is_err()
                    {
                        return;
                    }
                }
                // The stop key is no longer watched: nothing may go on.
                let _ = events.send(InputEvent::MonitorLost);
            });
            Ok(Box::new(Listening(task.abort_handle())) as Box<dyn Send>)
        })
    }
}
