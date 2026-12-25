//! Host-wide Edge browser manager: lazy launch, one Edge per host, one tab
//! per session, idle shutdown, download gating, and takeover/resume/stop
//! lifecycle (DES-G4-052, DES-G4-056, SEC-G4-002..004).

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chromiumoxide::Browser as CdpBrowser;
use chromiumoxide::cdp::IntoEventKind;
use chromiumoxide::cdp::browser_protocol::browser::{
    EventDownloadProgress, EventDownloadWillBegin, SetDownloadBehaviorBehavior,
    SetDownloadBehaviorParams,
};
use chromiumoxide::page::Page;
use futures_util::StreamExt;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use windagent_desktop_api::BrowserStatusResult;
use windagent_desktop_api::BrowserTargetFacts;
use windagent_desktop_api::{BrowserRunInfo, BrowserRunState, BrowserUpdate};
use windagent_platform::job::Job;
use windagent_types::{ContentRef, SessionId};

use crate::actions::{self, ACTION_TIMEOUT};
use crate::activity::{self, Activity, ReadyInfo};
use crate::error::BrowserError;
use crate::process::{
    LaunchOptions, SpawnedBrowser, resolve_plain_profile_dir, spawn_edge_cdp, spawn_open_profile,
};
use crate::screencast::{
    FrameRing, FrameStore, NoopFrameStore, ScreencastHandle, ScreencastRun, remove_unreferenced,
    start_screencast,
};
pub use windagent_desktop_api::{
    ActionPageResult, BrowserSearchItem, CompletedDownload, DownloadRecord, DownloadRetrigger,
    RunWaitOutcome, ScreenshotResult, ScrollInfo, SettleReport, SnapshotResult, TabCommand,
    TabSummary, TabsResult,
};

use crate::snapshot::{self, Snapshot};
use crate::update::{BrowserUpdateSink, NoopBrowserUpdateSink};

pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Debug, Default)]
pub struct DownloadTracker {
    next_seq: AtomicU64,
    events: Mutex<Vec<DownloadRecord>>,
}

impl DownloadTracker {
    pub fn mark(&self) -> u64 {
        self.next_seq.load(Ordering::SeqCst)
    }

    fn record_begin(&self, guid: String, url: String, suggested_filename: String) {
        let seq = self.next_seq.fetch_add(1, Ordering::SeqCst) + 1;
        if let Ok(mut guard) = self.events.lock() {
            guard.push(DownloadRecord {
                seq,
                guid,
                url,
                suggested_filename,
                state: "inProgress".to_string(),
                received_bytes: 0.0,
                total_bytes: 0.0,
            });
            if guard.len() > 256 {
                let overflow = guard.len() - 256;
                guard.drain(..overflow);
            }
        }
    }

    fn record_progress(&self, guid: &str, state: &str, received_bytes: f64, total_bytes: f64) {
        if let Ok(mut guard) = self.events.lock() {
            if let Some(existing) = guard.iter_mut().rev().find(|item| item.guid == guid) {
                existing.state = state.to_string();
                existing.received_bytes = received_bytes;
                existing.total_bytes = total_bytes;
            } else {
                let seq = self.next_seq.fetch_add(1, Ordering::SeqCst) + 1;
                guard.push(DownloadRecord {
                    seq,
                    guid: guid.to_string(),
                    url: String::new(),
                    suggested_filename: String::new(),
                    state: state.to_string(),
                    received_bytes,
                    total_bytes,
                });
            }
        }
    }

    #[must_use]
    pub fn begun_since(&self, mark: u64) -> Vec<DownloadRecord> {
        self.events
            .lock()
            .map(|guard| {
                guard
                    .iter()
                    .filter(|item| item.seq > mark && !item.url.is_empty())
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    #[must_use]
    pub fn get_guid(&self, guid: &str) -> Option<DownloadRecord> {
        self.events
            .lock()
            .ok()
            .and_then(|guard| guard.iter().rev().find(|item| item.guid == guid).cloned())
    }
}

struct BrowserProcess {
    job: Option<Job>,
    process: windagent_platform::job::SpawnedProcess,
    browser: Arc<tokio::sync::Mutex<CdpBrowser>>,
    handler_task: JoinHandle<()>,
    download_listeners: Vec<JoinHandle<()>>,
    downloads: Arc<DownloadTracker>,
    last_activity: Instant,
    launch_ms: u128,
}

impl Drop for BrowserProcess {
    fn drop(&mut self) {
        self.handler_task.abort();
        for listener in self.download_listeners.drain(..) {
            listener.abort();
        }
        let _ = self.job.take();
    }
}

pub struct TabEntry {
    pub page: Page,
    pub activity: Arc<Activity>,
    listeners: Vec<JoinHandle<()>>,
    pub last_snapshot: Option<Snapshot>,
    pub snapshot_epoch: u64,
}

impl Drop for TabEntry {
    fn drop(&mut self) {
        for listener in self.listeners.drain(..) {
            listener.abort();
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct RunMeta {
    pub(crate) run_id: String,
    pub(crate) session_id: SessionId,
    pub(crate) state: BrowserRunState,
    pub(crate) url: Option<String>,
    pub(crate) title: Option<String>,
    pub(crate) step_counter: u64,
}

struct RunTabState {
    tabs: Vec<TabEntry>,
    active_tab: usize,
}

pub(crate) struct RunHandle {
    pub(crate) meta: Mutex<RunMeta>,
    pub(crate) state_notify: tokio::sync::Notify,
    pub(crate) run_cancel: CancellationToken,
    pub(crate) frames: Mutex<FrameRing>,
    screencast: tokio::sync::Mutex<Option<ScreencastHandle>>,
    op_lock: tokio::sync::Mutex<()>,
    tabs: tokio::sync::Mutex<RunTabState>,
}

impl RunHandle {
    fn info(&self) -> BrowserRunInfo {
        let meta = self
            .meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        BrowserRunInfo {
            run_id: meta.run_id.clone(),
            session_id: meta.session_id.clone(),
            url: meta.url.clone(),
            state: meta.state,
        }
    }

    pub(crate) fn state(&self) -> BrowserRunState {
        self.meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .state
    }
}

impl ScreencastRun for RunHandle {
    fn cancel_token(&self) -> &CancellationToken {
        &self.run_cancel
    }

    fn state(&self) -> BrowserRunState {
        RunHandle::state(self)
    }

    fn record_frame(&self, content_ref: ContentRef, now: Instant) -> Vec<ContentRef> {
        self.frames
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .record(content_ref, now)
    }

    fn contains_frame(&self, content_ref: &ContentRef) -> bool {
        self.frames
            .lock()
            .map(|ring| ring.contains(content_ref))
            .unwrap_or(false)
    }

    fn frame_update(&self, content_ref: ContentRef) -> Option<BrowserUpdate> {
        let meta = self
            .meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if matches!(
            meta.state,
            BrowserRunState::Paused | BrowserRunState::Closed
        ) {
            return None;
        }
        Some(BrowserUpdate {
            session_id: meta.session_id.clone(),
            run_id: meta.run_id.clone(),
            url: meta
                .url
                .clone()
                .unwrap_or_else(|| "about:blank".to_string()),
            title: meta.title.clone(),
            frame: Some(content_ref),
            state: meta.state,
        })
    }
}

#[derive(Default)]
struct ManagerState {
    runtime: Option<BrowserProcess>,
    runs: HashMap<String, Arc<RunHandle>>,
    session_runs: HashMap<SessionId, String>,
}

pub struct BrowserManager {
    options: LaunchOptions,
    idle_timeout: Duration,
    state: tokio::sync::Mutex<ManagerState>,
    sink: Arc<Mutex<Arc<dyn BrowserUpdateSink>>>,
    frame_store: Arc<Mutex<Arc<dyn FrameStore>>>,
    frame_store_enabled: AtomicBool,
    runs_snapshot: Arc<Mutex<Vec<Arc<dyn ScreencastRun>>>>,
    idle_watcher_started: AtomicBool,
    shutting_down: AtomicBool,
    research_tabs: Arc<AtomicUsize>,
    /// The window opened for a manual login, while it may be open.
    profile_window: Mutex<Option<std::process::Child>>,
}

impl BrowserManager {
    #[must_use]
    pub fn new(options: LaunchOptions) -> Arc<Self> {
        Arc::new(Self {
            options,
            idle_timeout: DEFAULT_IDLE_TIMEOUT,
            state: tokio::sync::Mutex::new(ManagerState::default()),
            sink: Arc::new(Mutex::new(Arc::new(NoopBrowserUpdateSink))),
            frame_store: Arc::new(Mutex::new(Arc::new(NoopFrameStore))),
            frame_store_enabled: AtomicBool::new(false),
            runs_snapshot: Arc::new(Mutex::new(Vec::new())),
            idle_watcher_started: AtomicBool::new(false),
            shutting_down: AtomicBool::new(false),
            research_tabs: Arc::new(AtomicUsize::new(0)),
            profile_window: Mutex::default(),
        })
    }

    #[must_use]
    pub fn with_idle_timeout(options: LaunchOptions, idle_timeout: Duration) -> Arc<Self> {
        Arc::new(Self {
            options,
            idle_timeout,
            state: tokio::sync::Mutex::new(ManagerState::default()),
            sink: Arc::new(Mutex::new(Arc::new(NoopBrowserUpdateSink))),
            frame_store: Arc::new(Mutex::new(Arc::new(NoopFrameStore))),
            frame_store_enabled: AtomicBool::new(false),
            runs_snapshot: Arc::new(Mutex::new(Vec::new())),
            idle_watcher_started: AtomicBool::new(false),
            shutting_down: AtomicBool::new(false),
            research_tabs: Arc::new(AtomicUsize::new(0)),
            profile_window: Mutex::default(),
        })
    }

    pub fn set_sink(&self, sink: Arc<dyn BrowserUpdateSink>) {
        if let Ok(mut slot) = self.sink.lock() {
            *slot = sink;
        }
    }

    pub fn set_frame_store(&self, store: Arc<dyn FrameStore>) {
        if let Ok(mut slot) = self.frame_store.lock() {
            *slot = store;
        }
        self.frame_store_enabled.store(true, Ordering::SeqCst);
    }

    fn track_run_snapshot(&self, run: &Arc<RunHandle>) {
        if let Ok(mut guard) = self.runs_snapshot.lock() {
            guard.retain(|existing| existing.state() != BrowserRunState::Closed);
            let handle: Arc<RunHandle> = Arc::clone(run);
            let run: Arc<dyn ScreencastRun> = handle;
            guard.push(run);
        }
    }

    async fn stop_screencast(&self, run: &Arc<RunHandle>) {
        let handle = run.screencast.lock().await.take();
        if let Some(handle) = handle {
            handle.stop().await;
        }
    }

    async fn start_screencast_if_enabled(&self, run: &Arc<RunHandle>) {
        if !self.frame_store_enabled.load(Ordering::SeqCst) {
            return;
        }
        if matches!(
            run.state(),
            BrowserRunState::Paused | BrowserRunState::Closed
        ) {
            return;
        }
        let page = {
            let tab_state = run.tabs.lock().await;
            tab_state
                .tabs
                .get(tab_state.active_tab)
                .map(|tab| tab.page.clone())
        };
        let Some(page) = page else {
            return;
        };
        let old = run.screencast.lock().await.take();
        if let Some(old) = old {
            old.stop().await;
        }
        let handle: Arc<RunHandle> = Arc::clone(run);
        let run_view: Arc<dyn ScreencastRun> = handle;
        if let Some(handle) = start_screencast(
            page,
            run_view,
            Arc::clone(&self.sink),
            Arc::clone(&self.frame_store),
            Arc::clone(&self.runs_snapshot),
        )
        .await
        {
            *run.screencast.lock().await = Some(handle);
        }
    }

    fn emit_update(&self, run: &RunHandle) {
        let Ok(sink) = self.sink.lock() else { return };
        let meta = run
            .meta
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let update = BrowserUpdate {
            session_id: meta.session_id,
            run_id: meta.run_id,
            url: meta.url.unwrap_or_else(|| "about:blank".to_string()),
            title: meta.title,
            frame: None,
            state: meta.state,
        };
        sink.send(update);
    }

    fn start_idle_watcher(self: &Arc<Self>) {
        if self
            .idle_watcher_started
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let manager = Arc::clone(self);
        let tick = (manager.idle_timeout / 4)
            .max(Duration::from_millis(50))
            .min(Duration::from_secs(15));
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(tick).await;
                if manager.shutting_down.load(Ordering::SeqCst) {
                    break;
                }
                let (to_close, runs) = {
                    let mut state = manager.state.lock().await;
                    let runs: Vec<Arc<RunHandle>> = state.runs.values().cloned().collect();
                    let has_active_run = runs
                        .iter()
                        .any(|run| run.state() != BrowserRunState::Closed);
                    let expired = state.runtime.as_ref().is_some_and(|rt| {
                        !rt.process.is_running()
                            || (!has_active_run
                                && manager.research_tabs.load(Ordering::SeqCst) == 0
                                && rt.last_activity.elapsed() >= manager.idle_timeout)
                    });
                    let to_close = if expired { state.runtime.take() } else { None };
                    (to_close, runs)
                };
                if manager.frame_store_enabled.load(Ordering::SeqCst) {
                    let now = Instant::now();
                    let mut expired_refs = Vec::new();
                    for run in runs {
                        if let Ok(mut ring) = run.frames.lock() {
                            expired_refs.extend(ring.prune_expired(now));
                        }
                    }
                    if !expired_refs.is_empty()
                        && let Ok(store) = manager.frame_store.lock().map(|g| Arc::clone(&*g))
                    {
                        remove_unreferenced(&store, &manager.runs_snapshot, expired_refs);
                    }
                }
                if let Some(rt) = to_close {
                    close_browser_process(rt).await;
                }
            }
        });
    }

    pub async fn status(&self) -> BrowserStatusResult {
        let edge_path = match &self.options.edge_path {
            Some(path) if path.is_file() => Some(path.clone()),
            Some(_) => None,
            None => windagent_platform::edge::find_edge(),
        };
        let profile_dir = resolve_plain_profile_dir(&self.options.profile_dir)
            .unwrap_or_else(|_| self.options.profile_dir.clone());
        let profile_exists = profile_dir.exists();

        let state = self.state.lock().await;
        let running = state
            .runtime
            .as_ref()
            .is_some_and(|rt| rt.process.is_running());
        let mut runs: Vec<BrowserRunInfo> = state.runs.values().map(|run| run.info()).collect();
        runs.sort_by(|a, b| a.run_id.cmp(&b.run_id));
        BrowserStatusResult {
            installed: edge_path.is_some(),
            edge_path: edge_path.map(|path| path.to_string_lossy().into_owned()),
            profile_exists,
            running,
            runs,
        }
    }

    pub async fn open_profile(&self) -> Result<(), BrowserError> {
        let state = self.state.lock().await;
        if state
            .runtime
            .as_ref()
            .is_some_and(|rt| rt.process.is_running())
        {
            return Err(BrowserError::ProfileBusy(
                "Trình duyệt điều khiển đang chạy trên profile WindAgent; hãy dừng các phiên trình duyệt trước khi mở profile thủ công."
                    .to_string(),
            ));
        }
        let window =
            spawn_open_profile(&self.options.profile_dir, self.options.edge_path.as_deref())?;
        *self
            .profile_window
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(window);
        Ok(())
    }

    /// Whether a browser this manager started may still be open. One whose
    /// state is being changed right now counts.
    #[must_use]
    pub fn is_open(&self) -> bool {
        let manual = self
            .profile_window
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_mut()
            .is_some_and(|window| matches!(window.try_wait(), Ok(None)));
        manual
            || self.state.try_lock().map_or(true, |state| {
                state
                    .runtime
                    .as_ref()
                    .is_some_and(|rt| rt.process.is_running())
            })
    }

    pub async fn takeover(&self, run_id: &str) -> Result<(), BrowserError> {
        let (run, pid) = {
            let state = self.state.lock().await;
            let run = state
                .runs
                .get(run_id)
                .cloned()
                .ok_or_else(|| BrowserError::RunNotFound(run_id.to_string()))?;
            if run.state() == BrowserRunState::Closed {
                return Err(BrowserError::RunStopped(run_id.to_string()));
            }
            let pid = state.runtime.as_ref().map(|rt| rt.process.pid).unwrap_or(0);
            (run, pid)
        };
        if !self.options.headless && pid != 0 {
            let _ = windagent_platform::edge::bring_pid_to_front(pid);
        }
        {
            let mut meta = run
                .meta
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            meta.state = BrowserRunState::Paused;
        }
        self.stop_screencast(&run).await;
        self.emit_update(&run);
        Ok(())
    }

    pub async fn resume(&self, run_id: &str) -> Result<(), BrowserError> {
        let run = {
            let state = self.state.lock().await;
            state
                .runs
                .get(run_id)
                .cloned()
                .ok_or_else(|| BrowserError::RunNotFound(run_id.to_string()))?
        };
        if run.state() == BrowserRunState::Closed {
            return Err(BrowserError::RunStopped(run_id.to_string()));
        }
        {
            let mut meta = run
                .meta
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            meta.state = BrowserRunState::Running;
        }
        run.state_notify.notify_waiters();
        self.emit_update(&run);
        self.start_screencast_if_enabled(&run).await;
        Ok(())
    }

    pub async fn stop(&self, run_id: &str) -> Result<(), BrowserError> {
        let run = {
            let state = self.state.lock().await;
            state
                .runs
                .get(run_id)
                .cloned()
                .ok_or_else(|| BrowserError::RunNotFound(run_id.to_string()))?
        };
        {
            let mut meta = run
                .meta
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            meta.state = BrowserRunState::Closed;
        }
        run.run_cancel.cancel();
        run.state_notify.notify_waiters();
        self.stop_screencast(&run).await;
        self.emit_update(&run);

        let tabs = {
            let mut tab_state = run.tabs.lock().await;
            std::mem::take(&mut tab_state.tabs)
        };
        for tab in tabs {
            let page = tab.page.clone();
            let _ = tokio::time::timeout(Duration::from_secs(2), page.close()).await;
        }
        Ok(())
    }

    /// Removes the run owned by `session_id` and its session mapping so
    /// `status` no longer lists it. Used only by the ephemeral browser
    /// search backend after the run has been stopped.
    pub async fn discard_session(&self, session_id: &SessionId) {
        let mut state = self.state.lock().await;
        if let Some(run_id) = state.session_runs.remove(session_id) {
            state.runs.remove(&run_id);
        }
    }

    /// Stops any active browser run owned by `session_id` (e.g. when a session closes).
    pub async fn stop_session(&self, session_id: &SessionId) {
        let run_id = {
            let state = self.state.lock().await;
            state.session_runs.get(session_id).cloned()
        };
        if let Some(run_id) = run_id {
            let _ = self.stop(&run_id).await;
        }
    }

    pub async fn set_waiting_owner(&self, session_id: &SessionId, waiting: bool) {
        let run = {
            let state = self.state.lock().await;
            state
                .session_runs
                .get(session_id)
                .and_then(|run_id| state.runs.get(run_id).cloned())
        };
        if let Some(run) = run {
            let changed = {
                let mut meta = run
                    .meta
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if meta.state == BrowserRunState::Closed {
                    false
                } else if waiting {
                    if meta.state == BrowserRunState::Running {
                        meta.state = BrowserRunState::WaitingOwner;
                        true
                    } else {
                        false
                    }
                } else if meta.state == BrowserRunState::WaitingOwner {
                    meta.state = BrowserRunState::Running;
                    true
                } else {
                    false
                }
            };
            if changed {
                self.emit_update(&run);
            }
        }
    }

    /// Waits if the session's run is currently paused due to `browser/takeover`,
    /// returning whether a pause occurred before resuming.
    pub async fn wait_if_paused_for_session(
        &self,
        session_id: &SessionId,
        cancel: &CancellationToken,
    ) -> Result<RunWaitOutcome, BrowserError> {
        let run = {
            let state = self.state.lock().await;
            state
                .session_runs
                .get(session_id)
                .and_then(|run_id| state.runs.get(run_id).cloned())
        };
        let Some(run) = run else {
            return Ok(RunWaitOutcome::Active);
        };
        if run.state() == BrowserRunState::Paused {
            self.wait_if_paused(&run, cancel).await?;
            return Ok(RunWaitOutcome::ResumedAfterPause);
        }
        self.wait_if_paused(&run, cancel).await?;
        Ok(RunWaitOutcome::Active)
    }

    pub async fn run_cancel_token(&self, session_id: &SessionId) -> Option<CancellationToken> {
        let state = self.state.lock().await;
        state
            .session_runs
            .get(session_id)
            .and_then(|run_id| state.runs.get(run_id))
            .map(|run| run.run_cancel.clone())
    }

    pub async fn current_run_info(&self, session_id: &SessionId) -> Option<BrowserRunInfo> {
        let state = self.state.lock().await;
        state
            .session_runs
            .get(session_id)
            .and_then(|run_id| state.runs.get(run_id))
            .map(|run| run.info())
    }

    pub async fn next_step(&self, session_id: &SessionId) -> (String, u64) {
        let state = self.state.lock().await;
        if let Some(run_id) = state.session_runs.get(session_id)
            && let Some(run) = state.runs.get(run_id)
        {
            let mut meta = run
                .meta
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            meta.step_counter += 1;
            return (meta.run_id.clone(), meta.step_counter);
        }
        ("browser-none".to_string(), 1)
    }

    pub async fn shutdown(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        let (runtime, runs) = {
            let mut state = self.state.lock().await;
            let runs: Vec<Arc<RunHandle>> = state.runs.values().cloned().collect();
            (state.runtime.take(), runs)
        };
        for run in runs {
            {
                let mut meta = run
                    .meta
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                meta.state = BrowserRunState::Closed;
            }
            run.run_cancel.cancel();
            run.state_notify.notify_waiters();
            self.stop_screencast(&run).await;
        }
        if let Some(rt) = runtime {
            close_browser_process(rt).await;
        }
    }

    /// Returns Job Object and process PID telemetry for tests.
    pub async fn process_pid(&self) -> Option<u32> {
        let state = self.state.lock().await;
        state
            .runtime
            .as_ref()
            .filter(|rt| rt.process.is_running())
            .map(|rt| rt.process.pid)
    }

    /// Returns whether all live descendants of the Edge root are members of the
    /// Job Object (used by integration tests).
    pub async fn job_containment_check(&self) -> Result<(u32, usize, usize), BrowserError> {
        let state = self.state.lock().await;
        let rt = state
            .runtime
            .as_ref()
            .ok_or_else(|| BrowserError::Cdp("Trình duyệt chưa chạy.".into()))?;
        let job = rt
            .job
            .as_ref()
            .ok_or_else(|| BrowserError::Platform("Job Object không tồn tại.".into()))?;
        let root_pid = rt.process.pid;
        let descendants =
            windagent_platform::job::descendant_pids(root_pid).map_err(crate::error::platform)?;
        let mut total_alive = usize::from(windagent_platform::job::is_process_alive(root_pid));
        let mut in_job = usize::from(job.is_member(root_pid).unwrap_or(false));
        for pid in descendants {
            if windagent_platform::job::is_process_alive(pid) {
                total_alive += 1;
                if job.is_member(pid).unwrap_or(false) {
                    in_job += 1;
                }
            }
        }
        Ok((root_pid, in_job, total_alive))
    }

    /// Forces closing the Job Object directly (for Job kill integration tests).
    pub async fn force_kill_job_for_test(&self) -> Result<Vec<u32>, BrowserError> {
        let (root_pid, job, rt) = {
            let mut state = self.state.lock().await;
            let mut rt = state
                .runtime
                .take()
                .ok_or_else(|| BrowserError::Cdp("Trình duyệt chưa chạy.".into()))?;
            let root_pid = rt.process.pid;
            let job = rt.job.take();
            (root_pid, job, rt)
        };
        let mut tracked = vec![root_pid];
        if let Ok(descendants) = windagent_platform::job::descendant_pids(root_pid) {
            tracked.extend(descendants);
        }
        drop(job);
        let _ = rt.process.wait_timeout(3_000);
        drop(rt);
        Ok(tracked)
    }

    pub async fn launch_ms(&self) -> Option<u128> {
        let state = self.state.lock().await;
        state.runtime.as_ref().map(|rt| rt.launch_ms)
    }

    pub(crate) fn research_tab_counter(&self) -> Arc<AtomicUsize> {
        Arc::clone(&self.research_tabs)
    }

    /// Launches Edge if needed, without creating a run or a session tab.
    pub(crate) async fn runtime_browser(
        self: &Arc<Self>,
    ) -> Result<Arc<tokio::sync::Mutex<CdpBrowser>>, BrowserError> {
        self.start_idle_watcher();
        let mut state = self.state.lock().await;
        if state
            .runtime
            .as_ref()
            .is_some_and(|rt| !rt.process.is_running())
        {
            drop(state.runtime.take());
        }
        if state.runtime.is_none() {
            let spawned = spawn_edge_cdp(&self.options).await?;
            state.runtime = Some(init_browser_process(spawned).await?);
        }
        let rt = state.runtime.as_mut().expect("runtime initialized");
        rt.last_activity = Instant::now();
        Ok(Arc::clone(&rt.browser))
    }

    async fn ensure_browser_and_run(
        self: &Arc<Self>,
        session_id: &SessionId,
        cancel: &CancellationToken,
    ) -> Result<
        (
            Arc<RunHandle>,
            Arc<DownloadTracker>,
            Arc<tokio::sync::Mutex<CdpBrowser>>,
        ),
        BrowserError,
    > {
        self.start_idle_watcher();

        // Check existing run first without launching if already active.
        {
            let mut state = tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(BrowserError::Cancelled),
                state = self.state.lock() => state,
            };
            let alive = state
                .runtime
                .as_ref()
                .is_some_and(|rt| rt.process.is_running());
            if !alive {
                if let Some(dead) = state.runtime.take() {
                    drop(dead);
                }
                for run in state.runs.values() {
                    let mut meta = run
                        .meta
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if meta.state != BrowserRunState::Closed {
                        meta.state = BrowserRunState::Closed;
                        run.run_cancel.cancel();
                        run.state_notify.notify_waiters();
                    }
                }
            }

            if let Some(rt) = state.runtime.as_mut() {
                rt.last_activity = Instant::now();
                let downloads = Arc::clone(&rt.downloads);
                let browser = Arc::clone(&rt.browser);
                if let Some(run_id) = state.session_runs.get(session_id).cloned()
                    && let Some(run) = state.runs.get(&run_id).cloned()
                    && run.state() != BrowserRunState::Closed
                {
                    return Ok((run, downloads, browser));
                }
                // Create a new run + initial tab on the existing browser.
                let tab = {
                    let guard = browser.lock().await;
                    create_tab(&guard).await?
                };
                let run_id = format!("run-{}", uuid::Uuid::new_v4());
                let run = Arc::new(RunHandle {
                    meta: Mutex::new(RunMeta {
                        run_id: run_id.clone(),
                        session_id: session_id.clone(),
                        state: BrowserRunState::Running,
                        url: Some("about:blank".to_string()),
                        title: None,
                        step_counter: 0,
                    }),
                    state_notify: tokio::sync::Notify::new(),
                    run_cancel: CancellationToken::new(),
                    frames: Mutex::new(FrameRing::default()),
                    screencast: tokio::sync::Mutex::new(None),
                    op_lock: tokio::sync::Mutex::new(()),
                    tabs: tokio::sync::Mutex::new(RunTabState {
                        tabs: vec![tab],
                        active_tab: 0,
                    }),
                });
                state.runs.insert(run_id.clone(), Arc::clone(&run));
                state.session_runs.insert(session_id.clone(), run_id);
                self.track_run_snapshot(&run);
                self.emit_update(&run);
                drop(state);
                self.start_screencast_if_enabled(&run).await;
                return Ok((run, downloads, browser));
            }
        }

        // Launch Edge lazily.
        let mut state = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(BrowserError::Cancelled),
            state = self.state.lock() => state,
        };
        if state.runtime.is_none() {
            let spawned = tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(BrowserError::Cancelled),
                spawned = spawn_edge_cdp(&self.options) => spawned?,
            };
            let rt = init_browser_process(spawned).await?;
            state.runtime = Some(rt);
        }
        let rt = state.runtime.as_mut().expect("runtime initialized");
        rt.last_activity = Instant::now();
        let downloads = Arc::clone(&rt.downloads);
        let browser = Arc::clone(&rt.browser);
        let tab = {
            let guard = browser.lock().await;
            create_tab(&guard).await?
        };
        let run_id = format!("run-{}", uuid::Uuid::new_v4());
        let run = Arc::new(RunHandle {
            meta: Mutex::new(RunMeta {
                run_id: run_id.clone(),
                session_id: session_id.clone(),
                state: BrowserRunState::Running,
                url: Some("about:blank".to_string()),
                title: None,
                step_counter: 0,
            }),
            state_notify: tokio::sync::Notify::new(),
            run_cancel: CancellationToken::new(),
            frames: Mutex::new(FrameRing::default()),
            screencast: tokio::sync::Mutex::new(None),
            op_lock: tokio::sync::Mutex::new(()),
            tabs: tokio::sync::Mutex::new(RunTabState {
                tabs: vec![tab],
                active_tab: 0,
            }),
        });
        state.runs.insert(run_id.clone(), Arc::clone(&run));
        state.session_runs.insert(session_id.clone(), run_id);
        self.track_run_snapshot(&run);
        self.emit_update(&run);
        drop(state);
        self.start_screencast_if_enabled(&run).await;
        Ok((run, downloads, browser))
    }

    async fn wait_if_paused(
        &self,
        run: &RunHandle,
        cancel: &CancellationToken,
    ) -> Result<(), BrowserError> {
        loop {
            match run.state() {
                BrowserRunState::Running | BrowserRunState::WaitingOwner => return Ok(()),
                BrowserRunState::Closed => {
                    return Err(BrowserError::RunStopped(run.info().run_id));
                }
                BrowserRunState::Paused => {
                    tokio::select! {
                        () = run.state_notify.notified() => {}
                        () = cancel.cancelled() => return Err(BrowserError::Cancelled),
                        () = run.run_cancel.cancelled() => {
                            return Err(BrowserError::RunStopped(run.info().run_id));
                        }
                    }
                }
            }
        }
    }

    async fn touch_activity(&self, run: &RunHandle, url: &str, title: &str) {
        {
            let mut meta = run
                .meta
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            meta.url = Some(url.to_string());
            meta.title = (!title.trim().is_empty()).then(|| title.to_string());
        }
        if let Ok(mut state) = self.state.try_lock()
            && let Some(rt) = state.runtime.as_mut()
        {
            rt.last_activity = Instant::now();
        }
        self.emit_update(run);
    }

    pub async fn open_url(
        self: &Arc<Self>,
        session_id: &SessionId,
        url: &str,
        cancel: &CancellationToken,
    ) -> Result<ActionPageResult, BrowserError> {
        let (run, downloads, _) = self.ensure_browser_and_run(session_id, cancel).await?;
        self.wait_if_paused(&run, cancel).await?;
        let _op = run.op_lock.lock().await;
        let (combined_cancel, _cancel_scope) = combine_cancel(cancel, &run.run_cancel);

        let mark = downloads.mark();
        let (ready, settle) = {
            let mut tab_state = run.tabs.lock().await;
            let active_idx = tab_state.active_tab;
            let tab = tab_state
                .tabs
                .get_mut(active_idx)
                .ok_or_else(|| BrowserError::InvalidTab("Không có tab đang hoạt động.".into()))?;
            tab.last_snapshot = None;
            run_with_timeout(
                actions::navigate_and_settle(&tab.page, &tab.activity, url, &combined_cancel),
                &combined_cancel,
            )
            .await?
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        let seen_downloads = downloads.begun_since(mark);
        self.touch_activity(&run, &ready.url, &ready.title).await;
        Ok(ActionPageResult {
            run_id: run.info().run_id,
            url: ready.url,
            title: ready.title,
            settle,
            downloads: seen_downloads,
            scroll: None,
            selected: None,
        })
    }

    pub async fn snapshot(
        self: &Arc<Self>,
        session_id: &SessionId,
        max_chars: Option<usize>,
        cancel: &CancellationToken,
    ) -> Result<SnapshotResult, BrowserError> {
        let (run, _, _) = self.ensure_browser_and_run(session_id, cancel).await?;
        self.wait_if_paused(&run, cancel).await?;
        let _op = run.op_lock.lock().await;
        let (combined_cancel, _cancel_scope) = combine_cancel(cancel, &run.run_cancel);

        let (snap, info) = {
            let mut tab_state = run.tabs.lock().await;
            let active_idx = tab_state.active_tab;
            let tab = tab_state
                .tabs
                .get_mut(active_idx)
                .ok_or_else(|| BrowserError::InvalidTab("Không có tab đang hoạt động.".into()))?;
            let epoch = tab.activity.epoch();
            let snap = run_with_timeout(
                snapshot::take_snapshot(&tab.page, max_chars),
                &combined_cancel,
            )
            .await?;
            let info = activity::page_info(&tab.page).await;
            tab.last_snapshot = Some(snap.clone());
            tab.snapshot_epoch = epoch;
            (snap, info)
        };
        self.touch_activity(&run, &info.url, &info.title).await;
        Ok(SnapshotResult {
            run_id: run.info().run_id,
            url: info.url,
            title: info.title,
            snapshot: snap,
        })
    }

    pub async fn extract_search_results(
        self: &Arc<Self>,
        session_id: &SessionId,
        max_results: usize,
        cancel: &CancellationToken,
    ) -> Result<Vec<BrowserSearchItem>, BrowserError> {
        let (run, _, _) = self.ensure_browser_and_run(session_id, cancel).await?;
        self.wait_if_paused(&run, cancel).await?;
        let _op = run.op_lock.lock().await;
        let (combined_cancel, _cancel_scope) = combine_cancel(cancel, &run.run_cancel);

        let limit = max_results.clamp(1, 20);
        let expr = format!(
            r#"(() => {{
  const limit = {limit};
  const out = [];
  const seen = new Set();
  function clean(s) {{ return (s || "").replace(/\s+/g, " ").trim(); }}
  function unwrapDdg(href) {{
    try {{
      const u = new URL(href, location.href);
      if ((u.hostname === "duckduckgo.com" || u.hostname.endsWith(".duckduckgo.com")) && u.pathname.startsWith("/l/")) {{
        const uddg = u.searchParams.get("uddg");
        if (uddg) return uddg;
      }}
      return u.toString();
    }} catch {{
      return href;
    }}
  }}
  function push(title, href, snippet) {{
    if (out.length >= limit) return;
    const url = unwrapDdg(href);
    if (!url || !/^https?:\/\//i.test(url)) return;
    const t = clean(title) || url;
    if (seen.has(url)) return;
    seen.add(url);
    out.push({{ title: t, url, snippet: clean(snippet) }});
  }}
  for (const el of document.querySelectorAll(".result, .web-result, li.b_algo, div.g")) {{
    const link = el.querySelector("a.result__a, h2 a, h3 a, a[href]");
    if (!link) continue;
    const href = link.getAttribute("href") || link.href || "";
    const snEl = el.querySelector(".result__snippet, .b_caption p, .VwiC3b, p");
    push(link.innerText || link.textContent || "", href, snEl ? (snEl.innerText || snEl.textContent || "") : "");
  }}
  if (out.length === 0) {{
    for (const link of document.querySelectorAll("main a[href], article a[href], a[href]")) {{
      const href = link.getAttribute("href") || link.href || "";
      const text = clean(link.innerText || link.textContent || "");
      if (text.length < 4) continue;
      const parent = link.closest("li, article, section, div");
      const snippet = parent ? clean(parent.innerText || parent.textContent || "").replace(text, "") : "";
      push(text, href, snippet);
    }}
  }}
  return out;
}})()"#
        );

        let items = {
            let tab_state = run.tabs.lock().await;
            let active_idx = tab_state.active_tab;
            let tab = tab_state
                .tabs
                .get(active_idx)
                .ok_or_else(|| BrowserError::InvalidTab("Không có tab đang hoạt động.".into()))?;
            let eval = run_with_timeout(
                async {
                    tab.page
                        .evaluate_expression(expr)
                        .await
                        .map_err(|error| BrowserError::Cdp(format!("search extract: {error}")))
                },
                &combined_cancel,
            )
            .await?;
            let raw = eval
                .into_value::<serde_json::Value>()
                .unwrap_or(serde_json::Value::Array(Vec::new()));
            let mut items = Vec::new();
            if let Some(arr) = raw.as_array() {
                for entry in arr {
                    let Some(url) = entry.get("url").and_then(serde_json::Value::as_str) else {
                        continue;
                    };
                    let title = entry
                        .get("title")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or(url);
                    let snippet = entry
                        .get("snippet")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("");
                    items.push(BrowserSearchItem {
                        title: title.to_string(),
                        url: url.to_string(),
                        snippet: snippet.to_string(),
                    });
                }
            }
            items
        };
        Ok(items)
    }

    pub async fn classify_ref(
        self: &Arc<Self>,
        session_id: &SessionId,
        element_ref: &str,
        cancel: &CancellationToken,
    ) -> Result<(i64, BrowserTargetFacts), BrowserError> {
        let (run, _, _) = self.ensure_browser_and_run(session_id, cancel).await?;
        self.wait_if_paused(&run, cancel).await?;
        let _op = run.op_lock.lock().await;
        let (combined_cancel, _cancel_scope) = combine_cancel(cancel, &run.run_cancel);

        let tab_state = run.tabs.lock().await;
        let tab = tab_state
            .tabs
            .get(tab_state.active_tab)
            .ok_or_else(|| BrowserError::InvalidTab("Không có tab đang hoạt động.".into()))?;
        let backend = resolve_tab_ref(tab, element_ref)?;
        let facts = run_with_timeout(
            actions::classify_backend_node(&tab.page, element_ref, backend),
            &combined_cancel,
        )
        .await?;
        Ok((backend, facts))
    }

    pub async fn classify_active(
        self: &Arc<Self>,
        session_id: &SessionId,
        cancel: &CancellationToken,
    ) -> Result<BrowserTargetFacts, BrowserError> {
        let (run, _, _) = self.ensure_browser_and_run(session_id, cancel).await?;
        self.wait_if_paused(&run, cancel).await?;
        let _op = run.op_lock.lock().await;
        let (combined_cancel, _cancel_scope) = combine_cancel(cancel, &run.run_cancel);

        let tab_state = run.tabs.lock().await;
        let tab = tab_state
            .tabs
            .get(tab_state.active_tab)
            .ok_or_else(|| BrowserError::InvalidTab("Không có tab đang hoạt động.".into()))?;
        run_with_timeout(
            actions::classify_active_element(&tab.page),
            &combined_cancel,
        )
        .await
    }

    pub async fn click(
        self: &Arc<Self>,
        session_id: &SessionId,
        element_ref: &str,
        cancel: &CancellationToken,
    ) -> Result<ActionPageResult, BrowserError> {
        let (run, downloads, _) = self.ensure_browser_and_run(session_id, cancel).await?;
        self.wait_if_paused(&run, cancel).await?;
        let _op = run.op_lock.lock().await;
        let (combined_cancel, _cancel_scope) = combine_cancel(cancel, &run.run_cancel);

        let mark = downloads.mark();
        let (ready, settle) = {
            let tab_state = run.tabs.lock().await;
            let tab = tab_state
                .tabs
                .get(tab_state.active_tab)
                .ok_or_else(|| BrowserError::InvalidTab("Không có tab đang hoạt động.".into()))?;
            let backend = resolve_tab_ref(tab, element_ref)?;
            run_with_timeout(
                actions::click_backend(
                    &tab.page,
                    &tab.activity,
                    element_ref,
                    backend,
                    &combined_cancel,
                ),
                &combined_cancel,
            )
            .await?
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        let seen_downloads = downloads.begun_since(mark);
        self.touch_activity(&run, &ready.url, &ready.title).await;
        Ok(ActionPageResult {
            run_id: run.info().run_id,
            url: ready.url,
            title: ready.title,
            settle,
            downloads: seen_downloads,
            scroll: None,
            selected: None,
        })
    }

    pub async fn type_text(
        self: &Arc<Self>,
        session_id: &SessionId,
        element_ref: &str,
        text: &str,
        submit: bool,
        cancel: &CancellationToken,
    ) -> Result<ActionPageResult, BrowserError> {
        let (run, downloads, _) = self.ensure_browser_and_run(session_id, cancel).await?;
        self.wait_if_paused(&run, cancel).await?;
        let _op = run.op_lock.lock().await;
        let (combined_cancel, _cancel_scope) = combine_cancel(cancel, &run.run_cancel);

        let mark = downloads.mark();
        let (ready, settle) = {
            let tab_state = run.tabs.lock().await;
            let tab = tab_state
                .tabs
                .get(tab_state.active_tab)
                .ok_or_else(|| BrowserError::InvalidTab("Không có tab đang hoạt động.".into()))?;
            let backend = resolve_tab_ref(tab, element_ref)?;
            run_with_timeout(
                actions::type_backend(
                    &tab.page,
                    &tab.activity,
                    element_ref,
                    backend,
                    text,
                    submit,
                    &combined_cancel,
                ),
                &combined_cancel,
            )
            .await?
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        let seen_downloads = downloads.begun_since(mark);
        self.touch_activity(&run, &ready.url, &ready.title).await;
        Ok(ActionPageResult {
            run_id: run.info().run_id,
            url: ready.url,
            title: ready.title,
            settle,
            downloads: seen_downloads,
            scroll: None,
            selected: None,
        })
    }

    pub async fn press_key(
        self: &Arc<Self>,
        session_id: &SessionId,
        key: &str,
        cancel: &CancellationToken,
    ) -> Result<ActionPageResult, BrowserError> {
        let (run, downloads, _) = self.ensure_browser_and_run(session_id, cancel).await?;
        self.wait_if_paused(&run, cancel).await?;
        let _op = run.op_lock.lock().await;
        let (combined_cancel, _cancel_scope) = combine_cancel(cancel, &run.run_cancel);

        let mark = downloads.mark();
        let (ready, settle) = {
            let tab_state = run.tabs.lock().await;
            let tab = tab_state
                .tabs
                .get(tab_state.active_tab)
                .ok_or_else(|| BrowserError::InvalidTab("Không có tab đang hoạt động.".into()))?;
            run_with_timeout(
                actions::press_key(&tab.page, &tab.activity, key, &combined_cancel),
                &combined_cancel,
            )
            .await?
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        let seen_downloads = downloads.begun_since(mark);
        self.touch_activity(&run, &ready.url, &ready.title).await;
        Ok(ActionPageResult {
            run_id: run.info().run_id,
            url: ready.url,
            title: ready.title,
            settle,
            downloads: seen_downloads,
            scroll: None,
            selected: None,
        })
    }

    pub async fn select(
        self: &Arc<Self>,
        session_id: &SessionId,
        element_ref: &str,
        value: &str,
        cancel: &CancellationToken,
    ) -> Result<ActionPageResult, BrowserError> {
        let (run, _, _) = self.ensure_browser_and_run(session_id, cancel).await?;
        self.wait_if_paused(&run, cancel).await?;
        let _op = run.op_lock.lock().await;
        let (combined_cancel, _cancel_scope) = combine_cancel(cancel, &run.run_cancel);

        let (selected, ready, settle) = {
            let tab_state = run.tabs.lock().await;
            let tab = tab_state
                .tabs
                .get(tab_state.active_tab)
                .ok_or_else(|| BrowserError::InvalidTab("Không có tab đang hoạt động.".into()))?;
            let backend = resolve_tab_ref(tab, element_ref)?;
            run_with_timeout(
                actions::select_backend(
                    &tab.page,
                    &tab.activity,
                    element_ref,
                    backend,
                    value,
                    &combined_cancel,
                ),
                &combined_cancel,
            )
            .await?
        };
        self.touch_activity(&run, &ready.url, &ready.title).await;
        Ok(ActionPageResult {
            run_id: run.info().run_id,
            url: ready.url,
            title: ready.title,
            settle,
            downloads: Vec::new(),
            scroll: None,
            selected: Some(selected),
        })
    }

    pub async fn scroll(
        self: &Arc<Self>,
        session_id: &SessionId,
        up: bool,
        amount: u64,
        cancel: &CancellationToken,
    ) -> Result<ActionPageResult, BrowserError> {
        let (run, _, _) = self.ensure_browser_and_run(session_id, cancel).await?;
        self.wait_if_paused(&run, cancel).await?;
        let _op = run.op_lock.lock().await;
        let (combined_cancel, _cancel_scope) = combine_cancel(cancel, &run.run_cancel);

        let (scroll_info, ready, settle) = {
            let tab_state = run.tabs.lock().await;
            let tab = tab_state
                .tabs
                .get(tab_state.active_tab)
                .ok_or_else(|| BrowserError::InvalidTab("Không có tab đang hoạt động.".into()))?;
            run_with_timeout(
                actions::scroll(&tab.page, &tab.activity, up, amount, &combined_cancel),
                &combined_cancel,
            )
            .await?
        };
        self.touch_activity(&run, &ready.url, &ready.title).await;
        Ok(ActionPageResult {
            run_id: run.info().run_id,
            url: ready.url,
            title: ready.title,
            settle,
            downloads: Vec::new(),
            scroll: Some(scroll_info),
            selected: None,
        })
    }

    pub async fn back(
        self: &Arc<Self>,
        session_id: &SessionId,
        cancel: &CancellationToken,
    ) -> Result<ActionPageResult, BrowserError> {
        let (run, _, _) = self.ensure_browser_and_run(session_id, cancel).await?;
        self.wait_if_paused(&run, cancel).await?;
        let _op = run.op_lock.lock().await;
        let (combined_cancel, _cancel_scope) = combine_cancel(cancel, &run.run_cancel);

        let (ready, settle) = {
            let mut tab_state = run.tabs.lock().await;
            let active_idx = tab_state.active_tab;
            let tab = tab_state
                .tabs
                .get_mut(active_idx)
                .ok_or_else(|| BrowserError::InvalidTab("Không có tab đang hoạt động.".into()))?;
            tab.last_snapshot = None;
            run_with_timeout(
                actions::back(&tab.page, &tab.activity, &combined_cancel),
                &combined_cancel,
            )
            .await?
        };
        self.touch_activity(&run, &ready.url, &ready.title).await;
        Ok(ActionPageResult {
            run_id: run.info().run_id,
            url: ready.url,
            title: ready.title,
            settle,
            downloads: Vec::new(),
            scroll: None,
            selected: None,
        })
    }

    pub async fn screenshot(
        self: &Arc<Self>,
        session_id: &SessionId,
        cancel: &CancellationToken,
    ) -> Result<ScreenshotResult, BrowserError> {
        let (run, _, _) = self.ensure_browser_and_run(session_id, cancel).await?;
        self.wait_if_paused(&run, cancel).await?;
        let _op = run.op_lock.lock().await;
        let (combined_cancel, _cancel_scope) = combine_cancel(cancel, &run.run_cancel);

        let (png_bytes, info) = {
            let tab_state = run.tabs.lock().await;
            let tab = tab_state
                .tabs
                .get(tab_state.active_tab)
                .ok_or_else(|| BrowserError::InvalidTab("Không có tab đang hoạt động.".into()))?;
            let png_bytes =
                run_with_timeout(actions::screenshot_png(&tab.page), &combined_cancel).await?;
            let info = activity::page_info(&tab.page).await;
            (png_bytes, info)
        };
        self.touch_activity(&run, &info.url, &info.title).await;
        Ok(ScreenshotResult {
            run_id: run.info().run_id,
            url: info.url,
            title: info.title,
            png_bytes,
        })
    }

    pub async fn tabs(
        self: &Arc<Self>,
        session_id: &SessionId,
        command: TabCommand,
        cancel: &CancellationToken,
    ) -> Result<TabsResult, BrowserError> {
        let (run, _, browser) = self.ensure_browser_and_run(session_id, cancel).await?;
        self.wait_if_paused(&run, cancel).await?;
        let _op = run.op_lock.lock().await;

        let message = {
            let mut tab_state = run.tabs.lock().await;
            match command {
                TabCommand::List => format!("Đang có {} tab trong phiên.", tab_state.tabs.len()),
                TabCommand::New => {
                    let tab = {
                        let guard = browser.lock().await;
                        create_tab(&guard).await?
                    };
                    tab_state.tabs.push(tab);
                    tab_state.active_tab = tab_state.tabs.len() - 1;
                    format!("Đã mở tab mới (chỉ số {}).", tab_state.active_tab)
                }
                TabCommand::Switch(index) => {
                    if index >= tab_state.tabs.len() {
                        return Err(BrowserError::InvalidTab(format!(
                            "Chỉ số tab {index} không hợp lệ (hiện có {} tab).",
                            tab_state.tabs.len()
                        )));
                    }
                    tab_state.active_tab = index;
                    let _ = tab_state.tabs[index].page.bring_to_front().await;
                    format!("Đã chuyển sang tab {index}.")
                }
                TabCommand::Close(maybe_index) => {
                    if tab_state.tabs.len() <= 1 {
                        return Err(BrowserError::InvalidTab(
                            "Không thể đóng tab cuối cùng của phiên.".into(),
                        ));
                    }
                    let index = maybe_index.unwrap_or(tab_state.active_tab);
                    if index >= tab_state.tabs.len() {
                        return Err(BrowserError::InvalidTab(format!(
                            "Chỉ số tab {index} không hợp lệ (hiện có {} tab).",
                            tab_state.tabs.len()
                        )));
                    }
                    let removed = tab_state.tabs.remove(index);
                    let page = removed.page.clone();
                    let _ = tokio::time::timeout(Duration::from_secs(2), page.close()).await;
                    if tab_state.active_tab >= tab_state.tabs.len() {
                        tab_state.active_tab = tab_state.tabs.len() - 1;
                    }
                    format!(
                        "Đã đóng tab {index}; tab đang hoạt động là {}.",
                        tab_state.active_tab
                    )
                }
            }
        };

        let mut summaries = Vec::new();
        let (active_url, active_title) = {
            let tab_state = run.tabs.lock().await;
            let mut active_info = ReadyInfo {
                url: "about:blank".into(),
                title: String::new(),
            };
            for (index, tab) in tab_state.tabs.iter().enumerate() {
                let info = activity::page_info(&tab.page).await;
                let active = index == tab_state.active_tab;
                if active {
                    active_info = info.clone();
                }
                summaries.push(TabSummary {
                    index,
                    active,
                    url: info.url,
                    title: info.title,
                });
            }
            (active_info.url, active_info.title)
        };
        self.touch_activity(&run, &active_url, &active_title).await;
        if !matches!(command, TabCommand::List) {
            self.start_screencast_if_enabled(&run).await;
        }
        Ok(TabsResult {
            run_id: run.info().run_id,
            message,
            tabs: summaries,
        })
    }

    /// Temporarily allows a user-approved download into `downloads_dir`,
    /// re-triggers it, waits for completion, and restores `behavior=deny`.
    pub async fn complete_approved_download(
        self: &Arc<Self>,
        session_id: &SessionId,
        downloads_dir: &Path,
        retrigger: DownloadRetrigger,
        cancel: &CancellationToken,
    ) -> Result<CompletedDownload, BrowserError> {
        let (run, downloads, browser) = self.ensure_browser_and_run(session_id, cancel).await?;
        self.wait_if_paused(&run, cancel).await?;
        let _op = run.op_lock.lock().await;
        let (combined_cancel, _cancel_scope) = combine_cancel(cancel, &run.run_cancel);

        let plain_downloads = resolve_plain_profile_dir(downloads_dir)?;
        std::fs::create_dir_all(&plain_downloads)?;

        {
            let guard = browser.lock().await;
            set_download_allow(&guard, &plain_downloads).await?;
        }
        let result = async {
            let mark = downloads.mark();
            {
                let tab_state = run.tabs.lock().await;
                let tab = tab_state.tabs.get(tab_state.active_tab).ok_or_else(|| {
                    BrowserError::InvalidTab("Không có tab đang hoạt động.".into())
                })?;
                match &retrigger {
                    DownloadRetrigger::Click { element_ref } => {
                        let backend = resolve_tab_ref(tab, element_ref)?;
                        run_with_timeout(
                            actions::click_backend(
                                &tab.page,
                                &tab.activity,
                                element_ref,
                                backend,
                                &combined_cancel,
                            ),
                            &combined_cancel,
                        )
                        .await?;
                    }
                    DownloadRetrigger::OpenUrl { url } => {
                        let _ = tab.page.goto(url).await;
                    }
                }
            }

            let deadline = Instant::now() + ACTION_TIMEOUT;
            let mut guid = None;
            let mut url = String::new();
            let mut suggested = String::new();
            while Instant::now() < deadline {
                if combined_cancel.is_cancelled() {
                    return Err(BrowserError::Cancelled);
                }
                let begun = downloads.begun_since(mark);
                if let Some(first) = begun.first() {
                    guid = Some(first.guid.clone());
                    url = first.url.clone();
                    suggested = first.suggested_filename.clone();
                    if let Some(latest) = downloads.get_guid(&first.guid) {
                        match latest.state.as_str() {
                            "completed" => {
                                let safe_name = sanitize_download_filename(&suggested);
                                let saved_path = plain_downloads.join(&safe_name);
                                return Ok(CompletedDownload {
                                    run_id: run.info().run_id,
                                    guid: latest.guid,
                                    url,
                                    suggested_filename: safe_name,
                                    saved_path,
                                    state: latest.state,
                                    total_bytes: latest.total_bytes,
                                });
                            }
                            "canceled" => {
                                return Err(BrowserError::Cdp(format!(
                                    "Tải tệp '{}' đã bị hủy.",
                                    sanitize_download_filename(&suggested)
                                )));
                            }
                            _ => {}
                        }
                    }
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            if let Some(guid) = guid
                && let Some(latest) = downloads.get_guid(&guid)
            {
                match latest.state.as_str() {
                    "completed" => {
                        let safe_name = sanitize_download_filename(&suggested);
                        let saved_path = plain_downloads.join(&safe_name);
                        return Ok(CompletedDownload {
                            run_id: run.info().run_id,
                            guid: latest.guid,
                            url,
                            suggested_filename: safe_name,
                            saved_path,
                            state: latest.state,
                            total_bytes: latest.total_bytes,
                        });
                    }
                    "canceled" => {
                        return Err(BrowserError::Cdp(format!(
                            "Tải tệp '{}' đã bị hủy.",
                            sanitize_download_filename(&suggested)
                        )));
                    }
                    _ => {}
                }
            }
            Err(BrowserError::Timeout(
                "tải tệp không hoàn tất trong 30 giây".into(),
            ))
        }
        .await;

        let deny_result = {
            let mut guard = browser.lock().await;
            match set_download_deny(&guard).await {
                Ok(()) => Ok(()),
                Err(error) => {
                    let _ = guard.close().await;
                    Err(error)
                }
            }
        };
        match (result, deny_result) {
            (Ok(_), Err(error)) => Err(BrowserError::Cdp(format!(
                "không đặt lại được chế độ chặn tải xuống: {error}"
            ))),
            (Err(error), _) => Err(error),
            (Ok(completed), Ok(())) => Ok(completed),
        }
    }
}

fn sanitize_download_filename(suggested: &str) -> String {
    let base = suggested
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim()
        .trim_matches('"');
    let mut clean: String = base
        .chars()
        .map(|ch| {
            if ch.is_control() || matches!(ch, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*')
            {
                '_'
            } else {
                ch
            }
        })
        .collect();
    clean = clean.trim_matches([' ', '.']).to_string();
    if clean.is_empty() {
        return "download.bin".to_string();
    }
    if windagent_platform::fs::is_device_name(&clean) {
        clean.insert(0, '_');
    }
    clean
}

fn resolve_tab_ref(tab: &TabEntry, element_ref: &str) -> Result<i64, BrowserError> {
    let Some(snapshot) = &tab.last_snapshot else {
        return if tab.activity.epoch() > 1 {
            Err(BrowserError::StaleRef {
                element_ref: element_ref.to_string(),
            })
        } else {
            Err(BrowserError::NoSnapshot)
        };
    };
    if tab.snapshot_epoch != tab.activity.epoch() {
        return Err(BrowserError::StaleRef {
            element_ref: element_ref.to_string(),
        });
    }
    snapshot
        .resolve_ref(element_ref)
        .map(|entry| entry.backend)
        .ok_or_else(|| BrowserError::UnknownRef {
            element_ref: element_ref.to_string(),
        })
}

fn combine_cancel(
    a: &CancellationToken,
    b: &CancellationToken,
) -> (CancellationToken, tokio_util::sync::DropGuard) {
    let child = a.child_token();
    if b.is_cancelled() {
        child.cancel();
    } else {
        let child_clone = child.clone();
        let b_clone = b.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = b_clone.cancelled() => child_clone.cancel(),
                () = child_clone.cancelled() => {}
            }
        });
    }
    let guard = child.clone().drop_guard();
    (child, guard)
}

async fn run_with_timeout<F, T>(fut: F, cancel: &CancellationToken) -> Result<T, BrowserError>
where
    F: std::future::Future<Output = Result<T, BrowserError>>,
{
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(BrowserError::Cancelled),
        res = tokio::time::timeout(ACTION_TIMEOUT, fut) => match res {
            Ok(inner) => inner,
            Err(_) => Err(BrowserError::Timeout("vượt quá 30 giây".into())),
        },
    }
}

async fn browser_listener<T, F>(
    browser: &CdpBrowser,
    mut on_event: F,
) -> Result<JoinHandle<()>, BrowserError>
where
    T: IntoEventKind + Unpin + Send + 'static,
    F: FnMut(&T) + Send + 'static,
{
    let mut stream = browser
        .event_listener::<T>()
        .await
        .map_err(|error| BrowserError::Cdp(error.to_string()))?;
    Ok(tokio::spawn(async move {
        while let Some(event) = stream.next().await {
            on_event(&event);
        }
    }))
}

async fn init_browser_process(spawned: SpawnedBrowser) -> Result<BrowserProcess, BrowserError> {
    let downloads = Arc::new(DownloadTracker::default());
    let mut download_listeners = Vec::new();
    {
        let tracker = Arc::clone(&downloads);
        download_listeners.push(
            browser_listener::<EventDownloadWillBegin, _>(&spawned.browser, move |e| {
                tracker.record_begin(e.guid.clone(), e.url.clone(), e.suggested_filename.clone());
            })
            .await?,
        );
    }
    {
        let tracker = Arc::clone(&downloads);
        download_listeners.push(
            browser_listener::<EventDownloadProgress, _>(&spawned.browser, move |e| {
                tracker.record_progress(&e.guid, e.state.as_ref(), e.received_bytes, e.total_bytes);
            })
            .await?,
        );
    }
    set_download_deny(&spawned.browser).await?;

    Ok(BrowserProcess {
        job: spawned.job,
        process: spawned.process,
        browser: Arc::new(tokio::sync::Mutex::new(spawned.browser)),
        handler_task: spawned.handler_task,
        download_listeners,
        downloads,
        last_activity: Instant::now(),
        launch_ms: spawned.launch_ms,
    })
}

async fn set_download_deny(browser: &CdpBrowser) -> Result<(), BrowserError> {
    let params = SetDownloadBehaviorParams::builder()
        .behavior(SetDownloadBehaviorBehavior::Deny)
        .events_enabled(true)
        .build()
        .map_err(|error| BrowserError::Cdp(format!("SetDownloadBehavior params: {error}")))?;
    browser.execute(params).await.map_err(|error| {
        BrowserError::Cdp(format!("Browser.setDownloadBehavior(deny): {error}"))
    })?;
    Ok(())
}

async fn set_download_allow(
    browser: &CdpBrowser,
    downloads_dir: &Path,
) -> Result<(), BrowserError> {
    let params = SetDownloadBehaviorParams::builder()
        .behavior(SetDownloadBehaviorBehavior::Allow)
        .download_path(downloads_dir.to_string_lossy().into_owned())
        .events_enabled(true)
        .build()
        .map_err(|error| BrowserError::Cdp(format!("SetDownloadBehavior allow params: {error}")))?;
    browser.execute(params).await.map_err(|error| {
        BrowserError::Cdp(format!("Browser.setDownloadBehavior(allow): {error}"))
    })?;
    Ok(())
}

async fn create_tab(browser: &CdpBrowser) -> Result<TabEntry, BrowserError> {
    let page = browser
        .new_page("about:blank")
        .await
        .map_err(|error| BrowserError::Cdp(format!("Target.createTarget: {error}")))?;
    let activity = Activity::new();
    let listeners = activity::attach_page_listeners(&page, &activity).await?;
    Ok(TabEntry {
        page,
        activity,
        listeners,
        last_snapshot: None,
        snapshot_epoch: 0,
    })
}

async fn close_browser_process(mut rt: BrowserProcess) {
    {
        let mut guard = rt.browser.lock().await;
        let _ = tokio::time::timeout(Duration::from_secs(2), guard.close()).await;
    }
    let _ = rt.process.wait_timeout(1500);
    rt.handler_task.abort();
    for listener in rt.download_listeners.drain(..) {
        listener.abort();
    }
    drop(rt.job.take());
}
