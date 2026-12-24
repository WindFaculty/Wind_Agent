//! Page activity tracking, settle logic (500 ms network quiet, 300 ms DOM
//! quiet, 5 s cap), and navigation epoch invalidation (DES-G4-053).

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chromiumoxide::cdp::IntoEventKind;
use chromiumoxide::cdp::browser_protocol::dom::{
    EnableParams as DomEnableParams, EventAttributeModified, EventAttributeRemoved,
    EventCharacterDataModified, EventChildNodeCountUpdated, EventChildNodeInserted,
    EventChildNodeRemoved, EventDocumentUpdated, GetDocumentParams,
};
use chromiumoxide::cdp::browser_protocol::network::{
    EnableParams as NetworkEnableParams, EventLoadingFailed, EventLoadingFinished,
    EventRequestWillBeSent, ResourceType,
};
use chromiumoxide::cdp::browser_protocol::page::{
    EnableParams as PageEnableParams, EventFrameNavigated, EventLoadEventFired,
    EventNavigatedWithinDocument,
};
use chromiumoxide::page::Page;
use futures_util::StreamExt;
use serde_json::Value;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::error::BrowserError;

pub const NET_QUIET: Duration = Duration::from_millis(500);
pub const DOM_QUIET: Duration = Duration::from_millis(300);
pub const SETTLE_CAP: Duration = Duration::from_secs(5);

#[derive(Debug, Default)]
struct ActivityState {
    inflight: HashSet<String>,
    last_net: Option<Instant>,
    last_dom: Option<Instant>,
}

#[derive(Debug)]
pub struct Activity {
    state: Mutex<ActivityState>,
    pub net_events: AtomicU64,
    pub dom_events: AtomicU64,
    pub nav_epoch: AtomicU64,
}

#[derive(Debug, Clone)]
pub struct SettleReport {
    pub why: &'static str,
    pub elapsed: Duration,
    pub pending: usize,
    pub net_events: u64,
    pub dom_events: u64,
}

#[derive(Debug, Clone)]
pub struct ReadyInfo {
    pub url: String,
    pub title: String,
}

impl Activity {
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(ActivityState::default()),
            net_events: AtomicU64::new(0),
            dom_events: AtomicU64::new(0),
            nav_epoch: AtomicU64::new(1),
        })
    }

    pub fn epoch(&self) -> u64 {
        self.nav_epoch.load(Ordering::SeqCst)
    }

    pub fn bump_epoch(&self) -> u64 {
        self.nav_epoch.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn reset(&self) {
        let now = Instant::now();
        if let Ok(mut s) = self.state.lock() {
            s.inflight.clear();
            s.last_net = Some(now);
            s.last_dom = Some(now);
        }
    }

    fn on_request(&self, id: &str, ty: Option<&ResourceType>) {
        if matches!(
            ty,
            Some(
                ResourceType::WebSocket
                    | ResourceType::EventSource
                    | ResourceType::Media
                    | ResourceType::Ping
            )
        ) {
            return;
        }
        let now = Instant::now();
        if let Ok(mut s) = self.state.lock() {
            s.inflight.insert(id.to_string());
            s.last_net = Some(now);
        }
        self.net_events.fetch_add(1, Ordering::Relaxed);
    }

    fn on_done(&self, id: &str) {
        let now = Instant::now();
        if let Ok(mut s) = self.state.lock() {
            s.inflight.remove(id);
            s.last_net = Some(now);
        }
        self.net_events.fetch_add(1, Ordering::Relaxed);
    }

    fn on_dom(&self) {
        if let Ok(mut s) = self.state.lock() {
            s.last_dom = Some(Instant::now());
        }
        self.dom_events.fetch_add(1, Ordering::Relaxed);
    }

    pub async fn settle(&self, cancel: &CancellationToken) -> Result<SettleReport, BrowserError> {
        let start = Instant::now();
        loop {
            if cancel.is_cancelled() {
                return Err(BrowserError::Cancelled);
            }
            let now = Instant::now();
            let (pending, net_quiet, dom_quiet) = {
                let s = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let net_quiet = s
                    .last_net
                    .map(|t| now.duration_since(t) >= NET_QUIET)
                    .unwrap_or(false);
                let dom_quiet = s
                    .last_dom
                    .map(|t| now.duration_since(t) >= DOM_QUIET)
                    .unwrap_or(false);
                (s.inflight.len(), net_quiet, dom_quiet)
            };
            if pending == 0 && net_quiet && dom_quiet {
                return Ok(SettleReport {
                    why: "quiet",
                    elapsed: start.elapsed(),
                    pending,
                    net_events: self.net_events.load(Ordering::Relaxed),
                    dom_events: self.dom_events.load(Ordering::Relaxed),
                });
            }
            if start.elapsed() >= SETTLE_CAP {
                return Ok(SettleReport {
                    why: "cap",
                    elapsed: start.elapsed(),
                    pending,
                    net_events: self.net_events.load(Ordering::Relaxed),
                    dom_events: self.dom_events.load(Ordering::Relaxed),
                });
            }
            tokio::select! {
                () = tokio::time::sleep(Duration::from_millis(25)) => {}
                () = cancel.cancelled() => return Err(BrowserError::Cancelled),
            }
        }
    }
}

async fn page_listener<T, F>(page: &Page, mut on_event: F) -> Result<JoinHandle<()>, BrowserError>
where
    T: IntoEventKind + Unpin + Send + 'static,
    F: FnMut(&T) + Send + 'static,
{
    let mut stream = page
        .event_listener::<T>()
        .await
        .map_err(|error| BrowserError::Cdp(error.to_string()))?;
    Ok(tokio::spawn(async move {
        while let Some(event) = stream.next().await {
            on_event(&event);
        }
    }))
}

pub async fn attach_page_listeners(
    page: &Page,
    activity: &Arc<Activity>,
) -> Result<Vec<JoinHandle<()>>, BrowserError> {
    page.execute(PageEnableParams::default())
        .await
        .map_err(|error| BrowserError::Cdp(error.to_string()))?;
    page.execute(NetworkEnableParams::default())
        .await
        .map_err(|error| BrowserError::Cdp(error.to_string()))?;
    page.execute(DomEnableParams::default())
        .await
        .map_err(|error| BrowserError::Cdp(error.to_string()))?;
    page.execute(GetDocumentParams::builder().depth(-1).build())
        .await
        .map_err(|error| BrowserError::Cdp(error.to_string()))?;

    let mut listeners = Vec::new();
    {
        let a = Arc::clone(activity);
        listeners.push(
            page_listener::<EventRequestWillBeSent, _>(page, move |e| {
                a.on_request(e.request_id.as_ref(), e.r#type.as_ref());
            })
            .await?,
        );
    }
    {
        let a = Arc::clone(activity);
        listeners.push(
            page_listener::<EventLoadingFinished, _>(page, move |e| {
                a.on_done(e.request_id.as_ref());
            })
            .await?,
        );
    }
    {
        let a = Arc::clone(activity);
        listeners.push(
            page_listener::<EventLoadingFailed, _>(page, move |e| {
                a.on_done(e.request_id.as_ref());
            })
            .await?,
        );
    }

    macro_rules! dom_listener {
        ($ty:ty) => {{
            let a = Arc::clone(activity);
            listeners.push(page_listener::<$ty, _>(page, move |_| a.on_dom()).await?);
        }};
    }
    dom_listener!(EventAttributeModified);
    dom_listener!(EventAttributeRemoved);
    dom_listener!(EventCharacterDataModified);
    dom_listener!(EventChildNodeCountUpdated);
    dom_listener!(EventChildNodeInserted);
    dom_listener!(EventChildNodeRemoved);
    dom_listener!(EventDocumentUpdated);
    dom_listener!(EventLoadEventFired);

    {
        let a = Arc::clone(activity);
        listeners.push(
            page_listener::<EventFrameNavigated, _>(page, move |e| {
                a.on_dom();
                if e.frame.parent_id.is_none() {
                    a.bump_epoch();
                }
            })
            .await?,
        );
    }
    {
        let a = Arc::clone(activity);
        listeners.push(
            page_listener::<EventNavigatedWithinDocument, _>(page, move |_| {
                a.on_dom();
                a.bump_epoch();
            })
            .await?,
        );
    }

    Ok(listeners)
}

pub async fn wait_ready(
    page: &Page,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<ReadyInfo, BrowserError> {
    let started = Instant::now();
    let mut last_err = None;
    loop {
        if cancel.is_cancelled() {
            return Err(BrowserError::Cancelled);
        }
        let expr =
            "(() => ({ready: document.readyState, url: location.href, title: document.title}))()";
        match page.evaluate_expression(expr).await {
            Ok(result) => match result.into_value::<Value>() {
                Ok(v) => {
                    let ready = v.get("ready").and_then(Value::as_str).unwrap_or("");
                    let url = v.get("url").and_then(Value::as_str).unwrap_or("");
                    let title = v.get("title").and_then(Value::as_str).unwrap_or("");
                    if ready == "complete" {
                        return Ok(ReadyInfo {
                            url: url.to_string(),
                            title: title.to_string(),
                        });
                    }
                }
                Err(e) => last_err = Some(e.to_string()),
            },
            Err(e) => last_err = Some(e.to_string()),
        }
        if started.elapsed() >= timeout {
            return Err(BrowserError::Timeout(format!(
                "trang chưa đạt readyState=complete sau {} ms: {}",
                timeout.as_millis(),
                last_err.unwrap_or_else(|| "unknown".into())
            )));
        }
        tokio::select! {
            () = tokio::time::sleep(Duration::from_millis(50)) => {}
            () = cancel.cancelled() => return Err(BrowserError::Cancelled),
        }
    }
}

pub async fn page_info(page: &Page) -> ReadyInfo {
    let expr = "(() => ({url: location.href, title: document.title}))()";
    if let Ok(result) = page.evaluate_expression(expr).await
        && let Ok(v) = result.into_value::<Value>()
    {
        return ReadyInfo {
            url: v
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            title: v
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        };
    }
    ReadyInfo {
        url: String::new(),
        title: String::new(),
    }
}
