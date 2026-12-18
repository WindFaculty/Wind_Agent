//! MCP OAuth 2.0 + PKCE S256 login/logout and PAT fallback with tokens stored
//! strictly in [`McpCredentialStore`] (Windows Credential Manager in production,
//! mock store in tests) (DES-G5-108, SEC-G5-006, SEC-G5-008, ADR-G5-003).

use std::{collections::HashMap, future::Future, pin::Pin, sync::Arc, time::Duration};

use rmcp::transport::auth::{
    AuthError, AuthorizationManager, CredentialStore, OAuthClientConfig, StoredCredentials,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use windagent_protocol::{
    Profile,
    redaction::{redact_secrets, register_secret},
};

use super::{
    credentials::{ConnectorCredentialScope, McpCredentialStore},
    naming::{derive_oauth_credential_target, derive_pat_credential_target},
    net::validate_mcp_url_for_connect,
};

/// Function used to open an OAuth authorization URL in the user's browser.
/// Always injected with a mock in tests so no real browser is ever launched.
pub type UrlOpener = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

/// Optional build-time GitHub App OAuth `client_id` (DES-G5-108).
pub const BUILD_GITHUB_MCP_CLIENT_ID: Option<&str> = option_env!("WINDAGENT_GITHUB_MCP_CLIENT_ID");

/// Configuration-driven OAuth settings for MCP servers.
#[derive(Debug, Clone)]
pub struct McpOAuthConfig {
    /// Map from `server_id` or endpoint host (e.g. `"api.githubcopilot.com"`)
    /// to pre-registered OAuth `client_id`.
    pub preregistered_client_ids: HashMap<String, String>,
    /// Optional Client ID Metadata Document (CIMD) URL when advertised by AS.
    pub cimd_client_id_url: Option<String>,
    /// Timeout waiting for the loopback OAuth callback.
    pub callback_timeout: Duration,
}

impl Default for McpOAuthConfig {
    fn default() -> Self {
        let mut preregistered_client_ids = HashMap::new();
        if let Some(id) = BUILD_GITHUB_MCP_CLIENT_ID
            && !id.trim().is_empty()
        {
            preregistered_client_ids
                .insert("api.githubcopilot.com".to_string(), id.trim().to_string());
        }
        Self {
            preregistered_client_ids,
            cimd_client_id_url: None,
            callback_timeout: Duration::from_secs(120),
        }
    }
}

impl McpOAuthConfig {
    /// Resolves a pre-registered `client_id` by server ID or endpoint host.
    #[must_use]
    pub fn client_id_for(&self, server_id: &str, url: &reqwest::Url) -> Option<String> {
        if let Some(id) = self.preregistered_client_ids.get(server_id)
            && !id.trim().is_empty()
        {
            return Some(id.trim().to_string());
        }
        if let Some(host) = url.host_str()
            && let Some(id) = self.preregistered_client_ids.get(host)
            && !id.trim().is_empty()
        {
            return Some(id.trim().to_string());
        }
        None
    }
}

/// Default production URL opener (opens the system browser via ShellExecuteW on
/// Windows). Refuses to open a browser during `cfg!(test)` to guarantee zero
/// GUI side effects.
#[must_use]
pub fn default_url_opener() -> UrlOpener {
    Arc::new(|url: &str| {
        if cfg!(test) {
            return Err(
                "Không được mở trình duyệt thật trong test; hãy tiêm UrlOpener giả lập".to_string(),
            );
        }
        let parsed =
            reqwest::Url::parse(url).map_err(|error| format!("URL OAuth không hợp lệ: {error}"))?;
        if !matches!(parsed.scheme(), "https" | "http") {
            return Err("Chỉ cho phép mở URL http/https cho OAuth".to_string());
        }
        open_url_in_system_browser(parsed.as_str())
    })
}

#[cfg(windows)]
fn open_url_in_system_browser(url: &str) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use std::process::Command;
    // Validate UTF-16 encoding first; spawn rundll32 hidden so no console flashes.
    let _wide: Vec<u16> = std::ffi::OsStr::new(url).encode_wide().collect();
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    Command::new("rundll32.exe")
        .args(["url.dll,FileProtocolHandler", url])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("Không mở được trình duyệt cho OAuth: {error}"))
}

#[cfg(not(windows))]
fn open_url_in_system_browser(_url: &str) -> Result<(), String> {
    Err("Mở trình duyệt OAuth chỉ hỗ trợ trên Windows".to_string())
}

/// Registers every secret string inside [`StoredCredentials`] with the
/// process-wide redactor (SEC-G5-006).
pub fn register_stored_credentials_secrets(credentials: &StoredCredentials) {
    if let Some(token) = &credentials.token_response {
        use oauth2_token_inspect::extract_token_secrets;
        for secret in extract_token_secrets(token) {
            register_secret(&secret);
        }
    }
}

mod oauth2_token_inspect {
    use rmcp::transport::auth::OAuthTokenResponse;

    /// Extracts raw access & refresh token strings via JSON serialization so we
    /// don't depend directly on the `oauth2` crate in `runtime-host/Cargo.toml`.
    pub fn extract_token_secrets(token: &OAuthTokenResponse) -> Vec<String> {
        let mut secrets = Vec::new();
        if let Ok(value) = serde_json::to_value(token) {
            for field in ["access_token", "refresh_token", "id_token"] {
                if let Some(s) = value.get(field).and_then(serde_json::Value::as_str)
                    && !s.is_empty()
                {
                    secrets.push(s.to_string());
                }
            }
        }
        secrets
    }
}

/// Bridges `rmcp`'s [`CredentialStore`] trait onto WindAgent's
/// [`McpCredentialStore`] under `WindAgentV2.<Profile>/mcp.<server_id>.oauth`
/// (DES-G5-108, SEC-G5-006).
pub struct HostRmcpCredentialStore {
    target: String,
    store: Arc<dyn McpCredentialStore>,
}

impl HostRmcpCredentialStore {
    #[must_use]
    pub fn new(target: String, store: Arc<dyn McpCredentialStore>) -> Self {
        Self { target, store }
    }
}

impl CredentialStore for HostRmcpCredentialStore {
    fn load<'life0, 'async_trait>(
        &'life0 self,
    ) -> Pin<
        Box<
            dyn Future<Output = Result<Option<StoredCredentials>, AuthError>> + Send + 'async_trait,
        >,
    >
    where
        Self: 'async_trait,
        'life0: 'async_trait,
    {
        Box::pin(async move {
            let raw = self
                .store
                .read(&self.target)
                .map_err(|error| AuthError::InternalError(redact_secrets(&error).0))?;
            let Some(json) = raw else {
                return Ok(None);
            };
            let creds: StoredCredentials = serde_json::from_str(&json).map_err(|error| {
                AuthError::InternalError(format!("Dữ liệu OAuth credential hỏng: {error}"))
            })?;
            register_stored_credentials_secrets(&creds);
            Ok(Some(creds))
        })
    }

    fn save<'life0, 'async_trait>(
        &'life0 self,
        credentials: StoredCredentials,
    ) -> Pin<Box<dyn Future<Output = Result<(), AuthError>> + Send + 'async_trait>>
    where
        Self: 'async_trait,
        'life0: 'async_trait,
    {
        Box::pin(async move {
            register_stored_credentials_secrets(&credentials);
            let encoded = serde_json::to_string(&credentials)
                .map_err(|error| AuthError::InternalError(error.to_string()))?;
            self.store
                .write(&self.target, &encoded)
                .map_err(|error| AuthError::InternalError(redact_secrets(&error).0))
        })
    }

    fn clear<'life0, 'async_trait>(
        &'life0 self,
    ) -> Pin<Box<dyn Future<Output = Result<(), AuthError>> + Send + 'async_trait>>
    where
        Self: 'async_trait,
        'life0: 'async_trait,
    {
        Box::pin(async move {
            self.store
                .delete(&self.target)
                .map_err(|error| AuthError::InternalError(redact_secrets(&error).0))
        })
    }
}

/// Resolves a bearer token for an HTTP MCP server from stored OAuth credentials
/// (auto-refreshing when expired and enforcing issuer lock) or PAT fallback.
///
/// Returns:
/// - `Ok(Some(token))` if a valid OAuth token or PAT is available
/// - `Ok(None)` if no OAuth/PAT credential is stored
/// - `Err(reason)` if OAuth refresh failed or issuer changed (caller transitions to `NeedsAuth`)
pub async fn resolve_stored_auth_token(
    profile: Profile,
    server_id: &str,
    raw_url: &str,
    credentials: &Arc<dyn McpCredentialStore>,
) -> Result<Option<String>, String> {
    resolve_stored_auth_token_scoped(profile, server_id, raw_url, credentials, None).await
}

fn scoped_targets(
    scope: Option<&ConnectorCredentialScope>,
    server_id: &str,
    var_name: &str,
    base_target: &str,
) -> Vec<String> {
    let mut targets = Vec::new();
    if let Some(scope) = scope
        && let Some(scoped) = scope.scoped_target(server_id, var_name)
    {
        targets.push(scoped);
    }
    targets.push(base_target.to_string());
    targets
}

/// Like [`resolve_stored_auth_token`], resolving the OAuth/PAT target through
/// the employee connector scope first when `scope` is present (Phase 8),
/// then falling back to the existing server-default target.
pub async fn resolve_stored_auth_token_scoped(
    profile: Profile,
    server_id: &str,
    raw_url: &str,
    credentials: &Arc<dyn McpCredentialStore>,
    scope: Option<&ConnectorCredentialScope>,
) -> Result<Option<String>, String> {
    let base_oauth_target = derive_oauth_credential_target(profile, server_id)?;
    let mut oauth_entry = None;
    for target in scoped_targets(scope, server_id, "oauth", &base_oauth_target) {
        if let Some(raw) = credentials.read(&target)? {
            oauth_entry = Some((target, raw));
            break;
        }
    }
    if let Some((oauth_target, raw_oauth)) = oauth_entry {
        let stored: StoredCredentials = serde_json::from_str(&raw_oauth)
            .map_err(|error| format!("Credential OAuth không hợp lệ: {error}"))?;
        register_stored_credentials_secrets(&stored);

        let url = validate_mcp_url_for_connect(raw_url)?;
        let mut manager = AuthorizationManager::new(url.as_str())
            .await
            .map_err(|error| redact_secrets(&error.to_string()).0)?;
        manager.set_credential_store(HostRmcpCredentialStore::new(
            oauth_target.clone(),
            Arc::clone(credentials),
        ));

        // Enforce issuer lock (DES-G5-108, SEC-G5-006): if the server's
        // discovered issuer changed, reject and clear the old token.
        if let Some(locked_issuer) = stored.issuer.as_deref()
            && let Ok(resolved) = manager.resolve_metadata().await
            && let Some(current_issuer) = resolved.metadata.issuer.as_deref()
            && current_issuer != locked_issuer
        {
            let _ = credentials.delete(&oauth_target);
            return Err(format!(
                "Issuer OAuth của server '{server_id}' đã thay đổi; cần đăng nhập lại"
            ));
        }

        if manager
            .initialize_from_store()
            .await
            .map_err(|error| redact_secrets(&error.to_string()).0)?
        {
            match manager.get_access_token().await {
                Ok(token) => {
                    register_secret(&token);
                    return Ok(Some(token));
                }
                Err(error) => {
                    let msg = redact_secrets(&error.to_string()).0;
                    return Err(format!("Làm mới token OAuth thất bại: {msg}"));
                }
            }
        }
    }

    // PAT fallback (DES-G5-108, SEC-G5-006).
    let base_pat_target = derive_pat_credential_target(profile, server_id)?;
    for pat_target in scoped_targets(scope, server_id, "pat", &base_pat_target) {
        if let Some(pat) = credentials.read(&pat_target)? {
            let trimmed = pat.trim().to_string();
            if !trimmed.is_empty() {
                register_secret(&trimmed);
                return Ok(Some(trimmed));
            }
        }
    }

    Ok(None)
}

/// Deletes stored OAuth and PAT credentials for `server_id` (DES-G5-108, SEC-G5-006).
pub fn clear_server_auth_credentials(
    profile: Profile,
    server_id: &str,
    credentials: &dyn McpCredentialStore,
) -> Result<(), String> {
    let oauth_target = derive_oauth_credential_target(profile, server_id)?;
    let pat_target = derive_pat_credential_target(profile, server_id)?;
    credentials.delete(&oauth_target)?;
    credentials.delete(&pat_target)?;
    Ok(())
}

/// Prepared loopback OAuth login ready to open the browser URL and await the
/// single-use callback.
pub struct PreparedOAuthLogin {
    pub auth_url: String,
    pub issuer: Option<String>,
    manager: AuthorizationManager,
    listener: TcpListener,
    callback_timeout: Duration,
}

impl PreparedOAuthLogin {
    /// Executes metadata discovery, client registration (pre-registered -> CIMD -> DCR),
    /// binds an ephemeral loopback callback port (`127.0.0.1:0`), and builds the
    /// PKCE S256 authorization URL.
    pub async fn prepare(
        profile: Profile,
        server_id: &str,
        raw_url: &str,
        credentials: Arc<dyn McpCredentialStore>,
        config: &McpOAuthConfig,
    ) -> Result<Self, String> {
        let url = validate_mcp_url_for_connect(raw_url)?;
        let oauth_target = derive_oauth_credential_target(profile, server_id)?;

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|error| format!("Không mở được cổng loopback cho OAuth callback: {error}"))?;
        let port = listener
            .local_addr()
            .map_err(|error| error.to_string())?
            .port();
        let redirect_uri = format!("http://127.0.0.1:{port}/callback");

        let mut manager = AuthorizationManager::new(url.as_str())
            .await
            .map_err(|error| redact_secrets(&error.to_string()).0)?;
        manager.set_credential_store(HostRmcpCredentialStore::new(oauth_target, credentials));

        // Discover authorization server metadata (handles both direct metadata
        // discovery and 401 Protected Resource Metadata challenge).
        let resolution = manager.resolve_metadata().await.map_err(|error| {
            format!(
                "Không lấy được OAuth metadata: {}",
                redact_secrets(&error.to_string()).0
            )
        })?;
        let issuer = resolution.metadata.issuer.clone();
        let cimd_supported = resolution
            .metadata
            .additional_fields
            .get("client_id_metadata_document_supported")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let has_dcr = resolution.metadata.registration_endpoint.is_some();
        let scopes = manager.select_initial_scopes(&[]).await;
        let scope_refs: Vec<&str> = scopes.iter().map(String::as_str).collect();
        manager.set_metadata(resolution.metadata);

        // Client registration priority per ADR-G5-003 & DES-G5-108:
        // 1. Pre-registered client_id (e.g. GitHub App client_id)
        // 2. CIMD when advertised by the authorization server
        // 3. Dynamic Client Registration (DCR)
        if let Some(client_id) = config.client_id_for(server_id, &url) {
            let client_cfg =
                OAuthClientConfig::new(client_id, redirect_uri.clone()).with_scopes(scopes.clone());
            manager
                .configure_client(client_cfg)
                .map_err(|error| redact_secrets(&error.to_string()).0)?;
        } else if cimd_supported && let Some(cimd_url) = config.cimd_client_id_url.as_deref() {
            let client_cfg = OAuthClientConfig::new(cimd_url.to_string(), redirect_uri.clone())
                .with_scopes(scopes.clone());
            manager
                .configure_client(client_cfg)
                .map_err(|error| redact_secrets(&error.to_string()).0)?;
        } else if has_dcr {
            manager
                .register_client("WindAgent", &redirect_uri, &scope_refs)
                .await
                .map_err(|error| {
                    format!(
                        "Đăng ký OAuth client động thất bại: {}",
                        redact_secrets(&error.to_string()).0
                    )
                })?;
        } else {
            return Err(
                "Server OAuth không hỗ trợ CIMD/DCR và chưa cấu hình client_id tiền đăng ký; hãy cấu hình client_id hoặc dùng PAT dự phòng."
                    .to_string(),
            );
        }

        let auth_url = manager
            .get_authorization_url(&scope_refs)
            .await
            .map_err(|error| {
                format!(
                    "Không tạo được URL đăng nhập OAuth: {}",
                    redact_secrets(&error.to_string()).0
                )
            })?;

        Ok(Self {
            auth_url,
            issuer,
            manager,
            listener,
            callback_timeout: config.callback_timeout,
        })
    }

    /// Waits for one loopback callback on `127.0.0.1:<port>/callback`, verifies
    /// `state` and `iss`, exchanges the code for tokens, and persists them via
    /// [`HostRmcpCredentialStore`].
    pub async fn wait_for_callback_and_exchange(self) -> Result<(), String> {
        let callback = tokio::time::timeout(
            self.callback_timeout,
            receive_single_oauth_callback(self.listener),
        )
        .await
        .map_err(|_| "Hết thời gian chờ callback OAuth từ trình duyệt".to_string())??;

        if let Some(err) = callback.error {
            return Err(format!("Đăng nhập OAuth bị từ chối: {err}"));
        }
        let code = callback
            .code
            .ok_or_else(|| "Callback OAuth thiếu tham số code".to_string())?;
        let state = callback
            .state
            .ok_or_else(|| "Callback OAuth thiếu tham số state".to_string())?;

        // Check issuer when returned by callback (RFC 9207) or discovered metadata.
        if let (Some(expected), Some(received)) = (self.issuer.as_deref(), callback.iss.as_deref())
            && expected != received
        {
            return Err("Tham số iss trong callback OAuth không khớp issuer đã dò".to_string());
        }

        let token_response = self
            .manager
            .exchange_code_for_token_with_issuer(&code, &state, callback.iss.as_deref())
            .await
            .map_err(|error| {
                format!(
                    "Đổi mã OAuth lấy token thất bại: {}",
                    redact_secrets(&error.to_string()).0
                )
            })?;

        for secret in oauth2_token_inspect::extract_token_secrets(&token_response) {
            register_secret(&secret);
        }
        Ok(())
    }
}

struct CallbackParams {
    code: Option<String>,
    state: Option<String>,
    iss: Option<String>,
    error: Option<String>,
}

async fn receive_single_oauth_callback(listener: TcpListener) -> Result<CallbackParams, String> {
    let (mut stream, _) = listener
        .accept()
        .await
        .map_err(|error| format!("Lỗi nhận kết nối loopback OAuth: {error}"))?;
    let mut buf = vec![0u8; 8192];
    let n = stream
        .read(&mut buf)
        .await
        .map_err(|error| format!("Lỗi đọc HTTP callback OAuth: {error}"))?;
    let request = String::from_utf8_lossy(&buf[..n]);
    let request_line = request.lines().next().unwrap_or_default();
    let target = request_line.split_whitespace().nth(1).unwrap_or("/");

    let parsed = reqwest::Url::parse(&format!("http://127.0.0.1{target}"))
        .map_err(|error| format!("Callback URL không hợp lệ: {error}"))?;
    let mut code = None;
    let mut state = None;
    let mut iss = None;
    let mut error = None;
    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "code" => code = Some(v.into_owned()),
            "state" => state = Some(v.into_owned()),
            "iss" => iss = Some(v.into_owned()),
            "error" => error = Some(v.into_owned()),
            _ => {}
        }
    }

    let body = if error.is_some() {
        "<!doctype html><html><body><h3>Dang nhap that bai. Ban co the dong tab nay.</h3></body></html>"
    } else {
        "<!doctype html><html><body><h3>Dang nhap WindAgent thanh cong. Ban co the dong tab nay.</h3></body></html>"
    };
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;

    Ok(CallbackParams {
        code,
        state,
        iss,
        error,
    })
}
