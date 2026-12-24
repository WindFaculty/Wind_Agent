//! Background research tab for the `web_research` tool.
//!
//! Unlike a session run, a research tab is opened in the background, has no
//! screencast, and every document request it makes is checked by a guard
//! before it leaves the browser (redirects included).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use chromiumoxide::Browser as CdpBrowser;
use chromiumoxide::cdp::browser_protocol::fetch::{
    ContinueRequestParams, EnableParams, EventRequestPaused, FailRequestParams, RequestPattern,
    RequestStage,
};
use chromiumoxide::cdp::browser_protocol::network::{ErrorReason, ResourceType};
use chromiumoxide::cdp::browser_protocol::target::{CloseTargetParams, CreateTargetParams};
use chromiumoxide::page::Page;
use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio::task::JoinHandle;

pub use windagent_desktop_api::RequestGuard;

use crate::error::BrowserError;
use crate::manager::BrowserManager;

/// How long the page text may keep changing after `readyState=complete`.
const TEXT_SETTLE_STEP: Duration = Duration::from_millis(250);
const TEXT_SETTLE_STEPS: usize = 8;

/// One background tab. Dropping it closes the tab.
pub struct ResearchTab {
    page: Page,
    browser: Arc<tokio::sync::Mutex<CdpBrowser>>,
    listener: JoinHandle<()>,
    blocked: Arc<Mutex<Vec<String>>>,
    open_tabs: Arc<AtomicUsize>,
    closed: bool,
}

impl BrowserManager {
    /// Opens a background tab (no focus change) whose document requests are
    /// filtered by `guard`.
    pub async fn open_research_tab(
        self: &Arc<Self>,
        guard: RequestGuard,
    ) -> Result<ResearchTab, BrowserError> {
        let browser = self.runtime_browser().await?;
        let params = CreateTargetParams::builder()
            .url("about:blank")
            .background(true)
            .build()
            .map_err(|error| BrowserError::Cdp(format!("CreateTarget params: {error}")))?;
        let page = browser
            .lock()
            .await
            .new_page(params)
            .await
            .map_err(|error| BrowserError::Cdp(format!("Target.createTarget: {error}")))?;

        let mut paused = page
            .event_listener::<EventRequestPaused>()
            .await
            .map_err(|error| BrowserError::Cdp(error.to_string()))?;
        let blocked = Arc::new(Mutex::new(Vec::new()));
        let listener = {
            let page = page.clone();
            let blocked = Arc::clone(&blocked);
            tokio::spawn(async move {
                while let Some(event) = paused.next().await {
                    let url = event.request.url.clone();
                    let id = event.request_id.clone();
                    if guard(url.clone()).await {
                        let _ = page.execute(ContinueRequestParams::new(id)).await;
                    } else {
                        blocked
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push(url);
                        let _ = page
                            .execute(FailRequestParams::new(id, ErrorReason::BlockedByClient))
                            .await;
                    }
                }
            })
        };
        let open_tabs = self.research_tab_counter();
        open_tabs.fetch_add(1, Ordering::SeqCst);
        let tab = ResearchTab {
            page,
            browser,
            listener,
            blocked,
            open_tabs,
            closed: false,
        };
        let pattern = RequestPattern::builder()
            .url_pattern("*")
            .resource_type(ResourceType::Document)
            .request_stage(RequestStage::Request)
            .build();
        tab.page
            .execute(EnableParams::builder().pattern(pattern).build())
            .await
            .map_err(|error| BrowserError::Cdp(format!("Fetch.enable: {error}")))?;
        Ok(tab)
    }
}

impl ResearchTab {
    /// Navigates and waits until the visible text stops growing. The caller
    /// bounds the whole call with its own timeout.
    pub async fn navigate(&self, url: &str) -> Result<(), BrowserError> {
        self.blocked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        self.page
            .goto(url)
            .await
            .map_err(|error| BrowserError::Cdp(format!("Page.navigate: {error}")))?;
        let mut last = None;
        for _ in 0..TEXT_SETTLE_STEPS * 8 {
            tokio::time::sleep(TEXT_SETTLE_STEP).await;
            let state = self
                .evaluate(
                    "({ready: document.readyState, size: document.body ? document.body.innerText.length : 0})",
                )
                .await?;
            if state["ready"] == "complete" {
                if last.as_ref() == Some(&state["size"]) {
                    break;
                }
                last = Some(state["size"].clone());
            }
        }
        Ok(())
    }

    /// URLs the guard refused during the last navigation.
    #[must_use]
    pub fn blocked(&self) -> Vec<String> {
        self.blocked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub async fn evaluate(&self, expression: &str) -> Result<Value, BrowserError> {
        self.page
            .evaluate_expression(expression)
            .await
            .map_err(|error| BrowserError::Cdp(format!("evaluate: {error}")))?
            .into_value::<Value>()
            .map_err(|error| BrowserError::Cdp(format!("evaluate: {error}")))
    }

    pub async fn close(mut self) {
        self.closed = true;
        close_target(Arc::clone(&self.browser), self.page.clone()).await;
    }
}

impl windagent_desktop_api::ResearchTab for ResearchTab {
    fn navigate<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<(), BrowserError>> {
        Box::pin(ResearchTab::navigate(self, url))
    }

    fn blocked(&self) -> Vec<String> {
        ResearchTab::blocked(self)
    }

    fn search_results(&self) -> BoxFuture<'_, Result<Value, BrowserError>> {
        Box::pin(async move { self.evaluate(&search_results_script()).await })
    }

    fn page_content(&self) -> BoxFuture<'_, Result<Value, BrowserError>> {
        Box::pin(async move { self.evaluate(&page_content_script()).await })
    }

    fn close(self: Box<Self>) -> BoxFuture<'static, ()> {
        Box::pin(ResearchTab::close(*self))
    }
}

impl Drop for ResearchTab {
    fn drop(&mut self) {
        self.listener.abort();
        self.open_tabs.fetch_sub(1, Ordering::SeqCst);
        if !self.closed
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(close_target(Arc::clone(&self.browser), self.page.clone()));
        }
    }
}

/// Closes through the browser connection: the page's own session is busy while
/// a navigation is still pending.
async fn close_target(browser: Arc<tokio::sync::Mutex<CdpBrowser>>, page: Page) {
    let params = CloseTargetParams::new(page.target_id().clone());
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        browser.lock().await.execute(params).await
    })
    .await;
}

/// Shared by both scripts: why this document is not readable without a person.
const BLOCK_DETECTOR_JS: &str = r#"
  const status = (performance.getEntriesByType("navigation")[0] || {}).responseStatus || 0;
  const bodyText = document.body ? document.body.innerText : "";
  const short = bodyText.length < 1500;
  let blocked = null;
  if ([401, 403, 429, 503].includes(status)) blocked = "HTTP " + status;
  else if (document.querySelector('#challenge-form, [class*="anomaly-modal"], #challenge-running, #cf-challenge-running')) blocked = "trang kiểm tra chống tự động";
  else if (short && document.querySelector('iframe[src*="recaptcha"], iframe[src*="hcaptcha"], iframe[src*="challenges.cloudflare"], .g-recaptcha, .h-captcha, .cf-turnstile')) blocked = "CAPTCHA";
  else if (short && /just a moment|attention required|verify (that )?you are (a )?human|are you a robot|unusual traffic|xác minh bạn là người/i.test(document.title + " " + bodyText)) blocked = "trang kiểm tra chống tự động";
  else if (short && document.querySelector('input[type="password"]')) blocked = "yêu cầu đăng nhập";
"#;

/// Reads organic results from the DuckDuckGo HTML layout. `recognized` is
/// false when neither results nor an explicit "no results" marker are found.
#[must_use]
pub fn search_results_script() -> String {
    format!(
        r##"(() => {{
{BLOCK_DETECTOR_JS}
  const clean = s => (s || "").replace(/\s+/g, " ").trim();
  const skip = '.result--ad, .badge--ad, [data-testid*="ad-"], [class*="ai-overview"], [class*="duckassist"], [data-testid*="duckassist"], .module--ai';
  const results = [];
  const seen = new Set();
  let ads = 0;
  for (const el of document.querySelectorAll("#links .result, .serp__results .result")) {{
    if (el.closest(skip) || el.querySelector(".badge--ad")) {{ ads++; continue; }}
    const link = el.querySelector("a.result__a");
    if (!link) continue;
    let url;
    try {{
      const parsed = new URL(link.getAttribute("href"), location.href);
      url = parsed.pathname.startsWith("/l/") && parsed.searchParams.get("uddg") || parsed.href;
      const host = new URL(url).hostname;
      if (host === "duckduckgo.com" || host.endsWith(".duckduckgo.com")) {{ ads++; continue; }}
    }} catch {{ continue; }}
    if (!/^https?:\/\//i.test(url) || seen.has(url)) continue;
    seen.add(url);
    results.push({{ title: clean(link.innerText) || url, url }});
    if (results.length >= 20) break;
  }}
  const noResults = !!document.querySelector(".no-results, .result--no-result");
  return {{ blocked, recognized: results.length > 0 || noResults, results, ads }};
}})()"##
    )
}

/// Reads the visible main text of one source page.
#[must_use]
pub fn page_content_script() -> String {
    format!(
        r#"(() => {{
{BLOCK_DETECTOR_JS}
  const meta = s => {{ const e = document.querySelector(s); return e ? (e.getAttribute("content") || e.getAttribute("datetime") || "") : ""; }};
  let date = meta('meta[property="article:published_time"]') || meta('meta[name="date"]') || meta('[itemprop="datePublished"]') || meta("time[datetime]");
  if (!date) {{
    for (const s of document.querySelectorAll('script[type="application/ld+json"]')) {{
      const m = s.textContent.match(/"datePublished"\s*:\s*"([^"]{{4,40}})"/);
      if (m) {{ date = m[1]; break; }}
    }}
  }}
  const root = document.querySelector("article") || document.querySelector('main, [role="main"]') || document.body;
  const skip = 'nav, header, footer, aside, form, script, style, noscript, [aria-hidden="true"], [role="navigation"]';
  const visible = e => !e.checkVisibility || e.checkVisibility({{ checkOpacity: true, checkVisibilityCSS: true }});
  const blocks = "h1, h2, h3, h4, h5, p, li, pre, td, th, blockquote, dt, dd";
  // Prose collapses to one line; <pre> keeps its lines and indentation, also
  // when it sits inside a list item or a table cell.
  const emit = (e, out) => {{
    const code = text => out.push({{ code: true, text: text.replace(/^(\s*\n)+/, "").replace(/\s+$/, "") }});
    let prose = "";
    const flush = () => {{
      const text = prose.replace(/\s+/g, " ").trim();
      if (text) out.push({{ code: false, text }});
      prose = "";
    }};
    if (e.tagName === "PRE") {{ if (e.innerText.trim()) code(e.innerText); return; }}
    if (!e.querySelector("pre")) {{ prose = e.innerText; flush(); return; }}
    for (const child of e.childNodes) {{
      if (child.nodeType === 3) prose += child.textContent;
      else if (child.nodeType !== 1 || !visible(child)) continue;
      else if (child.tagName === "PRE" || child.querySelector("pre")) {{ flush(); emit(child, out); }}
      else prose += " " + child.innerText;
    }}
    flush();
  }};
  const collect = selector => {{
    const out = [];
    const taken = new Set();
    for (const e of root ? root.querySelectorAll(selector) : []) {{
      let parent = e.parentElement, nested = false;
      while (parent && parent !== root) {{ if (taken.has(parent)) {{ nested = true; break; }} parent = parent.parentElement; }}
      const hidden = e.closest(skip);
      if (nested || (hidden && hidden !== root && root.contains(hidden)) || !visible(e)) continue;
      if (!e.innerText.trim()) continue;
      taken.add(e);
      emit(e, out);
    }}
    return out;
  }};
  let parts = collect(blocks);
  const size = list => list.reduce((sum, part) => sum + part.text.length, 0);
  if (size(parts) < 200) parts = collect(blocks + ", div:not(:has(div, p, pre, ul, ol, table, nav, header, footer, aside, form))");
  let room = 200000;
  parts = parts.filter(part => (room -= part.text.length) >= 0);
  return {{ blocked, status, url: location.href, title: document.title, date, blocks: parts }};
}})()"#
    )
}
