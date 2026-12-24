//! `web_fetch`: one URL as text, with SSRF checks on every resolved address
//! (API-G3-010, SEC-G3-009).
//!
//! DNS is resolved before the policy decision; the connection is then pinned
//! to the vetted address, so a DNS rebind cannot swap it after the check.
//! Redirects are followed manually (at most five) and re-validated hop by hop.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a resolved host stays pinned before it is looked up again.
const DNS_CACHE_TTL: Duration = Duration::from_secs(60);
const DNS_CACHE_MAX_ENTRIES: usize = 128;

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use windagent_net::{IpClass, classify_ip};
use windagent_policy_api::Action;
use windagent_session_api::ToolKind;

use windagent_agent_api::tool::ApproveOutcome;
use windagent_agent_api::tool::{
    DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, params_schema,
};

pub const MAX_BYTES: u64 = 2 * 1024 * 1024;
pub const TIME_LIMIT: Duration = Duration::from_secs(30);
pub const MAX_REDIRECTS: usize = 5;

/// Resolves a host name. Replaceable in tests so a fake public name can map to
/// loopback and exercise the per-hop re-check.
pub trait HostResolver: Send + Sync {
    fn resolve(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, String>;
}

/// System resolver (blocking; DNS happens before the policy decision).
pub struct SystemResolver;

impl HostResolver for SystemResolver {
    fn resolve(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, String> {
        use std::net::ToSocketAddrs;
        let lookup = || (host, port).to_socket_addrs();
        // A slow DNS answer must not stall the other tasks of a multi-thread
        // runtime; `block_in_place` is unavailable on a current-thread one.
        let resolved = match tokio::runtime::Handle::try_current() {
            Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
                tokio::task::block_in_place(lookup)
            }
            _ => lookup(),
        };
        let addresses: Vec<IpAddr> = resolved
            .map_err(|error| format!("không phân giải được {host}: {error}"))?
            .map(|address| address.ip())
            .collect();
        if addresses.is_empty() {
            return Err(format!("không phân giải được {host}"));
        }
        Ok(addresses)
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WebFetchParams {
    /// Absolute http or https URL.
    pub url: String,
    /// Maximum body bytes to read; capped at 2 MiB.
    #[serde(default)]
    pub max_bytes: Option<u64>,
}

pub struct WebFetch {
    resolver: Arc<dyn HostResolver>,
    resolved: Mutex<HashMap<String, (Vec<IpAddr>, Instant)>>,
}

impl WebFetch {
    #[must_use]
    pub fn new() -> Self {
        Self::with_resolver(Arc::new(SystemResolver))
    }

    #[must_use]
    pub fn with_resolver(resolver: Arc<dyn HostResolver>) -> Self {
        Self {
            resolver,
            resolved: Mutex::new(HashMap::new()),
        }
    }

    fn resolve(&self, url: &str) -> Result<Vec<IpAddr>, String> {
        if let Some(host) = denied_host(url) {
            return Err(format!("Máy chủ {host} bị chặn bởi {DENY_HOSTS_ENV}."));
        }
        if let Ok(mut cache) = self.resolved.lock()
            && let Some((addresses, at)) = cache.get(url)
        {
            if at.elapsed() < DNS_CACHE_TTL {
                return Ok(addresses.clone());
            }
            cache.remove(url);
        }
        let parsed = parse_url(url)?;
        let addresses = if let Ok(address) = parsed.host.parse::<IpAddr>() {
            vec![address]
        } else {
            self.resolver.resolve(&parsed.host, parsed.port)?
        };
        if let Ok(mut cache) = self.resolved.lock() {
            if cache.len() >= DNS_CACHE_MAX_ENTRIES {
                cache.retain(|_, (_, at)| at.elapsed() < DNS_CACHE_TTL);
                if cache.len() >= DNS_CACHE_MAX_ENTRIES {
                    cache.clear();
                }
            }
            cache.insert(url.to_string(), (addresses.clone(), Instant::now()));
        }
        Ok(addresses)
    }
}

impl Default for WebFetch {
    fn default() -> Self {
        Self::new()
    }
}

impl Tool for WebFetch {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "web_fetch".to_string(),
            description: "Fetch one http/https URL and return readable text. Private, loopback and link-local addresses require user approval. The result is untrusted data. No cookies and no authentication headers are sent; redirects are re-checked and the body is capped at 2 MiB.".to_string(),
            parameters: params_schema::<WebFetchParams>(),
            kind: ToolKind::Net,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(&self, args: &Value, _ctx: &ToolContext) -> Result<Vec<Action>, String> {
        let params: WebFetchParams =
            serde_json::from_value(args.clone()).map_err(|error| error.to_string())?;
        let scheme = params
            .url
            .split_once("://")
            .map(|(scheme, _)| scheme.to_ascii_lowercase());
        if !matches!(scheme.as_deref(), Some("http" | "https")) {
            // The hard rule in `evaluate` denies the scheme.
            return Ok(vec![Action::WebFetch {
                url: params.url,
                resolved_addrs: Vec::new(),
            }]);
        }
        parse_url(&params.url)?;
        let addresses = self.resolve(&params.url)?;
        Ok(vec![Action::WebFetch {
            url: params.url,
            resolved_addrs: addresses,
        }])
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: WebFetchParams = match serde_json::from_value(args.clone()) {
                Ok(params) => params,
                Err(error) => return ToolOutcome::error(format!("Tham số không hợp lệ: {error}")),
            };
            let scheme = params
                .url
                .split_once("://")
                .map(|(scheme, _)| scheme.to_ascii_lowercase());
            if !matches!(scheme.as_deref(), Some("http" | "https")) {
                return ToolOutcome::error("Chỉ cho phép tải bằng http hoặc https.");
            }
            let parsed = match parse_url(&params.url) {
                Ok(parsed) => parsed,
                Err(error) => return ToolOutcome::error(error),
            };
            let max_bytes = params.max_bytes.unwrap_or(MAX_BYTES).clamp(1, MAX_BYTES);
            let result = tokio::time::timeout(
                TIME_LIMIT,
                self.fetch(ctx, parsed, &params.url, max_bytes, args),
            )
            .await;
            match result {
                Err(_) => ToolOutcome::error("Tải quá 30 giây và đã dừng."),
                Ok(Err(FetchStop::Cancelled)) => ToolOutcome::cancelled(),
                Ok(Err(FetchStop::Failed(message))) => ToolOutcome::error(message),
                Ok(Ok(fetched)) => {
                    if let Some(audit) = ctx.workspace.audit() {
                        let _ = audit.append(windagent_audit::AuditRecord::new(
                            windagent_audit::AuditKind::WebFetch,
                            serde_json::json!({
                                "url": params.url,
                                "final_url": fetched.final_url,
                                "status": fetched.status,
                                "bytes": fetched.bytes,
                            }),
                        ));
                    }
                    ToolOutcome::ok(fetched.text)
                        .with_untrusted("web")
                        .with_untrusted_url(fetched.final_url)
                }
            }
        })
    }
}

enum FetchStop {
    Failed(String),
    Cancelled,
}

struct Fetched {
    text: String,
    final_url: String,
    status: u16,
    bytes: u64,
}

impl WebFetch {
    async fn fetch(
        &self,
        ctx: &ToolContext,
        mut parsed: ParsedUrl,
        original_url: &str,
        max_bytes: u64,
        tool_args: Value,
    ) -> Result<Fetched, FetchStop> {
        let mut url = original_url.to_string();
        for hop in 0..=MAX_REDIRECTS {
            let addresses = self.resolve(&url).map_err(FetchStop::Failed)?;
            if addresses
                .iter()
                .any(|address| !matches!(classify_ip(*address), IpClass::Public))
            {
                // The loop already asked for the first URL; a redirect to a
                // non-public address always asks again.
                if hop > 0 || !ctx.network_approved {
                    if ctx.cancel.is_cancelled() {
                        return Err(FetchStop::Cancelled);
                    }
                    let outcome = ctx
                        .session
                        .approve_action(
                            "web_fetch",
                            &tool_args,
                            &ctx.tool_call_id,
                            &ctx.turn_id,
                            &Action::WebFetch {
                                url: url.clone(),
                                resolved_addrs: addresses.clone(),
                            },
                            &ctx.cancel,
                        )
                        .await
                        .map_err(|error| FetchStop::Failed(error.to_string()))?;
                    match outcome {
                        ApproveOutcome::Allow => {}
                        ApproveOutcome::Deny(reason) => {
                            return Err(FetchStop::Failed(format!("Bị chặn: {reason}")));
                        }
                        ApproveOutcome::Cancelled => return Err(FetchStop::Cancelled),
                    }
                }
            }

            let mut builder = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .user_agent(format!("WindAgent/{}", env!("CARGO_PKG_VERSION")))
                .timeout(TIME_LIMIT)
                .no_proxy();
            if parsed.host.parse::<IpAddr>().is_err()
                && let Some(address) = addresses.first()
            {
                builder = builder.resolve(&parsed.host, SocketAddr::new(*address, parsed.port));
            }
            let client = builder
                .build()
                .map_err(|error| FetchStop::Failed(error.to_string()))?;
            let request = client.get(&url);
            let response = tokio::select! {
                result = request.send() => result.map_err(|error| FetchStop::Failed(error.to_string())),
                () = ctx.cancel.cancelled() => Err(FetchStop::Cancelled),
            }?;

            let status = response.status().as_u16();
            let mut response = response;
            if matches!(status, 301 | 302 | 303 | 307 | 308)
                && let Some(location) = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_string)
            {
                if hop == MAX_REDIRECTS {
                    return Err(FetchStop::Failed(
                        "Quá 5 lần chuyển hướng liên tiếp.".to_string(),
                    ));
                }
                drop(response);
                let next = join_url(&parsed, &location).map_err(FetchStop::Failed)?;
                parsed = parse_url(&next).map_err(FetchStop::Failed)?;
                url = next;
                continue;
            }

            let content_type = response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .unwrap_or("")
                .to_ascii_lowercase();
            let mut body = Vec::new();
            let mut truncated = false;
            let mut bytes = 0u64;
            loop {
                let chunk = tokio::select! {
                    result = response.chunk() => result,
                    () = ctx.cancel.cancelled() => return Err(FetchStop::Cancelled),
                };
                let chunk = match chunk {
                    Ok(Some(chunk)) => chunk,
                    Ok(None) => break,
                    Err(error) => return Err(FetchStop::Failed(error.to_string())),
                };
                bytes = bytes.saturating_add(chunk.len() as u64);
                let room = max_bytes.saturating_sub(body.len() as u64) as usize;
                if chunk.len() > room {
                    body.extend_from_slice(&chunk[..room]);
                    truncated = true;
                    break;
                }
                body.extend_from_slice(&chunk);
            }

            let raw = String::from_utf8_lossy(&body).into_owned();
            let readable = if content_type.contains("text/html") {
                html_to_text(&raw)
            } else if content_type.starts_with("text/")
                || content_type.contains("json")
                || content_type.contains("xml")
            {
                raw
            } else {
                String::new()
            };
            let mut text = String::new();
            text.push_str(&format!(
                "URL cuối: {url}\nHTTP: {status}\nSố byte đã đọc: {bytes}\n"
            ));
            if truncated {
                text.push_str(&format!(
                    "[đã cắt ở {max_bytes} byte; còn dữ liệu chưa đọc]\n"
                ));
            }
            if readable.is_empty() {
                let content_type = if content_type.is_empty() {
                    "không rõ"
                } else {
                    &content_type
                };
                text.push_str(&format!(
                    "[nội dung không phải văn bản: {content_type}; chỉ trả siêu dữ liệu]"
                ));
            } else {
                text.push_str("--- nội dung ---\n");
                text.push_str(&readable);
            }
            return Ok(Fetched {
                text,
                final_url: url,
                status,
                bytes,
            });
        }
        Err(FetchStop::Failed("Quá nhiều lần chuyển hướng.".to_string()))
    }
}

#[derive(Debug, Clone)]
struct ParsedUrl {
    scheme: String,
    host: String,
    port: u16,
    path: String,
}

/// Comma-separated host suffixes the fetch tool refuses (for audited benchmark runs, where the
/// upstream fix must stay unreachable). Unset means no restriction.
pub const DENY_HOSTS_ENV: &str = "WINDAGENT_WEB_DENY_HOSTS";

pub(crate) fn denied_host(url: &str) -> Option<String> {
    host_in_list(&std::env::var(DENY_HOSTS_ENV).ok()?, url)
}

fn host_in_list(list: &str, url: &str) -> Option<String> {
    let host = parse_url(url).ok()?.host.to_ascii_lowercase();
    let host = host.trim_end_matches('.');
    list.split(',')
        .map(|entry| entry.trim().to_ascii_lowercase())
        .filter(|entry| !entry.is_empty())
        .any(|entry| host == entry || host.ends_with(&format!(".{entry}")))
        .then(|| host.to_string())
}

fn parse_url(input: &str) -> Result<ParsedUrl, String> {
    let input = input.trim();
    let (scheme, rest) = input
        .split_once("://")
        .ok_or_else(|| format!("URL không hợp lệ: {input}"))?;
    let scheme = scheme.to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https") {
        return Err(format!("Chỉ cho phép tải bằng http hoặc https: {input}"));
    }
    if scheme.is_empty()
        || !scheme.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '+' | '-' | '.')
        })
    {
        return Err(format!("URL không hợp lệ: {input}"));
    }
    let (authority, path) = match rest.find(['/', '?', '#']) {
        Some(index) => (&rest[..index], rest[index..].to_string()),
        None => (rest, "/".to_string()),
    };
    if authority.is_empty() || authority.contains('@') {
        return Err("URL không được chứa thông tin đăng nhập.".to_string());
    }
    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        let end = stripped
            .find(']')
            .ok_or_else(|| format!("URL không hợp lệ: {input}"))?;
        let host = stripped[..end].to_string();
        let rest = &stripped[end + 1..];
        let port = rest
            .strip_prefix(':')
            .map(str::parse::<u16>)
            .transpose()
            .map_err(|_| format!("Cổng không hợp lệ: {input}"))?;
        (host, port)
    } else if let Some((host, port)) = authority.rsplit_once(':')
        && port.chars().all(|character| character.is_ascii_digit())
    {
        (
            host.to_string(),
            Some(
                port.parse::<u16>()
                    .map_err(|_| format!("Cổng không hợp lệ: {input}"))?,
            ),
        )
    } else {
        (authority.to_string(), None)
    };
    if host.is_empty() {
        return Err(format!("URL không có host: {input}"));
    }
    let port = port.unwrap_or(if scheme == "https" { 443 } else { 80 });
    let path = if path.is_empty() {
        "/".to_string()
    } else {
        path
    };
    Ok(ParsedUrl {
        scheme,
        host,
        port,
        path,
    })
}

fn join_url(base: &ParsedUrl, location: &str) -> Result<String, String> {
    let location = location.trim();
    if location.contains("://") {
        return Ok(location.to_string());
    }
    let authority = if base.port == if base.scheme == "https" { 443 } else { 80 } {
        base.host.clone()
    } else if base.host.contains(':') {
        format!("[{}]:{}", base.host, base.port)
    } else {
        format!("{}:{}", base.host, base.port)
    };
    if let Some(absolute) = location.strip_prefix("//") {
        return Ok(format!("{}://{absolute}", base.scheme));
    }
    if location.starts_with('/') {
        return Ok(format!("{}://{authority}{location}", base.scheme));
    }
    if location.starts_with('?') {
        let path = base.path.split('?').next().unwrap_or("/");
        return Ok(format!("{}://{authority}{path}{location}", base.scheme));
    }
    let directory = match base.path.rfind('/') {
        Some(index) => &base.path[..=index],
        None => "/",
    };
    Ok(format!(
        "{}://{authority}{directory}{location}",
        base.scheme
    ))
}

/// Minimal readable-text conversion: removes script/style/tags, keeps headings
/// and link targets, and collapses whitespace. Not a full HTML parser; enough
/// for the model-facing text of one page (SEC-G3-009).
pub fn html_to_text(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let bytes = html.as_bytes();
    let mut out = String::new();
    let mut index = 0usize;
    let mut link: Option<String> = None;
    while index < bytes.len() {
        let character = html[index..].chars().next().unwrap_or('\0');
        if character != '<' {
            let end = html[index..]
                .find('<')
                .map(|offset| index + offset)
                .unwrap_or(html.len());
            let text = &html[index..end];
            if link.is_some() || !text.trim().is_empty() {
                out.push_str(text);
            }
            index = end;
            continue;
        }
        let Some(close) = html[index..].find('>').map(|offset| index + offset) else {
            break;
        };
        let raw_tag = &html[index + 1..close];
        let tag = &lower[index + 1..close];
        let name: String = tag
            .chars()
            .take_while(|character| character.is_ascii_alphanumeric() || *character == '/')
            .collect();
        if name == "script" || name == "style" || name == "noscript" || name == "head" {
            let end_tag = format!("</{name}");
            if let Some(end) = lower[close..].find(&end_tag) {
                index = close + end + end_tag.len();
                // Skip the rest of the end tag.
                index = html[index..]
                    .find('>')
                    .map(|offset| index + offset + 1)
                    .unwrap_or(index);
                continue;
            }
        }
        if name == "a" && !name.starts_with('/') {
            if let Some(href) = href_of(raw_tag) {
                link = Some(href);
            }
        } else if name == "/a" {
            if let Some(href) = link.take() {
                let label = out.trim_end().to_string();
                if !label.is_empty() {
                    out.push_str(" (");
                    out.push_str(&href);
                    out.push(')');
                }
            }
        } else if let Some(level) = heading_level(&name) {
            out.push('\n');
            out.push_str(&"#".repeat(level));
            out.push(' ');
        } else if is_block_tag(&name) || name == "br" || name == "br/" {
            out.push('\n');
        } else if name == "li" {
            out.push_str("\n- ");
        } else if name == "td" || name == "th" {
            out.push_str(" | ");
        }
        index = close + 1;
    }
    let decoded = decode_entities(&out);
    let mut lines: Vec<String> = decoded
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    // Trim blank runs but keep a single blank line between blocks.
    let mut text = String::new();
    let mut blank = 0usize;
    for line in lines.drain(..) {
        if line.is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        text.push_str(line.trim_end());
        text.push('\n');
    }
    text.trim().to_string()
}

fn is_block_tag(name: &str) -> bool {
    matches!(
        name,
        "p" | "/p"
            | "div"
            | "/div"
            | "section"
            | "/section"
            | "article"
            | "/article"
            | "header"
            | "/header"
            | "footer"
            | "/footer"
            | "ul"
            | "/ul"
            | "ol"
            | "/ol"
            | "table"
            | "/table"
            | "tr"
            | "/tr"
            | "blockquote"
            | "/blockquote"
            | "pre"
            | "/pre"
            | "h1"
            | "/h1"
            | "h2"
            | "/h2"
            | "h3"
            | "/h3"
            | "h4"
            | "/h4"
            | "h5"
            | "/h5"
            | "h6"
            | "/h6"
    )
}

fn heading_level(name: &str) -> Option<usize> {
    let digits = name.strip_prefix('h')?;
    if digits.len() == 1 {
        digits
            .parse::<usize>()
            .ok()
            .filter(|level| (1..=6).contains(level))
    } else {
        None
    }
}

fn href_of(tag: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let start = lower.find("href")?;
    let rest = &tag[start + 4..];
    let rest = rest.trim_start();
    let rest = rest.strip_prefix('=')?.trim_start();
    let rest = rest
        .strip_prefix('"')
        .or_else(|| rest.strip_prefix('\''))
        .unwrap_or(rest);
    let end = rest.find(['"', '\'', ' ', '>']).unwrap_or(rest.len());
    Some(rest[..end].to_string())
}

fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        let after = &rest[start..];
        let Some(end) = after.find(';') else {
            out.push_str(after);
            return out;
        };
        let entity = &after[1..end];
        let decoded = match entity.to_ascii_lowercase().as_str() {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "#39" => Some('\''),
            "nbsp" => Some(' '),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| {
                    entity
                        .strip_prefix('#')
                        .and_then(|digits| digits.parse::<u32>().ok())
                })
                .and_then(char::from_u32),
        };
        match decoded {
            Some(character) => out.push(character),
            None => out.push_str(&after[..=end]),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_conversion_strips_scripts_keeps_headings_and_links() {
        let html = "<html><head><title>T</title><style>p{color:red}</style></head><body>\
            <h1>Tiêu đề</h1><p>Xin chào <a href=\"https://example.com/a\">liên kết</a>.</p>\
            <script>alert('x')</script><ul><li>một</li><li>hai &amp; ba</li></ul></body></html>";
        let text = html_to_text(html);
        assert!(text.contains("# Tiêu đề"), "{text}");
        assert!(text.contains("liên kết (https://example.com/a)"), "{text}");
        assert!(text.contains("- một"), "{text}");
        assert!(text.contains("hai & ba"), "{text}");
        assert!(!text.contains("alert"), "{text}");
        assert!(!text.contains("color:red"), "{text}");
    }

    #[test]
    fn deny_list_matches_host_and_subdomains_only() {
        let list = "github.com, gitlab.com";
        assert!(super::host_in_list(list, "https://github.com/a/b").is_some());
        assert!(super::host_in_list(list, "https://raw.GitHub.com./x").is_some());
        assert!(super::host_in_list(list, "https://notgithub.com/x").is_none());
        assert!(super::host_in_list("", "https://github.com/x").is_none());
    }

    #[test]
    fn url_parsing_and_relative_redirects() {
        let parsed = parse_url("https://example.com:8443/a/b?x=1").expect("url");
        assert_eq!(parsed.host, "example.com");
        assert_eq!(parsed.port, 8443);
        assert_eq!(
            join_url(&parsed, "/c").expect("join"),
            "https://example.com:8443/c"
        );
        assert_eq!(
            join_url(&parsed, "d").expect("join"),
            "https://example.com:8443/a/d"
        );
        assert!(parse_url("https://user:pass@example.com/").is_err());
        assert!(parse_url("file:///C:/x").is_err());
        assert!(parse_url("http://[::1]:8080/").is_ok());
    }
}
