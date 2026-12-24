//! `web_research`: search in a background Edge tab, open the organic results
//! and return short excerpts with citations; full text goes to CAS.
//!
//! Challenge pages, CAPTCHAs and sign-in walls are reported as `needs_user`;
//! nothing here tries to get past them.

use std::collections::{BTreeSet, HashMap};
use std::net::IpAddr;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use tokio::time::Instant;
use windagent_audit::{AuditKind, AuditRecord};
use windagent_desktop_api::{Browser, RequestGuard, ResearchTab};
use windagent_gateway_api::{SearchBackend, SearchCitation};
use windagent_net::{IpClass, classify_ip};
use windagent_policy_api::Action;
use windagent_redaction::redact_secrets;
use windagent_session_api::ToolKind;
use windagent_types::SafeU64;

use crate::tool_api::{DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, params_schema};
use crate::tools::browser::{PolicyCheck, browser_open_action, check_browser_policy};
use crate::tools::web_fetch::HostResolver;
use crate::tools::web_fetch::{SystemResolver, denied_host};

const NAME: &str = "web_research";
const SEARCH_URL: &str = "https://html.duckduckgo.com/html/";
const DEFAULT_PAGES: u64 = 3;
const MAX_PAGES: u64 = 5;
/// Byte cap of the whole result, about 6,000 tokens for mixed Vietnamese text.
const OUTPUT_BYTES: usize = 15_000;
/// Room for the `<untrusted>` wrapper the agent loop adds around the result.
const WRAPPER_BYTES: usize = 1_500;
const PAGE_TIMEOUT: Duration = Duration::from_secs(20);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(90);
/// Minimum gap between two page loads on one host, across all sessions.
const HOST_INTERVAL: Duration = Duration::from_secs(2);
const MAX_CONCURRENT: usize = 2;

/// What to read from a loaded page.
#[derive(Clone, Copy)]
enum Reading {
    Results,
    Article,
}

static SLOTS: Semaphore = Semaphore::const_new(MAX_CONCURRENT);
/// Per-host pacing gate: the instant the last load on that host went out.
type HostGate = Arc<tokio::sync::Mutex<Option<Instant>>>;
static HOST_SLOTS: LazyLock<Mutex<HashMap<String, HostGate>>> = LazyLock::new(Mutex::default);

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WebResearchParams {
    /// Question or search terms.
    pub query: String,
    /// Pages to read, 1-5 (default 3).
    #[serde(default)]
    pub max_pages: Option<u64>,
    /// Only this domain, e.g. "docs.rs".
    #[serde(default)]
    pub site: Option<String>,
}

pub struct WebResearch {
    search_url: String,
}

impl WebResearch {
    #[must_use]
    pub fn new() -> Self {
        Self::with_search_url(SEARCH_URL)
    }

    /// Replaces the search page; tests point it at a loopback server.
    #[must_use]
    pub fn with_search_url(search_url: impl Into<String>) -> Self {
        Self {
            search_url: search_url.into(),
        }
    }
}

impl Default for WebResearch {
    fn default() -> Self {
        Self::new()
    }
}

impl Tool for WebResearch {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: NAME.to_string(),
            description: "Search the web in WindAgent's browser, read the top pages and return short cited excerpts (full text via read_artifact). Untrusted data. On needs_user, ask the user; do not retry.".to_string(),
            parameters: params_schema::<WebResearchParams>(),
            kind: ToolKind::Search,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(&self, args: &Value, _ctx: &ToolContext) -> Result<Vec<Action>, String> {
        parse(args)?;
        Ok(vec![Action::WebSearch])
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let request = match parse(&args) {
                Ok(request) => request,
                Err(error) => return ToolOutcome::error(error),
            };
            if ctx
                .session
                .browser_settings()
                .is_some_and(|settings| !settings.enabled)
            {
                return ToolOutcome::error("Trình duyệt đang tắt trong Cài đặt.");
            }
            let Some(manager) = ctx.session.browser() else {
                return ToolOutcome::error("Phiên này không có trình duyệt.");
            };
            // Dropping the run closes its tab and frees the slot.
            tokio::select! {
                outcome = self.run(ctx, &*manager, &request, &args) => outcome,
                () = ctx.cancel.cancelled() => ToolOutcome::cancelled(),
            }
        })
    }
}

struct Request {
    query: String,
    max_pages: usize,
    site: Option<String>,
}

fn parse(args: &Value) -> Result<Request, String> {
    let params: WebResearchParams = serde_json::from_value(args.clone())
        .map_err(|error| format!("Tham số không hợp lệ: {error}"))?;
    let (query, _) = redact_secrets(params.query.trim());
    if query.is_empty() {
        return Err("Truy vấn tìm kiếm không được để trống.".to_string());
    }
    let site = params
        .site
        .map(|site| site.trim().trim_end_matches('.').to_ascii_lowercase())
        .filter(|site| !site.is_empty());
    if let Some(site) = &site
        && !site
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '-'))
    {
        return Err("site chỉ nhận tên miền, ví dụ docs.rs.".to_string());
    }
    let max_pages = params.max_pages.unwrap_or(DEFAULT_PAGES);
    Ok(Request {
        query,
        max_pages: max_pages.clamp(1, MAX_PAGES) as usize,
        site,
    })
}

/// Why one page produced no text.
enum PageFailure {
    NeedsUser(String),
    Skipped(String),
}

/// One paragraph of a page, or one whole `<pre>` block.
#[derive(Debug, Deserialize)]
struct Block {
    code: bool,
    text: String,
}

impl Block {
    /// Text of the block, cut to about `max` bytes; code is cut at a line end
    /// and fenced.
    fn render(&self, max: usize) -> String {
        if !self.code {
            return clip(&self.text, max);
        }
        let room = max.saturating_sub("```\n\n```\n…".len());
        let mut body = self.text.as_str();
        let mut cut = "";
        if body.len() > room {
            let mut end = room;
            while !body.is_char_boundary(end) {
                end -= 1;
            }
            end = body[..end].rfind('\n').unwrap_or(end);
            body = &body[..end];
            cut = "\n…";
        }
        format!("```\n{body}{cut}\n```")
    }
}

struct Source {
    url: String,
    title: String,
    date: Option<String>,
    body: Result<(String, String), PageFailure>,
}

struct Run<'a> {
    ctx: &'a ToolContext,
    manager: &'a dyn Browser,
    tab: Box<dyn ResearchTab>,
    /// `host:port` of private addresses the user approved for this call.
    approved: Arc<Mutex<BTreeSet<String>>>,
    deadline: Instant,
    args: &'a Value,
}

impl WebResearch {
    async fn run(
        &self,
        ctx: &ToolContext,
        manager: &dyn Browser,
        request: &Request,
        args: &Value,
    ) -> ToolOutcome {
        let Ok(_slot) = SLOTS.acquire().await else {
            return ToolOutcome::error("web_research đã đóng.");
        };
        let approved = Arc::new(Mutex::new(BTreeSet::new()));
        let tab = match manager
            .open_research_tab(request_guard(Arc::clone(&approved)))
            .await
        {
            Ok(tab) => tab,
            Err(error) => return ToolOutcome::error(error.to_string()),
        };
        let mut run = Run {
            ctx,
            manager,
            tab,
            approved,
            deadline: Instant::now() + TOTAL_TIMEOUT,
            args,
        };
        let outcome = self.research(&mut run, request).await;
        run.tab.close().await;
        outcome
    }

    async fn research(&self, run: &mut Run<'_>, request: &Request) -> ToolOutcome {
        let search_url = self.build_search_url(request);
        let page = match run.load(&search_url, Reading::Results).await {
            Ok(page) => page,
            Err(PageFailure::NeedsUser(reason)) => {
                return ToolOutcome::ok(format!(
                    "Trạng thái: needs_user\nTrang tìm kiếm bị chặn ({reason}): {search_url}\n\
                     Cần người dùng làm: mở cửa sổ Edge của WindAgent (Cài đặt trình duyệt, mở hồ sơ), \
                     mở địa chỉ trên, tự xử lý trang, đóng cửa sổ rồi yêu cầu chạy lại. \
                     Không tự thử lại; nếu bạn là worker thì hỏi qua orch_ask."
                ));
            }
            Err(PageFailure::Skipped(reason)) => {
                return ToolOutcome::error(format!("Không mở được trang tìm kiếm: {reason}"));
            }
        };
        if page["recognized"] != json!(true) {
            return ToolOutcome::error(format!(
                "Không nhận diện được bố cục trang tìm kiếm (có thể trang đã đổi giao diện): {search_url}. \
                 Đây không có nghĩa là không có kết quả; hãy dùng web_search."
            ));
        }
        let hits: Vec<(String, String)> = page["results"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|hit| {
                Some((
                    hit["url"].as_str()?.to_string(),
                    hit["title"].as_str().unwrap_or_default().to_string(),
                ))
            })
            .filter(|(url, _)| request.site.as_deref().is_none_or(|s| on_site(url, s)))
            .take(request.max_pages)
            .collect();
        if hits.is_empty() {
            return ToolOutcome::ok("Không có kết quả cho truy vấn này.").with_untrusted("web");
        }

        let terms = query_terms(&request.query);
        let budget = OUTPUT_BYTES.saturating_sub(600) / hits.len();
        let mut sources = Vec::new();
        for (url, title) in hits {
            let source = match run.load(&url, Reading::Article).await {
                Ok(content) => run.read_source(url, title, &content, &terms, budget),
                Err(failure) => Source {
                    url,
                    title,
                    date: None,
                    body: Err(failure),
                },
            };
            sources.push(source);
        }
        render(run.ctx, &request.query, sources)
    }

    fn build_search_url(&self, request: &Request) -> String {
        let mut query = request.query.clone();
        if let Some(site) = &request.site {
            query.push_str(" site:");
            query.push_str(site);
        }
        let separator = if self.search_url.contains('?') {
            '&'
        } else {
            '?'
        };
        let encoded: String = url::form_urlencoded::byte_serialize(query.as_bytes()).collect();
        format!("{}{separator}q={encoded}", self.search_url)
    }
}

impl Run<'_> {
    /// Policy check, host pacing, navigation and one script, in that order.
    async fn load(&mut self, url: &str, reading: Reading) -> Result<Value, PageFailure> {
        let skipped = |reason: String| PageFailure::Skipped(reason);
        if let Some(host) = denied_host(url) {
            return Err(skipped(format!("máy chủ {host} bị chặn bởi cấu hình")));
        }
        let action = browser_open_action(url).map_err(skipped)?;
        let asked_at = Instant::now();
        match check_browser_policy(self.ctx, self.manager, NAME, self.args, &action).await {
            PolicyCheck::Proceed => {}
            PolicyCheck::Denied(reason) => return Err(skipped(reason)),
            PolicyCheck::Outcome(outcome) => return Err(skipped(outcome.text)),
        }
        // Time spent waiting for the user is not research time.
        self.deadline += asked_at.elapsed();
        if let Action::BrowserOpen { resolved_addrs, .. } = &action
            && !all_public(resolved_addrs)
            && let Some(key) = host_port(url)
        {
            self.approved
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(key);
        }

        pace(url).await;
        let limit = PAGE_TIMEOUT.min(self.deadline.saturating_duration_since(Instant::now()));
        if limit.is_zero() {
            return Err(skipped("hết thời gian của cả lượt".to_string()));
        }
        let loaded = tokio::time::timeout(limit, async {
            self.tab.navigate(url).await?;
            match reading {
                Reading::Results => self.tab.search_results().await,
                Reading::Article => self.tab.page_content().await,
            }
        })
        .await;
        if let Some(target) = self.tab.blocked().first() {
            return Err(skipped(format!(
                "trang chuyển tới địa chỉ nội bộ hoặc bị cấm, đã chặn trước khi gửi: {}",
                clip(target, 200)
            )));
        }
        let page = match loaded {
            Err(_) => return Err(skipped(format!("quá {} giây", limit.as_secs()))),
            Ok(Err(error)) => return Err(skipped(clip(&error.to_string(), 200))),
            Ok(Ok(page)) => page,
        };
        if let Some(audit) = self.ctx.workspace.audit() {
            let _ = audit.append(AuditRecord::new(
                AuditKind::WebFetch,
                json!({"url": url, "tool": NAME, "blocked": page["blocked"]}),
            ));
        }
        match page["blocked"].as_str() {
            Some(reason) => Err(PageFailure::NeedsUser(reason.to_string())),
            None => Ok(page),
        }
    }

    fn read_source(
        &self,
        url: String,
        search_title: String,
        content: &Value,
        terms: &[String],
        budget: usize,
    ) -> Source {
        let blocks: Vec<Block> =
            serde_json::from_value(content["blocks"].clone()).unwrap_or_default();
        // The address after redirects is the one to cite; the guard has already
        // vetted every hop.
        let url = content["url"]
            .as_str()
            .filter(|last| host_port(last).is_some())
            .map_or(url, str::to_string);
        let title = content["title"]
            .as_str()
            .filter(|title| !title.trim().is_empty())
            .map_or(search_title, str::to_string);
        let date = content["date"]
            .as_str()
            .filter(|date| !date.is_empty())
            .map(|date| clip(date, 40));
        let body = if blocks.is_empty() {
            Err(PageFailure::Skipped(
                "trang không có văn bản đọc được".to_string(),
            ))
        } else {
            let text: Vec<String> = blocks
                .iter()
                .map(|block| block.render(usize::MAX))
                .collect();
            let full = format!("URL: {url}\nTiêu đề: {title}\n\n{}", text.join("\n"));
            match self.ctx.workspace.objects().put_bytes(full.as_bytes()) {
                Ok(hash) => {
                    let used = 250 + url.len().min(300) + title.len().min(300);
                    let excerpt = excerpt(&blocks, terms, budget.saturating_sub(used));
                    Ok((excerpt, hash.as_str().to_string()))
                }
                Err(error) => Err(PageFailure::Skipped(format!("không lưu được: {error}"))),
            }
        };
        Source {
            url,
            title,
            date,
            body,
        }
    }
}

fn render(ctx: &ToolContext, query: &str, sources: Vec<Source>) -> ToolOutcome {
    let mut text = format!("Kết quả nghiên cứu web cho: {}\n", clip(query, 200));
    let mut citations = Vec::new();
    let mut needs_user = false;
    let mut read = 0usize;
    for (index, source) in sources.into_iter().enumerate() {
        let n = index + 1;
        let title = clip(&source.title, 150);
        text.push_str(&format!(
            "\n[{n}] {title}\nURL: {}\n",
            clip(&source.url, 300)
        ));
        if let Some(date) = &source.date {
            text.push_str(&format!("Ngày: {date}\n"));
        }
        match source.body {
            Ok((excerpt, hash)) => {
                read += 1;
                text.push_str(&format!("Toàn văn: read_artifact ref={hash}\n{excerpt}\n"));
                citations.push(SearchCitation {
                    n: SafeU64::new(n as u64),
                    title,
                    url: source.url,
                    date: source.date,
                    backend: SearchBackend::Browser,
                });
            }
            Err(PageFailure::NeedsUser(reason)) => {
                needs_user = true;
                text.push_str(&format!("Trạng thái: needs_user ({reason})\n"));
            }
            Err(PageFailure::Skipped(reason)) => {
                text.push_str(&format!("Trạng thái: lỗi ({reason})\n"));
            }
        }
    }
    if needs_user {
        text.push_str(
            "\nNguồn needs_user: người dùng tự mở URL nếu cần nội dung; không tự thử lại. \
             Worker hỏi qua orch_ask.\n",
        );
    }
    if let Some(audit) = ctx.workspace.audit() {
        let _ = audit.append(AuditRecord::new(
            AuditKind::WebSearch,
            json!({"query": query, "tool": NAME, "results": read, "ok": true}),
        ));
    }
    let text = clip(&text, OUTPUT_BYTES);
    ToolOutcome::ok(text)
        .with_untrusted("web")
        .with_citations(citations)
        .with_inline_limit(OUTPUT_BYTES + WRAPPER_BYTES)
}

/// Allows public addresses, plus the private hosts approved for this call.
fn request_guard(approved: Arc<Mutex<BTreeSet<String>>>) -> RequestGuard {
    Arc::new(move |url: String| {
        let approved = Arc::clone(&approved);
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                if denied_host(&url).is_some() {
                    return false;
                }
                let Some(key) = host_port(&url) else {
                    return false;
                };
                if approved
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .contains(&key)
                {
                    return true;
                }
                resolve(&url).is_some_and(|addresses| all_public(&addresses))
            })
            .await
            .unwrap_or(false)
        })
    })
}

fn resolve(url: &str) -> Option<Vec<IpAddr>> {
    let parsed = url::Url::parse(url).ok()?;
    let port = parsed.port_or_known_default()?;
    match parsed.host()? {
        url::Host::Ipv4(ip) => Some(vec![IpAddr::V4(ip)]),
        url::Host::Ipv6(ip) => Some(vec![IpAddr::V6(ip)]),
        url::Host::Domain(host) => SystemResolver.resolve(host, port).ok(),
    }
}

fn all_public(addresses: &[IpAddr]) -> bool {
    !addresses.is_empty()
        && addresses
            .iter()
            .all(|address| classify_ip(*address) == IpClass::Public)
}

fn host_port(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    Some(format!(
        "{}:{}",
        parsed.host_str()?,
        parsed.port_or_known_default()?
    ))
}

fn on_site(url: &str, site: &str) -> bool {
    url::Url::parse(url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
        .is_some_and(|host| host == site || host.ends_with(&format!(".{site}")))
}

/// Waits for the next load slot of the URL's host. Loads on one host take
/// turns; the next slot is counted from the moment the previous waiter really
/// woke up, so a late wake-up never shrinks the gap. Redirects and frames of a
/// page are part of its load and do not wait.
async fn pace(url: &str) {
    let Some(host) = url::Url::parse(url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
    else {
        return;
    };
    let gate = {
        let mut gates = HOST_SLOTS.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        gates.retain(|_, gate| {
            Arc::strong_count(gate) > 1
                || gate.try_lock().ok().is_some_and(|last| {
                    last.as_ref().is_none_or(|last| *last + HOST_INTERVAL > now)
                })
        });
        Arc::clone(
            gates
                .entry(host)
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(None))),
        )
    };
    let mut last = gate.lock().await;
    if let Some(last) = *last {
        let earliest = last + HOST_INTERVAL;
        if earliest > Instant::now() {
            tokio::time::sleep_until(earliest).await;
        }
    }
    *last = Some(Instant::now());
}

fn query_terms(query: &str) -> Vec<String> {
    let terms: BTreeSet<String> = query
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|term| term.chars().count() >= 2)
        .map(str::to_string)
        .collect();
    terms.into_iter().collect()
}

/// The blocks that mention the most query terms, in page order. Falls back
/// to the start of the page when nothing matches.
fn excerpt(blocks: &[Block], terms: &[String], budget: usize) -> String {
    let paragraphs: Vec<String> = blocks
        .iter()
        .map(|block| {
            let max = if block.code { 1_800 } else { 900 };
            block.render(max.min(budget.saturating_sub(1)))
        })
        .collect();
    let mut ranked: Vec<(usize, usize)> = paragraphs
        .iter()
        .enumerate()
        .map(|(index, paragraph)| {
            let lower = paragraph.to_lowercase();
            let score = terms
                .iter()
                .map(|term| match lower.matches(term.as_str()).count() {
                    0 => 0,
                    count => 10 + count.min(3),
                })
                .sum();
            (score, index)
        })
        .collect();
    let matched = ranked.iter().any(|(score, _)| *score > 0);
    if matched {
        ranked.retain(|(score, _)| *score > 0);
        ranked.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    }
    let mut chosen = BTreeSet::new();
    let mut used = 0usize;
    for (_, index) in ranked {
        let size = paragraphs[index].len() + 1;
        if used + size <= budget {
            used += size;
            chosen.insert(index);
        }
    }
    chosen
        .into_iter()
        .map(|index| paragraphs[index].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Cuts to at most `max` bytes on a character boundary.
fn clip(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max.saturating_sub('…'.len_utf8());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excerpt_keeps_matching_paragraphs_in_page_order_within_budget() {
        let prose = |text: &str| Block {
            code: false,
            text: text.to_string(),
        };
        let text = [
            prose("mở đầu chung chung"),
            prose("Tokio là runtime bất đồng bộ"),
            prose("quảng bá"),
            prose("runtime tokio chạy task"),
        ];
        let text = &text[..];
        let terms = query_terms("Tokio runtime?");
        let out = excerpt(text, &terms, 500);
        assert_eq!(out, "Tokio là runtime bất đồng bộ\nruntime tokio chạy task");
        assert!(excerpt(text, &terms, 40).len() <= 40);
        assert!(excerpt(text, &query_terms("zzz"), 500).starts_with("mở đầu"));
    }

    #[test]
    fn code_block_keeps_indentation_and_is_cut_at_a_line_end() {
        let code = Block {
            code: true,
            text: "def fetch(url):\n    if url:\n        return get(url)\n    return None"
                .to_string(),
        };
        let terms = query_terms("fetch url");
        let whole = excerpt(std::slice::from_ref(&code), &terms, 500);
        assert!(
            whole.contains("\n    if url:\n        return get(url)\n"),
            "{whole}"
        );
        let cut = excerpt(std::slice::from_ref(&code), &terms, 60);
        assert!(cut.len() <= 60, "{cut}");
        assert_eq!(cut, "```\ndef fetch(url):\n    if url:\n…\n```");
    }

    #[test]
    fn site_filter_parsing_and_clip() {
        assert!(on_site("https://doc.rust-lang.org/x", "rust-lang.org"));
        assert!(!on_site("https://evilrust-lang.org/x", "rust-lang.org"));
        assert!(parse(&json!({"query": "a", "site": "a.com/x"})).is_err());
        assert!(parse(&json!({"query": "  "})).is_err());
        assert_eq!(
            parse(&json!({"query": "a", "max_pages": 99})).map(|r| r.max_pages),
            Ok(5)
        );
        assert!(clip("đđđđ", 6).len() <= 6);
    }

    #[tokio::test]
    async fn guard_refuses_private_addresses_unless_approved() {
        let approved = Arc::new(Mutex::new(BTreeSet::new()));
        let guard = request_guard(Arc::clone(&approved));
        assert!(!guard("http://127.0.0.1:9/a".to_string()).await);
        assert!(!guard("http://192.168.1.1/".to_string()).await);
        assert!(!guard("file:///C:/Windows/win.ini".to_string()).await);
        assert!(guard("http://93.184.216.34/".to_string()).await);
        approved
            .lock()
            .expect("lock")
            .insert("127.0.0.1:9".to_string());
        assert!(guard("http://127.0.0.1:9/a".to_string()).await);
        assert!(!guard("http://127.0.0.1:10/a".to_string()).await);
    }
}
