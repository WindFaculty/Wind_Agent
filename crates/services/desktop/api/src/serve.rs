//! The side of the contracts that the service answers, over the same traits
//! the host would use in its own process.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures_util::future::BoxFuture;
use futures_util::stream::{BoxStream, StreamExt as _};
use serde_json::Value;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio_util::sync::CancellationToken;
use windagent_types::{ContentRef, SessionId};

use crate::{
    ActionPageResult, AxSnapshot, Browser, BrowserError, BrowserRunInfo, BrowserSearchItem,
    BrowserStatusResult, BrowserTargetFacts, BrowserUpdate, BrowserUpdateSink, BrowserWire, Bytes,
    CaptureTarget, CapturedFrame, CompletedDownload, ControlWire, DesktopControl, DesktopFault,
    DesktopHost as _, DesktopHostClient, DownloadRetrigger, FrameStore, InputEvent, MouseButton,
    RequestGuard, ResearchTab, RunWaitOutcome, ScreenshotResult, SnapshotResult, TabCommand,
    TabsResult, WindowInfo,
};

/// Runs one step on a task of its own, so that a dropped call cancels it the
/// way a caller in the same process would: what the step cleans up after
/// itself is still done.
async fn cancellable<T: Send + 'static, F>(
    step: impl FnOnce(CancellationToken) -> F,
) -> Result<T, BrowserError>
where
    F: Future<Output = Result<T, BrowserError>> + Send + 'static,
{
    let cancel = CancellationToken::new();
    let _dropped = cancel.clone().drop_guard();
    tokio::spawn(step(cancel))
        .await
        .unwrap_or_else(|error| Err(BrowserError::Platform(error.to_string())))
}

/// [`BrowserWire`] over a browser.
pub struct BrowserServer {
    browser: Arc<dyn Browser>,
    host: Arc<DesktopHostClient>,
    tabs: Mutex<HashMap<u64, Arc<dyn ResearchTab>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl BrowserServer {
    #[must_use]
    pub fn new(browser: Arc<dyn Browser>, host: Arc<DesktopHostClient>) -> Arc<Self> {
        Arc::new(Self {
            browser,
            host,
            tabs: Mutex::default(),
        })
    }

    /// Whether a research tab is open.
    #[must_use]
    pub fn researching(&self) -> bool {
        !lock(&self.tabs).is_empty()
    }

    fn tab(&self, tab: u64) -> Result<Arc<dyn ResearchTab>, BrowserError> {
        lock(&self.tabs)
            .get(&tab)
            .cloned()
            .ok_or_else(|| BrowserError::InvalidTab("Tab đọc trang đã đóng.".to_string()))
    }
}

macro_rules! step {
    ($self:ident, |$browser:ident, $cancel:ident| $work:expr) => {{
        let $browser = Arc::clone(&$self.browser);
        Box::pin(cancellable(move |$cancel| async move { $work.await }))
    }};
}

impl BrowserWire for BrowserServer {
    fn status(&self) -> BoxFuture<'_, Result<BrowserStatusResult, BrowserError>> {
        self.browser.status()
    }

    fn open_profile(&self) -> BoxFuture<'_, Result<(), BrowserError>> {
        self.browser.open_profile()
    }

    fn takeover(&self, run_id: String) -> BoxFuture<'_, Result<(), BrowserError>> {
        Box::pin(async move { self.browser.takeover(&run_id).await })
    }

    fn resume(&self, run_id: String) -> BoxFuture<'_, Result<(), BrowserError>> {
        Box::pin(async move { self.browser.resume(&run_id).await })
    }

    fn stop(&self, run_id: String) -> BoxFuture<'_, Result<(), BrowserError>> {
        Box::pin(async move { self.browser.stop(&run_id).await })
    }

    fn discard_session(&self, session_id: SessionId) -> BoxFuture<'_, Result<(), BrowserError>> {
        Box::pin(async move {
            self.browser.discard_session(&session_id).await;
            Ok(())
        })
    }

    fn stop_session(&self, session_id: SessionId) -> BoxFuture<'_, Result<(), BrowserError>> {
        Box::pin(async move {
            self.browser.stop_session(&session_id).await;
            Ok(())
        })
    }

    fn set_waiting_owner(
        &self,
        session_id: SessionId,
        waiting: bool,
    ) -> BoxFuture<'_, Result<(), BrowserError>> {
        Box::pin(async move {
            self.browser.set_waiting_owner(&session_id, waiting).await;
            Ok(())
        })
    }

    fn wait_if_paused(
        &self,
        session_id: SessionId,
    ) -> BoxFuture<'_, Result<RunWaitOutcome, BrowserError>> {
        step!(self, |browser, cancel| browser
            .wait_if_paused_for_session(&session_id, &cancel))
    }

    fn current_run_info(
        &self,
        session_id: SessionId,
    ) -> BoxFuture<'_, Result<Option<BrowserRunInfo>, BrowserError>> {
        Box::pin(async move { Ok(self.browser.current_run_info(&session_id).await) })
    }

    fn next_step(
        &self,
        session_id: SessionId,
    ) -> BoxFuture<'_, Result<(String, u64), BrowserError>> {
        Box::pin(async move { Ok(self.browser.next_step(&session_id).await) })
    }

    fn open_url(
        &self,
        session_id: SessionId,
        url: String,
    ) -> BoxFuture<'_, Result<ActionPageResult, BrowserError>> {
        step!(self, |browser, cancel| browser.open_url(
            &session_id,
            &url,
            &cancel
        ))
    }

    fn snapshot(
        &self,
        session_id: SessionId,
        max_chars: Option<usize>,
    ) -> BoxFuture<'_, Result<SnapshotResult, BrowserError>> {
        step!(self, |browser, cancel| browser.snapshot(
            &session_id,
            max_chars,
            &cancel
        ))
    }

    fn extract_search_results(
        &self,
        session_id: SessionId,
        max_results: usize,
    ) -> BoxFuture<'_, Result<Vec<BrowserSearchItem>, BrowserError>> {
        step!(self, |browser, cancel| browser.extract_search_results(
            &session_id,
            max_results,
            &cancel
        ))
    }

    fn classify_ref(
        &self,
        session_id: SessionId,
        element_ref: String,
    ) -> BoxFuture<'_, Result<(i64, BrowserTargetFacts), BrowserError>> {
        step!(self, |browser, cancel| browser.classify_ref(
            &session_id,
            &element_ref,
            &cancel
        ))
    }

    fn classify_active(
        &self,
        session_id: SessionId,
    ) -> BoxFuture<'_, Result<BrowserTargetFacts, BrowserError>> {
        step!(self, |browser, cancel| browser
            .classify_active(&session_id, &cancel))
    }

    fn click(
        &self,
        session_id: SessionId,
        element_ref: String,
    ) -> BoxFuture<'_, Result<ActionPageResult, BrowserError>> {
        step!(self, |browser, cancel| browser.click(
            &session_id,
            &element_ref,
            &cancel
        ))
    }

    fn type_text(
        &self,
        session_id: SessionId,
        element_ref: String,
        text: String,
        submit: bool,
    ) -> BoxFuture<'_, Result<ActionPageResult, BrowserError>> {
        step!(self, |browser, cancel| browser.type_text(
            &session_id,
            &element_ref,
            &text,
            submit,
            &cancel
        ))
    }

    fn press_key(
        &self,
        session_id: SessionId,
        key: String,
    ) -> BoxFuture<'_, Result<ActionPageResult, BrowserError>> {
        step!(self, |browser, cancel| browser.press_key(
            &session_id,
            &key,
            &cancel
        ))
    }

    fn select(
        &self,
        session_id: SessionId,
        element_ref: String,
        value: String,
    ) -> BoxFuture<'_, Result<ActionPageResult, BrowserError>> {
        step!(self, |browser, cancel| browser.select(
            &session_id,
            &element_ref,
            &value,
            &cancel
        ))
    }

    fn scroll(
        &self,
        session_id: SessionId,
        up: bool,
        amount: u64,
    ) -> BoxFuture<'_, Result<ActionPageResult, BrowserError>> {
        step!(self, |browser, cancel| browser.scroll(
            &session_id,
            up,
            amount,
            &cancel
        ))
    }

    fn back(&self, session_id: SessionId) -> BoxFuture<'_, Result<ActionPageResult, BrowserError>> {
        step!(self, |browser, cancel| browser.back(&session_id, &cancel))
    }

    fn screenshot(
        &self,
        session_id: SessionId,
    ) -> BoxFuture<'_, Result<ScreenshotResult, BrowserError>> {
        step!(self, |browser, cancel| browser
            .screenshot(&session_id, &cancel))
    }

    fn tabs(
        &self,
        session_id: SessionId,
        command: TabCommand,
    ) -> BoxFuture<'_, Result<TabsResult, BrowserError>> {
        step!(self, |browser, cancel| browser.tabs(
            &session_id,
            command,
            &cancel
        ))
    }

    fn complete_approved_download(
        &self,
        session_id: SessionId,
        downloads_dir: PathBuf,
        retrigger: DownloadRetrigger,
    ) -> BoxFuture<'_, Result<CompletedDownload, BrowserError>> {
        step!(self, |browser, cancel| browser.complete_approved_download(
            &session_id,
            &downloads_dir,
            retrigger,
            &cancel
        ))
    }

    fn research_open(&self, tab: u64) -> BoxFuture<'_, Result<(), BrowserError>> {
        let host = Arc::clone(&self.host);
        let guard: RequestGuard = Arc::new(move |url| {
            let host = Arc::clone(&host);
            // Without an answer the request does not leave.
            Box::pin(async move { host.research_allows(tab, url).await.unwrap_or(false) })
        });
        Box::pin(async move {
            let opened = self.browser.open_research_tab(guard).await?;
            lock(&self.tabs).insert(tab, Arc::from(opened));
            Ok(())
        })
    }

    fn research_navigate(&self, tab: u64, url: String) -> BoxFuture<'_, Result<(), BrowserError>> {
        Box::pin(async move { self.tab(tab)?.navigate(&url).await })
    }

    fn research_search_results(&self, tab: u64) -> BoxFuture<'_, Result<Value, BrowserError>> {
        Box::pin(async move { self.tab(tab)?.search_results().await })
    }

    fn research_page_content(&self, tab: u64) -> BoxFuture<'_, Result<Value, BrowserError>> {
        Box::pin(async move { self.tab(tab)?.page_content().await })
    }

    fn research_close(&self, tab: u64) -> BoxFuture<'_, Result<(), BrowserError>> {
        let opened = lock(&self.tabs).remove(&tab);
        Box::pin(async move {
            // A tab still in use closes when its last user drops it.
            drop(opened);
            Ok(())
        })
    }

    fn shutdown(&self) -> BoxFuture<'_, Result<(), BrowserError>> {
        Box::pin(async move {
            let tabs = std::mem::take(&mut *lock(&self.tabs));
            drop(tabs);
            self.browser.shutdown().await;
            Ok(())
        })
    }

    fn research_drop(&self, tab: u64) {
        let opened = lock(&self.tabs).remove(&tab);
        drop(opened);
    }
}

/// Waits for the host to store each frame before sending the next one.
pub struct HostFrames {
    host: Arc<DesktopHostClient>,
}

impl HostFrames {
    #[must_use]
    pub fn new(host: Arc<DesktopHostClient>) -> Arc<Self> {
        Arc::new(Self { host })
    }
}

impl FrameStore for HostFrames {
    fn put_frame<'a>(
        &'a self,
        bytes: &'a [u8],
    ) -> BoxFuture<'a, Result<Option<ContentRef>, String>> {
        Box::pin(async move {
            self.host
                .frame_put(Bytes(bytes.to_vec()))
                .await
                .map_err(|fault| fault.0)
        })
    }

    fn remove_frame(&self, content_ref: &ContentRef) {
        self.host.frame_remove(content_ref.clone());
    }
}

/// Sends the updates of a browser to the host.
pub struct HostUpdates(pub Arc<DesktopHostClient>);

impl BrowserUpdateSink for HostUpdates {
    fn send(&self, update: BrowserUpdate) {
        self.0.browser_update(update);
    }
}

/// [`ControlWire`] over the desktop.
pub struct ControlServer {
    desktop: Arc<dyn DesktopControl>,
    watchers: Arc<AtomicUsize>,
    actions: Arc<Mutex<CancellationToken>>,
}

/// Holds the input monitor while its stream lives.
struct Watching {
    events: UnboundedReceiver<InputEvent>,
    _monitor: Box<dyn Send>,
    watchers: Arc<AtomicUsize>,
    actions: Arc<Mutex<CancellationToken>>,
}

impl Drop for Watching {
    fn drop(&mut self) {
        self.watchers.fetch_sub(1, Ordering::SeqCst);
    }
}

impl ControlServer {
    #[must_use]
    pub fn new(desktop: Arc<dyn DesktopControl>) -> Arc<Self> {
        Arc::new(Self {
            desktop,
            watchers: Arc::default(),
            actions: Arc::default(),
        })
    }

    /// Whether someone watches the keyboard and the mouse.
    #[must_use]
    pub fn watching(&self) -> bool {
        self.watchers.load(Ordering::SeqCst) > 0
    }
}

macro_rules! ask {
    ($self:ident, $desktop:ident => $call:expr) => {
        Box::pin(async move {
            let $desktop = &$self.desktop;
            $call.await.map_err(DesktopFault)
        })
    };
}

macro_rules! act {
    ($self:ident, $desktop:ident => $call:expr) => {
        Box::pin(async move {
            let $desktop = &$self.desktop;
            let cancel = lock(&$self.actions).clone();
            tokio::select! {
                biased;
                () = cancel.cancelled() => Err(DesktopFault("Người dùng đã dừng khẩn cấp (Esc hai lần).".to_string())),
                result = $call => result.map_err(DesktopFault),
            }
        })
    };
}

macro_rules! tell {
    ($self:ident, $desktop:ident => $call:expr) => {
        Box::pin(async move {
            let $desktop = &$self.desktop;
            Ok($call.await)
        })
    };
}

impl ControlWire for ControlServer {
    fn capture(
        &self,
        target: CaptureTarget,
        max_width: u32,
    ) -> BoxFuture<'_, Result<CapturedFrame, DesktopFault>> {
        ask!(self, desktop => desktop.capture(&target, max_width))
    }

    fn cursor(&self) -> BoxFuture<'_, Result<Option<(i32, i32)>, DesktopFault>> {
        tell!(self, desktop => desktop.cursor())
    }

    fn foreground_window(&self) -> BoxFuture<'_, Result<Option<WindowInfo>, DesktopFault>> {
        tell!(self, desktop => desktop.foreground_window())
    }

    fn windows(&self) -> BoxFuture<'_, Result<Vec<WindowInfo>, DesktopFault>> {
        tell!(self, desktop => desktop.windows())
    }

    fn window(&self, window_id: String) -> BoxFuture<'_, Result<WindowInfo, DesktopFault>> {
        ask!(self, desktop => desktop.window(&window_id))
    }

    fn focus_window(&self, window_id: String) -> BoxFuture<'_, Result<(), DesktopFault>> {
        act!(self, desktop => desktop.focus_window(&window_id))
    }

    fn process_path(&self, pid: u32) -> BoxFuture<'_, Result<Option<String>, DesktopFault>> {
        tell!(self, desktop => desktop.process_path(pid))
    }

    fn hosted_pid(&self, hwnd: usize) -> BoxFuture<'_, Result<Option<u32>, DesktopFault>> {
        tell!(self, desktop => desktop.hosted_pid(hwnd))
    }

    fn read_ax(
        &self,
        window_id: String,
        max_elements: usize,
    ) -> BoxFuture<'_, Result<AxSnapshot, DesktopFault>> {
        ask!(self, desktop => desktop.read_ax(&window_id, max_elements))
    }

    fn invoke(
        &self,
        snapshot_id: String,
        index: u32,
    ) -> BoxFuture<'_, Result<String, DesktopFault>> {
        act!(self, desktop => desktop.invoke(&snapshot_id, index))
    }

    fn set_value(
        &self,
        snapshot_id: String,
        index: u32,
        text: String,
    ) -> BoxFuture<'_, Result<String, DesktopFault>> {
        act!(self, desktop => desktop.set_value(&snapshot_id, index, &text))
    }

    fn focus_element(
        &self,
        snapshot_id: String,
        index: u32,
    ) -> BoxFuture<'_, Result<String, DesktopFault>> {
        act!(self, desktop => desktop.focus_element(&snapshot_id, index))
    }

    fn move_to(&self, x: i32, y: i32) -> BoxFuture<'_, Result<(), DesktopFault>> {
        act!(self, desktop => desktop.move_to(x, y))
    }

    fn click(
        &self,
        x: i32,
        y: i32,
        button: MouseButton,
        count: u32,
    ) -> BoxFuture<'_, Result<(), DesktopFault>> {
        act!(self, desktop => desktop.click(x, y, button, count))
    }

    fn drag(
        &self,
        from: (i32, i32),
        to: (i32, i32),
        button: MouseButton,
    ) -> BoxFuture<'_, Result<(), DesktopFault>> {
        act!(self, desktop => desktop.drag(from, to, button))
    }

    fn scroll(&self, x: i32, y: i32, dx: i32, dy: i32) -> BoxFuture<'_, Result<(), DesktopFault>> {
        act!(self, desktop => desktop.scroll(x, y, dx, dy))
    }

    fn type_text(&self, text: String) -> BoxFuture<'_, Result<(), DesktopFault>> {
        act!(self, desktop => desktop.type_text(&text))
    }

    fn press(&self, chord: String) -> BoxFuture<'_, Result<(), DesktopFault>> {
        act!(self, desktop => desktop.press(&chord))
    }

    fn key_down(&self, key: String) -> BoxFuture<'_, Result<(), DesktopFault>> {
        act!(self, desktop => desktop.key_down(&key))
    }

    fn key_up(&self, key: String) -> BoxFuture<'_, Result<(), DesktopFault>> {
        ask!(self, desktop => desktop.key_up(&key))
    }

    fn mouse_down(&self, button: MouseButton) -> BoxFuture<'_, Result<(), DesktopFault>> {
        act!(self, desktop => desktop.mouse_down(button))
    }

    fn mouse_up(&self, button: MouseButton) -> BoxFuture<'_, Result<(), DesktopFault>> {
        ask!(self, desktop => desktop.mouse_up(button))
    }

    fn input(&self) -> BoxStream<'static, Result<Option<InputEvent>, DesktopFault>> {
        let desktop = Arc::clone(&self.desktop);
        let watchers = Arc::clone(&self.watchers);
        let actions = Arc::clone(&self.actions);
        futures_util::stream::once(async move {
            let (send, events) = unbounded_channel();
            match desktop.watch_input(send).await {
                Ok(monitor) => {
                    watchers.fetch_add(1, Ordering::SeqCst);
                    let watching = Watching {
                        events,
                        _monitor: monitor,
                        watchers,
                        actions,
                    };
                    let seen = futures_util::stream::unfold(watching, |mut watching| async move {
                        let event = watching.events.recv().await?;
                        if matches!(event, InputEvent::EmergencyStop) {
                            std::mem::take(&mut *lock(&watching.actions)).cancel();
                        }
                        Some((Ok(Some(event)), watching))
                    });
                    futures_util::stream::iter([Ok(None)]).chain(seen).boxed()
                }
                Err(error) => futures_util::stream::iter([Err(DesktopFault(error))]).boxed(),
            }
        })
        .flatten()
        .boxed()
    }
}
