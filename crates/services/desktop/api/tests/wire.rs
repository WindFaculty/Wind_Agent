//! The two sides of the desktop contracts, joined in memory: every argument and
//! answer goes through its wire form, and a dropped call drops the work.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;
use serde_json::Value;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio_util::sync::CancellationToken;
use windagent_desktop_api::*;
use windagent_service::{CallError, Caller, Failure, Handler};
use windagent_types::{ContentRef, SessionId};

/// Delivers to a handler that is set after the client was made.
#[derive(Default)]
struct Line {
    to: OnceLock<Arc<dyn Handler>>,
    /// Calls of this method end as if the service had died during them.
    dies: Mutex<Option<&'static str>>,
    called: Mutex<Vec<&'static str>>,
}

impl Line {
    fn to(&self) -> &Arc<dyn Handler> {
        self.to.get().expect("connected")
    }
}

impl Caller for Line {
    fn call(
        self: Arc<Self>,
        method: &'static str,
        params: Value,
    ) -> BoxFuture<'static, Result<Value, Failure>> {
        self.called.lock().unwrap().push(method);
        if *self.dies.lock().unwrap() == Some(method) {
            return Box::pin(async { Err(CallError::Lost("killed".into()).into()) });
        }
        self.to().call(method, &params).expect("known method")
    }

    fn open(
        self: Arc<Self>,
        method: &'static str,
        params: Value,
    ) -> BoxStream<'static, Result<Value, Failure>> {
        self.to().open(method, &params).expect("known stream")
    }

    fn post(&self, method: &'static str, params: Value) {
        assert!(self.to().post(method, &params), "unknown post {method}");
    }
}

#[derive(Default)]
struct FakeBrowser {
    clicks: AtomicUsize,
    /// A click waits for its token and notes that it fired.
    cancelled: Arc<AtomicBool>,
    guard: Mutex<Option<RequestGuard>>,
    tabs_dropped: Arc<AtomicUsize>,
}

struct FakeTab(RequestGuard, Arc<AtomicUsize>);

impl ResearchTab for FakeTab {
    fn navigate<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<(), BrowserError>> {
        Box::pin(async move {
            if (self.0)(url.to_string()).await {
                Ok(())
            } else {
                Err(BrowserError::Cdp("blocked".into()))
            }
        })
    }
    fn blocked(&self) -> Vec<String> {
        Vec::new()
    }
    fn search_results(&self) -> BoxFuture<'_, Result<Value, BrowserError>> {
        Box::pin(async { Ok(serde_json::json!({ "results": [] })) })
    }
    fn page_content(&self) -> BoxFuture<'_, Result<Value, BrowserError>> {
        Box::pin(async { Err(BrowserError::Timeout("slow".into())) })
    }
    fn close(self: Box<Self>) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }
}

impl Drop for FakeTab {
    fn drop(&mut self) {
        self.1.fetch_add(1, Ordering::SeqCst);
    }
}

fn info(state: BrowserRunState) -> BrowserRunInfo {
    BrowserRunInfo {
        run_id: "run-1".into(),
        session_id: SessionId::from("s".to_string()),
        url: None,
        state,
    }
}

macro_rules! unused {
    ($($name:ident($($arg:ident: $ty:ty),*) -> $ret:ty;)*) => {$(
        fn $name<'a>(&'a self, $($arg: $ty),*) -> BoxFuture<'a, $ret> {
            Box::pin(async { unimplemented!() })
        }
    )*};
}

impl Browser for FakeBrowser {
    unused! {
        open_profile() -> Result<(), BrowserError>;
        takeover(_a: &'a str) -> Result<(), BrowserError>;
        resume(_a: &'a str) -> Result<(), BrowserError>;
        discard_session(_a: &'a SessionId) -> ();
        stop_session(_a: &'a SessionId) -> ();
        set_waiting_owner(_a: &'a SessionId, _b: bool) -> ();
        wait_if_paused_for_session(_a: &'a SessionId, _b: &'a CancellationToken)
            -> Result<RunWaitOutcome, BrowserError>;
        run_cancel_token(_a: &'a SessionId) -> Option<CancellationToken>;
        next_step(_a: &'a SessionId) -> (String, u64);
        open_url(_a: &'a SessionId, _b: &'a str, _c: &'a CancellationToken)
            -> Result<ActionPageResult, BrowserError>;
        snapshot(_a: &'a SessionId, _b: Option<usize>, _c: &'a CancellationToken)
            -> Result<SnapshotResult, BrowserError>;
        extract_search_results(_a: &'a SessionId, _b: usize, _c: &'a CancellationToken)
            -> Result<Vec<BrowserSearchItem>, BrowserError>;
        classify_ref(_a: &'a SessionId, _b: &'a str, _c: &'a CancellationToken)
            -> Result<(i64, BrowserTargetFacts), BrowserError>;
        classify_active(_a: &'a SessionId, _b: &'a CancellationToken)
            -> Result<BrowserTargetFacts, BrowserError>;
        type_text(_a: &'a SessionId, _b: &'a str, _c: &'a str, _d: bool, _e: &'a CancellationToken)
            -> Result<ActionPageResult, BrowserError>;
        press_key(_a: &'a SessionId, _b: &'a str, _c: &'a CancellationToken)
            -> Result<ActionPageResult, BrowserError>;
        select(_a: &'a SessionId, _b: &'a str, _c: &'a str, _d: &'a CancellationToken)
            -> Result<ActionPageResult, BrowserError>;
        scroll(_a: &'a SessionId, _b: bool, _c: u64, _d: &'a CancellationToken)
            -> Result<ActionPageResult, BrowserError>;
        back(_a: &'a SessionId, _b: &'a CancellationToken)
            -> Result<ActionPageResult, BrowserError>;
        tabs(_a: &'a SessionId, _b: TabCommand, _c: &'a CancellationToken)
            -> Result<TabsResult, BrowserError>;
        complete_approved_download(
            _a: &'a SessionId,
            _b: &'a Path,
            _c: DownloadRetrigger,
            _d: &'a CancellationToken
        ) -> Result<CompletedDownload, BrowserError>;
        shutdown() -> ();
    }

    fn status(&self) -> BoxFuture<'_, Result<BrowserStatusResult, BrowserError>> {
        Box::pin(async {
            Ok(BrowserStatusResult {
                installed: true,
                edge_path: Some("edge".into()),
                profile_exists: true,
                running: true,
                runs: vec![info(BrowserRunState::Running)],
            })
        })
    }

    fn stop<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, Result<(), BrowserError>> {
        Box::pin(async move { Err(BrowserError::RunNotFound(run_id.to_string())) })
    }

    fn current_run_info<'a>(&'a self, _: &'a SessionId) -> BoxFuture<'a, Option<BrowserRunInfo>> {
        Box::pin(async { Some(info(BrowserRunState::Running)) })
    }

    fn click<'a>(
        &'a self,
        _: &'a SessionId,
        _: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ActionPageResult, BrowserError>> {
        self.clicks.fetch_add(1, Ordering::SeqCst);
        let cancel = cancel.clone();
        let cancelled = Arc::clone(&self.cancelled);
        Box::pin(async move {
            cancel.cancelled().await;
            cancelled.store(true, Ordering::SeqCst);
            Err(BrowserError::Cancelled)
        })
    }

    fn screenshot<'a>(
        &'a self,
        _: &'a SessionId,
        _: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ScreenshotResult, BrowserError>> {
        Box::pin(async {
            Ok(ScreenshotResult {
                run_id: "run-1".into(),
                url: "u".into(),
                title: "t".into(),
                png_bytes: (0..=255).collect(),
            })
        })
    }

    fn open_research_tab(
        &self,
        guard: RequestGuard,
    ) -> BoxFuture<'_, Result<Box<dyn ResearchTab>, BrowserError>> {
        *self.guard.lock().unwrap() = Some(Arc::clone(&guard));
        let dropped = Arc::clone(&self.tabs_dropped);
        Box::pin(async move { Ok(Box::new(FakeTab(guard, dropped)) as Box<dyn ResearchTab>) })
    }
}

/// What the host kept, in the order it came.
#[derive(Default)]
struct Kept(Mutex<Vec<String>>);

impl FrameStore for Kept {
    fn put_frame<'a>(
        &'a self,
        bytes: &'a [u8],
    ) -> BoxFuture<'a, Result<Option<ContentRef>, String>> {
        Box::pin(async move {
            self.0.lock().unwrap().push(format!("frame {bytes:?}"));
            Ok(Some(ContentRef::new("name")))
        })
    }
    fn remove_frame(&self, content: &ContentRef) {
        self.0
            .lock()
            .unwrap()
            .push(format!("remove {}", content.as_str()));
    }
}

impl BrowserUpdateSink for Kept {
    fn send(&self, update: BrowserUpdate) {
        self.0.lock().unwrap().push(format!(
            "{:?} {}",
            update.state,
            update.title.unwrap_or_default()
        ));
    }
}

impl Kept {
    async fn wait(&self, count: usize) -> Vec<String> {
        for _ in 0..200 {
            let seen = self.0.lock().unwrap().clone();
            if seen.len() >= count {
                return seen;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("only {:?}", self.0.lock().unwrap());
    }
}

struct Joined {
    answers: Arc<BrowserHost>,
    host: Arc<RemoteBrowser>,
    fake: Arc<FakeBrowser>,
    kept: Arc<Kept>,
    /// What the service uses to reach the host.
    back: Arc<DesktopHostClient>,
    to_service: Arc<Line>,
}

fn joined() -> Joined {
    let to_service = Arc::new(Line::default());
    let to_host = Arc::new(Line::default());
    let kept = Arc::new(Kept::default());
    let answers = BrowserHost::new(Arc::clone(&kept) as _, Arc::clone(&kept) as _);
    let host = RemoteBrowser::new(
        BrowserClient(Arc::clone(&to_service) as _),
        || true,
        &answers,
    );
    let _ = to_host
        .to
        .set(Arc::new(DesktopHostHandler(Arc::clone(&answers) as _)));
    let back = Arc::new(DesktopHostClient(to_host as _));
    let fake = Arc::new(FakeBrowser::default());
    let server = BrowserServer::new(Arc::clone(&fake) as _, Arc::clone(&back));
    let _ = to_service.to.set(Arc::new(BrowserHandler(server)));
    Joined {
        answers,
        host,
        fake,
        kept,
        back,
        to_service,
    }
}

fn session() -> SessionId {
    SessionId::from("s".to_string())
}

#[tokio::test]
async fn errors_and_bytes_arrive_as_they_left() {
    let joined = joined();
    assert_eq!(
        joined.host.stop("run-9").await,
        Err(BrowserError::RunNotFound("run-9".into()))
    );
    let shot = joined
        .host
        .screenshot(&session(), &CancellationToken::new())
        .await
        .expect("screenshot");
    assert_eq!(shot.png_bytes, (0..=255).collect::<Vec<u8>>());
}

#[tokio::test]
async fn a_cancelled_step_is_cancelled_in_the_service() {
    let joined = joined();
    let cancel = CancellationToken::new();
    let session = session();
    let click = joined.host.click(&session, "1", &cancel);
    let stop = async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        cancel.cancel();
    };
    let (answer, ()) = tokio::join!(click, stop);
    assert_eq!(answer.unwrap_err(), BrowserError::Cancelled);
    for _ in 0..200 {
        if joined.fake.cancelled.load(Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("the step went on");
}

#[tokio::test]
async fn a_click_the_service_died_during_is_not_repeated() {
    let joined = joined();
    *joined.to_service.dies.lock().unwrap() = Some("BrowserWire.click");
    let answer = joined
        .host
        .click(&session(), "1", &CancellationToken::new())
        .await;
    assert_eq!(
        answer.unwrap_err(),
        BrowserError::Service(CallError::Lost("killed".into()))
    );
    let called = joined.to_service.called.lock().unwrap();
    assert_eq!(*called, ["BrowserWire.click"]);
}

#[tokio::test]
async fn status_reports_connection_loss_instead_of_reusing_old_installation_data() {
    let joined = joined();
    assert!(joined.host.status().await.unwrap().installed);
    *joined.to_service.dies.lock().unwrap() = Some("BrowserWire.status");
    assert_eq!(
        joined.host.status().await.unwrap_err(),
        BrowserError::Service(CallError::Lost("killed".into()))
    );
}

#[tokio::test]
async fn frames_and_updates_keep_their_order_and_a_lost_service_closes_its_runs() {
    let joined = joined();
    let token = joined
        .host
        .run_cancel_token(&session())
        .await
        .expect("a run");
    let update = |title: &str| BrowserUpdate {
        session_id: session(),
        run_id: "run-1".into(),
        url: "u".into(),
        title: Some(title.into()),
        frame: None,
        state: BrowserRunState::Running,
    };
    let frames = HostFrames::new(Arc::clone(&joined.back));
    let named = frames.put_frame(&[1, 2]).await.expect("kept");
    assert_eq!(named, Some(ContentRef::new("name")));
    joined.back.browser_update(update("first"));
    frames.remove_frame(&ContentRef::new("old"));
    joined.back.browser_update(update("second"));
    assert!(!token.is_cancelled());

    joined.answers.lost();
    assert!(token.is_cancelled());
    assert_eq!(
        joined.kept.wait(6).await,
        [
            "frame [1, 2]",
            "Running first",
            "remove old",
            "Running second",
            "Closed second",
            "remove name"
        ]
    );
    // Once is enough.
    joined.answers.lost();
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(joined.kept.0.lock().unwrap().len(), 6);
}

#[tokio::test]
async fn the_guard_of_a_research_tab_runs_in_the_host() {
    let joined = joined();
    let guard: RequestGuard =
        Arc::new(|url| Box::pin(async move { url.starts_with("https://ok/") }));
    let tab = joined.host.open_research_tab(guard).await.expect("a tab");
    tab.navigate("https://ok/a").await.expect("allowed");
    assert!(tab.blocked().is_empty());
    assert!(tab.navigate("https://no/b").await.is_err());
    assert_eq!(tab.blocked(), ["https://no/b"]);
    assert!(matches!(
        tab.page_content().await,
        Err(BrowserError::Timeout(_))
    ));
    drop(tab);
    assert_eq!(joined.fake.tabs_dropped.load(Ordering::SeqCst), 1);
}

#[derive(Default)]
struct FakeDesktop {
    watching: Arc<AtomicUsize>,
    events: Mutex<Option<UnboundedSender<InputEvent>>>,
}

struct Monitor(Arc<AtomicUsize>);

impl Drop for Monitor {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl DesktopControl for FakeDesktop {
    fn prepare(&self) {}

    unused! {
        capture(_a: &'a CaptureTarget, _b: u32) -> Result<CapturedFrame, String>;
        cursor() -> Option<(i32, i32)>;
        foreground_window() -> Option<WindowInfo>;
        windows() -> Vec<WindowInfo>;
        window(_a: &'a str) -> Result<WindowInfo, String>;
        focus_window(_a: &'a str) -> Result<(), String>;
        process_path(_a: u32) -> Option<String>;
        hosted_pid(_a: usize) -> Option<u32>;
        read_ax(_a: &'a str, _b: usize) -> Result<AxSnapshot, String>;
        invoke(_a: &'a str, _b: u32) -> Result<String, String>;
        set_value(_a: &'a str, _b: u32, _c: &'a str) -> Result<String, String>;
        focus_element(_a: &'a str, _b: u32) -> Result<String, String>;
        move_to(_a: i32, _b: i32) -> Result<(), String>;
        drag(_a: (i32, i32), _b: (i32, i32), _c: MouseButton) -> Result<(), String>;
        scroll(_a: i32, _b: i32, _c: i32, _d: i32) -> Result<(), String>;
        type_text(_a: &'a str) -> Result<(), String>;
        press(_a: &'a str) -> Result<(), String>;
        key_down(_a: &'a str) -> Result<(), String>;
        key_up(_a: &'a str) -> Result<(), String>;
        mouse_down(_a: MouseButton) -> Result<(), String>;
        mouse_up(_a: MouseButton) -> Result<(), String>;
        open(_a: &'a str) -> Result<String, String>;
    }

    fn click<'a>(
        &'a self,
        _: i32,
        _: i32,
        _: MouseButton,
        _: u32,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Err("không bấm được".to_string()) })
    }

    fn watch_input<'a>(
        &'a self,
        events: UnboundedSender<InputEvent>,
    ) -> BoxFuture<'a, Result<Box<dyn Send>, String>> {
        self.watching.fetch_add(1, Ordering::SeqCst);
        *self.events.lock().unwrap() = Some(events);
        let monitor = Monitor(Arc::clone(&self.watching));
        Box::pin(async move { Ok(Box::new(monitor) as Box<dyn Send>) })
    }
}

#[tokio::test]
async fn input_is_watched_until_dropped_and_its_loss_stops_everything() {
    let line = Arc::new(Line::default());
    let fake = Arc::new(FakeDesktop::default());
    let server = ControlServer::new(Arc::clone(&fake) as _);
    let _ = line
        .to
        .set(Arc::new(ControlHandler(Arc::clone(&server) as _)));
    let desktop = RemoteDesktop::new(
        ControlClient(Arc::clone(&line) as _),
        Arc::new(FakeDesktop::default()),
    );

    assert_eq!(
        desktop.click(1, 2, MouseButton::Left, 1).await,
        Err("không bấm được".to_string())
    );

    let (send, mut events) = unbounded_channel();
    let monitor = desktop.watch_input(send).await.expect("watching");
    assert!(server.watching());
    let source = fake.events.lock().unwrap().clone().expect("a monitor");
    source.send(InputEvent::EmergencyStop).expect("send");
    assert_eq!(events.recv().await, Some(InputEvent::EmergencyStop));
    drop(monitor);
    for _ in 0..200 {
        if !server.watching() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(fake.watching.load(Ordering::SeqCst), 0);
    assert!(!server.watching());

    // The source ends by itself, as when the service dies.
    let (send, mut events) = unbounded_channel();
    let _monitor = desktop.watch_input(send).await.expect("watching");
    drop(source);
    *fake.events.lock().unwrap() = None;
    assert_eq!(events.recv().await, Some(InputEvent::MonitorLost));
}
