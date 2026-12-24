//! MCP client transports (supervised stdio + streamable HTTP) built on
//! `rmcp` 3.12.x with `ClientLifecycleMode::Auto` (DES-G5-106, ADR-G5-003).

use std::{
    collections::HashMap,
    fs::File,
    io::{self, Read as _, Write as _},
    net::{IpAddr, SocketAddr},
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};

use reqwest::header::{AUTHORIZATION, HeaderName, HeaderValue};
use rmcp::{
    ClientHandler, RoleClient,
    model::{
        CallToolResult, ClientCapabilities, ClientConfig, ContentBlock, Implementation,
        ProtocolVersion, ResourceContents,
    },
    service::{ClientLifecycleMode, RunningService, serve_client_with_lifecycle},
    transport::{
        StreamableHttpClientTransport, async_rw::AsyncRwTransport,
        streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    sync::mpsc,
};
use windagent_extension_api::{McpTimeouts, McpVarRef};
use windagent_redaction::redact_secrets;

use super::{
    credentials::{ConnectorCredentialScope, McpCredentialStore},
    net::resolve_mcp_url_for_connect,
};

/// Default startup / handshake timeout (DES-G5-106, ADR-G5-003).
pub const MCP_START_TIMEOUT_MS: u64 = 30_000;
/// Default tool catalog fetch timeout (DES-G5-106, ADR-G5-003).
pub const MCP_CATALOG_TIMEOUT_MS: u64 = 30_000;
/// Default tool invocation timeout (DES-G5-106, ADR-G5-003).
pub const MCP_TOOL_TIMEOUT_MS: u64 = 300_000;

/// Safety ceiling for the text rendered from one MCP tool call. Output below
/// it goes through the normal inline/`content_ref` path; beyond it the text is
/// cut and ends with a truncation note.
pub const MAX_MCP_RESULT_BYTES: usize = 32 * 1024 * 1024;

/// Chunks buffered between the stdout reader thread and the transport. When
/// full, the reader thread blocks so the OS pipe applies backpressure.
const STDOUT_CHANNEL_CHUNKS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedMcpTimeouts {
    pub start: Duration,
    pub catalog: Duration,
    pub tool: Duration,
}

#[must_use]
pub fn resolve_timeouts(overrides: Option<&McpTimeouts>) -> ResolvedMcpTimeouts {
    let start_ms = overrides
        .and_then(|t| t.start_ms)
        .map(|v| v.get().max(100))
        .unwrap_or(MCP_START_TIMEOUT_MS);
    let catalog_ms = overrides
        .and_then(|t| t.catalog_ms)
        .map(|v| v.get().max(100))
        .unwrap_or(MCP_CATALOG_TIMEOUT_MS);
    let tool_ms = overrides
        .and_then(|t| t.tool_ms)
        .map(|v| v.get().max(100))
        .unwrap_or(MCP_TOOL_TIMEOUT_MS);
    ResolvedMcpTimeouts {
        start: Duration::from_millis(start_ms),
        catalog: Duration::from_millis(catalog_ms),
        tool: Duration::from_millis(tool_ms),
    }
}

/// Minimal `rmcp` client handler declaring WindAgent client identity.
#[derive(Debug, Clone, Default)]
pub struct WindAgentMcpHandler;

impl ClientHandler for WindAgentMcpHandler {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::new(
            ClientCapabilities::default(),
            Implementation::new("windagent", env!("CARGO_PKG_VERSION")),
        )
    }
}

/// Two-generation `ClientLifecycleMode::Auto` per ADR-G5-003 & DES-G5-106:
/// prefers `2026-07-28`, falls back to legacy `2025-11-25`.
#[must_use]
pub fn auto_lifecycle_mode() -> ClientLifecycleMode {
    ClientLifecycleMode::Auto {
        preferred_versions: vec![ProtocolVersion::V_2026_07_28, ProtocolVersion::V_2025_11_25],
        legacy_version: Some(ProtocolVersion::V_2025_11_25),
    }
}

/// Extracts the negotiated protocol version string from a connected client.
#[must_use]
pub fn negotiated_protocol_version(
    service: &RunningService<RoleClient, WindAgentMcpHandler>,
) -> String {
    service
        .peer()
        .peer_info()
        .map(|info| info.protocol_version.as_str().to_string())
        .unwrap_or_else(|| ProtocolVersion::V_2026_07_28.as_str().to_string())
}

/// Low-latency async reader backed by a dedicated OS pipe reader thread.
///
/// Windows anonymous pipes created by `CreatePipe` are synchronous; reading on
/// a dedicated thread and pushing into a bounded channel avoids per-call
/// `spawn_blocking` scheduling overhead (keeping call overhead well below the
/// 5 ms NFR-M3A-006 budget). When the Job Object closes, the pipe returns EOF
/// and the thread exits cleanly. The channel is bounded, so a server that
/// writes faster than the client reads is throttled by the pipe.
pub struct PipeAsyncRead {
    rx: mpsc::Receiver<io::Result<Vec<u8>>>,
    pending: Vec<u8>,
    offset: usize,
}

impl PipeAsyncRead {
    #[must_use]
    pub fn from_file(mut file: File) -> Self {
        let (tx, rx) = mpsc::channel(STDOUT_CHANNEL_CHUNKS);
        let _ = std::thread::Builder::new()
            .name("windagent-mcp-stdout".to_string())
            .spawn(move || {
                let mut buf = [0u8; 16 * 1024];
                loop {
                    match file.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            if tx.blocking_send(Ok(buf[..n].to_vec())).is_err() {
                                break;
                            }
                        }
                        Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                        Err(err) => {
                            let _ = tx.blocking_send(Err(err));
                            break;
                        }
                    }
                }
            });
        Self {
            rx,
            pending: Vec::new(),
            offset: 0,
        }
    }
}

impl AsyncRead for PipeAsyncRead {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.offset < self.pending.len() {
            let remaining = &self.pending[self.offset..];
            let to_copy = remaining.len().min(buf.remaining());
            buf.put_slice(&remaining[..to_copy]);
            self.offset += to_copy;
            if self.offset >= self.pending.len() {
                self.pending.clear();
                self.offset = 0;
            }
            return Poll::Ready(Ok(()));
        }

        match self.rx.poll_recv(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(None) => Poll::Ready(Ok(())),
            Poll::Ready(Some(Err(err))) => Poll::Ready(Err(err)),
            Poll::Ready(Some(Ok(chunk))) => {
                let to_copy = chunk.len().min(buf.remaining());
                buf.put_slice(&chunk[..to_copy]);
                if to_copy < chunk.len() {
                    self.pending = chunk;
                    self.offset = to_copy;
                }
                Poll::Ready(Ok(()))
            }
        }
    }
}

/// Low-latency async writer backed by a dedicated OS pipe writer thread.
/// Dropping this handle closes the channel, causing the thread to flush and
/// close the child's stdin pipe immediately.
pub struct PipeAsyncWrite {
    tx: Option<std::sync::mpsc::Sender<Vec<u8>>>,
}

impl PipeAsyncWrite {
    #[must_use]
    pub fn from_file(mut file: File) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        let _ = std::thread::Builder::new()
            .name("windagent-mcp-stdin".to_string())
            .spawn(move || {
                while let Ok(chunk) = rx.recv() {
                    if file.write_all(&chunk).is_err() || file.flush().is_err() {
                        break;
                    }
                }
            });
        Self { tx: Some(tx) }
    }
}

impl AsyncWrite for PipeAsyncWrite {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let Some(tx) = &self.tx else {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "mcp stdin closed",
            )));
        };
        if tx.send(buf.to_vec()).is_err() {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "mcp stdin writer exited",
            )));
        }
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.tx = None;
        Poll::Ready(Ok(()))
    }
}

/// Connects an `rmcp` client over an already-spawned supervisor stdio pipe pair.
pub async fn connect_stdio_pipes(
    stdin: File,
    stdout: File,
    timeout: Duration,
) -> Result<(RunningService<RoleClient, WindAgentMcpHandler>, String), String> {
    let reader = PipeAsyncRead::from_file(stdout);
    let writer = PipeAsyncWrite::from_file(stdin);
    let transport = AsyncRwTransport::new_client(reader, writer);
    let service = tokio::time::timeout(
        timeout,
        serve_client_with_lifecycle(WindAgentMcpHandler, transport, auto_lifecycle_mode()),
    )
    .await
    .map_err(|_| {
        format!(
            "MCP stdio khởi động quá thời hạn ({} ms)",
            timeout.as_millis()
        )
    })?
    .map_err(|error| redact_secrets(&format!("Kết nối MCP stdio thất bại: {error}")).0)?;
    let protocol_version = negotiated_protocol_version(&service);
    Ok((service, protocol_version))
}

/// Outcome of attempting to connect a streamable HTTP MCP server.
pub enum HttpConnectError {
    /// Server rejected with 401 / auth challenge; caller transitions to `NeedsAuth`.
    AuthRequired {
        www_authenticate: Option<String>,
        message: String,
    },
    /// Network, SSRF, redirect, timeout, or protocol failure.
    Failed(String),
}

/// Resolves declared HTTP header references into `(bearer_token, custom_headers)`.
///
/// `rmcp`'s built-in reqwest client rejects `Authorization` in `custom_headers`
/// and sends `auth_header` as `Authorization: Bearer <token>`, so an
/// `Authorization` header ref is routed into `auth_header` with any leading
/// `"Bearer "` prefix stripped.
pub fn resolve_http_headers(
    headers: &[McpVarRef],
    credentials: &dyn McpCredentialStore,
) -> Result<(Option<String>, HashMap<HeaderName, HeaderValue>), String> {
    resolve_http_headers_scoped(headers, credentials, None, "")
}

/// Like [`resolve_http_headers`], resolving each header's credential through
/// the employee connector scope first when `scope` is present (Phase 8).
pub fn resolve_http_headers_scoped(
    headers: &[McpVarRef],
    credentials: &dyn McpCredentialStore,
    scope: Option<&ConnectorCredentialScope>,
    server_id: &str,
) -> Result<(Option<String>, HashMap<HeaderName, HeaderValue>), String> {
    let mut bearer_from_header: Option<String> = None;
    let mut custom = HashMap::new();
    for entry in headers {
        let scoped_value = match scope.and_then(|scope| scope.scoped_target(server_id, &entry.name))
        {
            Some(scoped) => credentials.read(&scoped)?,
            None => None,
        };
        let raw_value = match scoped_value {
            Some(value) => Some(value),
            None => credentials.read(&entry.credential)?,
        };
        let Some(raw_value) = raw_value else {
            return Err(format!(
                "Thiếu credential '{}' cho header '{}'",
                entry.credential, entry.name
            ));
        };
        let header_name = HeaderName::from_bytes(entry.name.trim().as_bytes())
            .map_err(|error| format!("Tên header '{}' không hợp lệ: {error}", entry.name))?;
        if header_name == AUTHORIZATION {
            let trimmed = raw_value.trim();
            let token = trimmed
                .strip_prefix("Bearer ")
                .or_else(|| trimmed.strip_prefix("bearer "))
                .unwrap_or(trimmed)
                .trim()
                .to_string();
            if !token.is_empty() {
                bearer_from_header = Some(token);
            }
            continue;
        }
        let header_value = HeaderValue::from_str(raw_value.trim())
            .map_err(|_| format!("Giá trị header '{}' chứa ký tự không hợp lệ", entry.name))?;
        custom.insert(header_name, header_value);
    }
    Ok((bearer_from_header, custom))
}

/// Verifies that the MCP HTTP endpoint does not issue a redirect (SEC-G5-008)
/// before opening the streamable HTTP transport, and surfaces a 401 challenge
/// early. The transport itself uses rmcp's default client, whose redirect
/// policy follows only same-origin 307/308 and hands every other 3xx back as a
/// non-success response, which the transport reports as a connection error;
/// rmcp 3.12.1 builds that client on reqwest 0.13, so supplying our own
/// (reqwest 0.12) client is not possible without a second reqwest version.
async fn probe_no_cross_origin_redirect(
    url: &reqwest::Url,
    resolved_addrs: &[IpAddr],
    auth_token: Option<&str>,
    custom_headers: &HashMap<HeaderName, HeaderValue>,
    timeout: Duration,
) -> Result<(), HttpConnectError> {
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout.min(Duration::from_secs(10)));
    if let (Some(host), Some(port), Some(address)) = (
        url.host_str(),
        url.port_or_known_default(),
        resolved_addrs.first(),
    ) {
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        if bare.parse::<IpAddr>().is_err() {
            builder = builder.resolve(host, SocketAddr::new(*address, port));
        }
    }
    let client = builder.build().map_err(|error| {
        HttpConnectError::Failed(format!("Không tạo được HTTP client: {error}"))
    })?;
    let mut req = client.head(url.clone());
    if let Some(token) = auth_token {
        req = req.bearer_auth(token);
    }
    for (name, value) in custom_headers {
        req = req.header(name, value);
    }
    if let Ok(resp) = req.send().await {
        if resp.status().is_redirection() {
            if let Some(loc) = resp.headers().get(reqwest::header::LOCATION)
                && let Ok(loc_str) = loc.to_str()
                && let Ok(target) = url.join(loc_str)
            {
                let same_origin = target.scheme() == url.scheme()
                    && target.host_str() == url.host_str()
                    && target.port_or_known_default() == url.port_or_known_default();
                if !same_origin {
                    return Err(HttpConnectError::Failed(
                        "Từ chối chuyển hướng HTTP sang origin khác (SEC-G5-008)".to_string(),
                    ));
                }
            }
            return Err(HttpConnectError::Failed(
                "Server MCP trả về phản hồi chuyển hướng (SEC-G5-008)".to_string(),
            ));
        }
        if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
            let challenge = resp
                .headers()
                .get(reqwest::header::WWW_AUTHENTICATE)
                .and_then(|h| h.to_str().ok())
                .map(str::to_string);
            return Err(HttpConnectError::AuthRequired {
                www_authenticate: challenge,
                message: "Server MCP yêu cầu xác thực (401 Unauthorized)".to_string(),
            });
        }
    }
    Ok(())
}

/// Connects an `rmcp` client over streamable HTTP with SSRF validation,
/// no-redirect enforcement, declared headers, optional bearer token, and
/// `ClientLifecycleMode::Auto`.
pub async fn connect_streamable_http(
    raw_url: &str,
    bearer_token: Option<String>,
    custom_headers: HashMap<HeaderName, HeaderValue>,
    timeouts: ResolvedMcpTimeouts,
) -> Result<(RunningService<RoleClient, WindAgentMcpHandler>, String), HttpConnectError> {
    let (url, resolved_addrs) =
        resolve_mcp_url_for_connect(raw_url).map_err(HttpConnectError::Failed)?;
    probe_no_cross_origin_redirect(
        &url,
        &resolved_addrs,
        bearer_token.as_deref(),
        &custom_headers,
        timeouts.start,
    )
    .await?;

    let mut config = StreamableHttpClientTransportConfig::with_uri(url.as_str())
        .control_request_timeout(timeouts.start.min(Duration::from_secs(15)))
        .session_recovery_timeout(timeouts.start.min(Duration::from_secs(15)));
    if let Some(token) = bearer_token {
        config = config.auth_header(token);
    }
    if !custom_headers.is_empty() {
        config = config.custom_headers(custom_headers);
    }
    let client = pinned_http_client(&url, &resolved_addrs)?;
    let transport = StreamableHttpClientTransport::with_client(client, config);
    let connect =
        serve_client_with_lifecycle(WindAgentMcpHandler, transport, auto_lifecycle_mode());
    let service = tokio::time::timeout(timeouts.start, connect)
        .await
        .map_err(|_| {
            HttpConnectError::Failed(format!(
                "MCP HTTP khởi động quá thời hạn ({} ms)",
                timeouts.start.as_millis()
            ))
        })?
        .map_err(|error| {
            let msg = redact_secrets(&error.to_string()).0;
            let lower = msg.to_ascii_lowercase();
            if lower.contains("401")
                || lower.contains("unauthorized")
                || lower.contains("auth required")
                || lower.contains("authrequired")
            {
                HttpConnectError::AuthRequired {
                    www_authenticate: None,
                    message: msg,
                }
            } else {
                HttpConnectError::Failed(format!("Kết nối MCP HTTP thất bại: {msg}"))
            }
        })?;
    let protocol_version = negotiated_protocol_version(&service);
    Ok((service, protocol_version))
}

/// Builds the rmcp transport's HTTP client pinned to the already-validated
/// address, so a DNS rebind after `resolve_mcp_url_for_connect` cannot change
/// the destination (SEC-G5-008).
fn pinned_http_client(
    url: &reqwest::Url,
    resolved_addrs: &[IpAddr],
) -> Result<reqwest13::Client, HttpConnectError> {
    let mut builder = reqwest13::Client::builder()
        .pool_max_idle_per_host(0)
        .redirect(reqwest13::redirect::Policy::none());
    if let (Some(host), Some(port), Some(address)) = (
        url.host_str(),
        url.port_or_known_default(),
        resolved_addrs.first(),
    ) {
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        if bare.parse::<IpAddr>().is_err() {
            builder = builder.resolve(host, SocketAddr::new(*address, port));
        }
    }
    builder.build().map_err(|error| {
        HttpConnectError::Failed(format!("Không tạo được HTTP client MCP: {error}"))
    })
}

/// Converts an `rmcp` [`CallToolResult`] into plain text + `is_error` flag,
/// bounded at [`MAX_MCP_RESULT_BYTES`].
#[must_use]
pub fn render_call_tool_result(result: &CallToolResult) -> (String, bool) {
    let is_error = result.is_error.unwrap_or(false);
    let mut parts: Vec<String> = Vec::new();
    let mut total_bytes = 0usize;

    for block in &result.content {
        let piece = match block {
            ContentBlock::Text(text) => text.text.clone(),
            ContentBlock::Image(image) => format!(
                "[image: {}, {} bytes base64]",
                image.mime_type,
                image.data.len()
            ),
            ContentBlock::Audio(audio) => format!(
                "[audio: {}, {} bytes base64]",
                audio.mime_type,
                audio.data.len()
            ),
            ContentBlock::Resource(embedded) => match &embedded.resource {
                ResourceContents::TextResourceContents { uri, text, .. } => {
                    format!("[resource {uri}]\n{text}")
                }
                ResourceContents::BlobResourceContents {
                    uri,
                    mime_type,
                    blob,
                    ..
                } => format!(
                    "[resource {uri}: {}, {} bytes base64]",
                    mime_type.as_deref().unwrap_or("application/octet-stream"),
                    blob.len()
                ),
                _ => "[unsupported resource content]".to_string(),
            },
            ContentBlock::ResourceLink(link) => format!("[resource_link: {}]", link.uri),
            _ => "[unsupported content block]".to_string(),
        };
        if total_bytes.saturating_add(piece.len()) > MAX_MCP_RESULT_BYTES {
            let remaining = MAX_MCP_RESULT_BYTES.saturating_sub(total_bytes);
            if remaining > 0 {
                let mut end = remaining.min(piece.len());
                while end > 0 && !piece.is_char_boundary(end) {
                    end -= 1;
                }
                parts.push(piece[..end].to_string());
            }
            parts
                .push("[... kết quả MCP vượt quá 32 MiB nên đã bị cắt tại 32 MiB ...]".to_string());
            break;
        }
        total_bytes = total_bytes.saturating_add(piece.len());
        parts.push(piece);
    }

    if parts.is_empty()
        && let Some(structured) = &result.structured_content
        && let Ok(encoded) = serde_json::to_string_pretty(structured)
    {
        parts.push(encoded);
    }

    let joined = parts.join("\n");
    (joined, is_error)
}
