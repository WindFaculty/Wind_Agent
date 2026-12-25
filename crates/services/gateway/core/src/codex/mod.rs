//! Official Codex app-server over private stdio. Never read auth.json or pass
//! a credential through the gateway, WebView, command line or logs.
mod turn;

use crate::providers::CODEX_PROVIDER_ID;
use crate::{CatalogModel, GatewayError};
use serde_json::{Value, json};
use std::{
    env,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    time::timeout,
};
use windagent_gateway_api::{CodexLimitWindow, Protocol};
use windagent_types::{ModelId, ProviderId, SafeU64};

const CONTROL_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_LINE: u64 = 16 * 1024 * 1024;

fn unavailable() -> GatewayError {
    GatewayError::Network("Codex app-server không phản hồi hoặc không tương thích.".into())
}

// Only invoke a native executable by absolute path. Never invoke cmd, npm
// wrappers or a codex.exe in the currently opened project.
fn executable() -> Option<PathBuf> {
    let path = env::var_os("PATH").unwrap_or_default();
    for dir in env::split_paths(&path).filter(|d| d.is_absolute()) {
        let file = dir.join(format!("codex{}", env::consts::EXE_SUFFIX));
        if file.is_file() {
            return Some(file);
        }
        #[cfg(all(windows, target_arch = "x86_64"))]
        for pkg in [
            "node_modules/@openai/codex/node_modules/@openai/codex-win32-x64",
            "node_modules/@openai/codex",
        ] {
            let vendor = dir.join(pkg).join("vendor/x86_64-pc-windows-msvc");
            for sub in ["bin/codex.exe", "codex/codex.exe"] {
                if vendor.join(sub).is_file() {
                    return Some(vendor.join(sub));
                }
            }
        }
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    if let Some(root) = env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        for ide in [".vscode", ".antigravity-ide", ".cursor"] {
            let Ok(entries) = root.join(ide).join("extensions").read_dir() else {
                continue;
            };
            if let Some(file) = entries
                .flatten()
                .filter(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .starts_with("openai.chatgpt-")
                })
                .map(|e| e.path().join("bin/windows-x86_64/codex.exe"))
                .filter(|f| f.is_file())
                .max()
            {
                return Some(file);
            }
        }
    }
    None
}

struct Server {
    _child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    next_id: u32,
}

impl Server {
    async fn start(home: &Path) -> Result<Self, GatewayError> {
        let exe = executable().ok_or_else(|| GatewayError::Client {
            status: 404,
            body: "Thiếu Codex CLI.".into(),
        })?;
        let work = home.join("empty");
        std::fs::create_dir_all(&work).map_err(|_| unavailable())?;
        let mut cmd = Command::new(exe);
        cmd.env_clear();
        for key in [
            "PATH",
            "SystemRoot",
            "SystemDrive",
            "COMSPEC",
            "TEMP",
            "TMP",
            "HOME",
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
            "ProgramData",
            "ProgramFiles",
            "HOMEDRIVE",
            "HOMEPATH",
            "USERNAME",
            "LANG",
            "HTTPS_PROXY",
            "HTTP_PROXY",
            "NO_PROXY",
        ] {
            if let Some(value) = env::var_os(key) {
                cmd.env(key, value);
            }
        }
        cmd.env("CODEX_HOME", home)
            .current_dir(work)
            .args([
                "app-server",
                "--stdio",
                "-c",
                r#"cli_auth_credentials_store="keyring""#,
                "-c",
                r#"forced_login_method="chatgpt""#,
                "-c",
                r#"model_provider="openai""#,
                "-c",
                r#"web_search="disabled""#,
                "-c",
                "features.shell_tool=false",
                "-c",
                "features.multi_agent=false",
                "-c",
                "features.apps=false",
                "-c",
                "features.hooks=false",
                "-c",
                "features.image_generation=false",
                "-c",
                "features.memories=false",
                "-c",
                "features.js_repl=false",
            ])
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        Self::connect(cmd).await
    }

    async fn connect(mut cmd: Command) -> Result<Self, GatewayError> {
        let mut child = cmd.spawn().map_err(|_| unavailable())?;
        let mut server = Self {
            input: child.stdin.take().ok_or_else(unavailable)?,
            output: BufReader::new(child.stdout.take().ok_or_else(unavailable)?),
            _child: child,
            next_id: 0,
        };
        server.call("initialize", json!({
            "clientInfo":{"name":"windagent","title":"WindAgent","version":env!("CARGO_PKG_VERSION")},
            "capabilities":{"experimentalApi":true}
        })).await?;
        server
            .send(json!({"method":"initialized","params":{}}))
            .await?;
        Ok(server)
    }

    async fn send(&mut self, msg: Value) -> Result<(), GatewayError> {
        let mut bytes = serde_json::to_vec(&msg).map_err(|_| unavailable())?;
        bytes.push(b'\n');
        self.input
            .write_all(&bytes)
            .await
            .map_err(|_| unavailable())
    }

    async fn read(&mut self) -> Result<Value, GatewayError> {
        let mut line = Vec::new();
        (&mut self.output)
            .take(MAX_LINE)
            .read_until(b'\n', &mut line)
            .await
            .map_err(|_| unavailable())?;
        if line.last() != Some(&b'\n') {
            return Err(unavailable());
        }
        serde_json::from_slice(&line).map_err(|_| unavailable())
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value, GatewayError> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(json!({"id":id,"method":method,"params":params}))
            .await?;
        loop {
            let mut msg = self.read().await?;
            if msg.get("method").is_some() && msg.get("id").is_some() {
                return Err(unavailable());
            }
            if msg["id"] == id {
                return msg
                    .get_mut("result")
                    .map(Value::take)
                    .ok_or_else(unavailable);
            }
        }
    }

    async fn signed_in(&mut self) -> Result<bool, GatewayError> {
        let account = self
            .call("account/read", json!({"refreshToken":false}))
            .await?;
        Ok(account["account"]["type"] == "chatgpt")
    }

    async fn authenticated(home: &Path) -> Result<Self, GatewayError> {
        let mut server = Self::start(home).await?;
        if !server.signed_in().await? {
            return Err(GatewayError::Auth);
        }
        Ok(server)
    }

    async fn login(
        &mut self,
        open: &(
             dyn Fn(String) -> windagent_gateway_api::BoxFuture<'static, Result<(), String>>
                 + Send
                 + Sync
         ),
    ) -> Result<(), &'static str> {
        let login = self
            .call("account/login/start", json!({"type":"chatgpt"}))
            .await
            .map_err(|_| "codex_login")?;
        let id = login["loginId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("codex_login")?;
        let url = login["authUrl"]
            .as_str()
            .filter(|s| valid_auth_url(s))
            .ok_or("codex_login")?;
        open(url.to_owned()).await.map_err(|_| "codex_browser")?;
        loop {
            let msg = self.read().await.map_err(|_| "codex_login")?;
            if msg["method"] == "account/login/completed" && msg["params"]["loginId"] == id {
                if msg["params"]["success"] != true || !self.signed_in().await.unwrap_or(false) {
                    return Err("codex_login");
                }
                return Ok(());
            }
        }
    }

    async fn models(&mut self) -> Result<Vec<CatalogModel>, GatewayError> {
        let mut models = vec![];
        let mut cursor = Value::Null;
        for _ in 0..20 {
            let page = self
                .call(
                    "model/list",
                    json!({"limit":100,"cursor":cursor,"includeHidden":false}),
                )
                .await?;
            for m in page["data"].as_array().ok_or_else(unavailable)? {
                if m["hidden"] == true {
                    continue;
                }
                let Some(id) = m["model"].as_str().filter(|s| !s.trim().is_empty()) else {
                    continue;
                };
                models.push(CatalogModel {
                    kind: None,
                    provider_id: ProviderId::from(CODEX_PROVIDER_ID),
                    model_id: ModelId::from(id),
                    display_name: format!("{} · Codex", m["displayName"].as_str().unwrap_or(id)),
                    context_window: None,
                    max_output_tokens: None,
                    supports_tools: true,
                    supports_reasoning: m["supportedReasoningEfforts"]
                        .as_array()
                        .is_some_and(|a| !a.is_empty()),
                    protocol: Some(Protocol::OpenaiResponses),
                    price: None,
                });
            }
            cursor = page["nextCursor"].clone();
            if cursor.is_null() {
                return Ok(models);
            }
        }
        Err(unavailable())
    }
}

fn valid_auth_url(raw: &str) -> bool {
    reqwest::Url::parse(raw).is_ok_and(|url| {
        url.scheme() == "https"
            && url.host_str() == Some("auth.openai.com")
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && url.path() == "/oauth/authorize"
    })
}

pub(super) async fn signed_in(home: &Path) -> bool {
    if !home.is_dir() {
        return false;
    }
    matches!(
        timeout(Duration::from_secs(8), Server::authenticated(home)).await,
        Ok(Ok(_))
    )
}

pub(super) async fn login(
    home: &Path,
    open: &(
         dyn Fn(String) -> windagent_gateway_api::BoxFuture<'static, Result<(), String>>
             + Send
             + Sync
     ),
) -> Result<(), &'static str> {
    timeout(Duration::from_secs(245), async {
        let mut server = Server::start(home).await.map_err(|err| match err {
            GatewayError::Client { status: 404, .. } => "codex_missing",
            _ => "codex_start",
        })?;
        server.login(open).await
    })
    .await
    .map_err(|_| "codex_timeout")?
}

pub(super) async fn logout(home: &Path) -> Result<(), GatewayError> {
    timeout(CONTROL_TIMEOUT, async {
        let mut server = Server::start(home).await?;
        server.call("account/logout", json!({})).await?;
        if server.signed_in().await? {
            return Err(unavailable());
        }
        Ok(())
    })
    .await
    .map_err(|_| GatewayError::Timeout)?
}

pub(super) async fn models(home: &Path) -> Result<Vec<CatalogModel>, GatewayError> {
    timeout(CONTROL_TIMEOUT, async {
        Server::authenticated(home).await?.models().await
    })
    .await
    .map_err(|_| GatewayError::Timeout)?
}

pub(super) async fn limits(home: &Path) -> Result<Vec<CodexLimitWindow>, GatewayError> {
    timeout(CONTROL_TIMEOUT, async {
        let mut server = Server::authenticated(home).await?;
        let value = server.call("account/rateLimits/read", json!({})).await?;
        Ok(limit_windows(&value))
    })
    .await
    .map_err(|_| GatewayError::Timeout)?
}

fn limit_windows(value: &Value) -> Vec<CodexLimitWindow> {
    let limits = value["rateLimitsByLimitId"]
        .get("codex")
        .unwrap_or(&value["rateLimits"]);
    ["primary", "secondary"]
        .iter()
        .filter_map(|&key| {
            let window = &limits[key];
            Some(CodexLimitWindow {
                used_percent: window["usedPercent"].as_f64()?.round().clamp(0., 100.) as u8,
                window_minutes: window["windowDurationMins"]
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok()),
                resets_at_s: window["resetsAt"].as_u64().map(SafeU64::saturating),
            })
        })
        .collect()
}

pub(super) use turn::stream;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oauth_opener_requires_exact_openai_authorization_endpoint() {
        assert!(valid_auth_url(
            "https://auth.openai.com/oauth/authorize?state=example"
        ));
        for url in [
            "https://auth.openai.com.invalid/oauth/authorize",
            "http://auth.openai.com/oauth/authorize",
            "https://auth.openai.com@localhost/oauth/authorize",
            "https://auth.openai.com:8443/oauth/authorize",
            "https://auth.openai.com/other",
            "file:///oauth/authorize",
        ] {
            assert!(!valid_auth_url(url));
        }
    }

    #[test]
    fn limits_only_include_codex_windows_without_private_metadata() {
        let limits = limit_windows(&json!({
            "accountId":"private", "rateLimits":{"primary":{"usedPercent":99}},
            "rateLimitsByLimitId":{"codex":{
                "primary":{"usedPercent":12,"windowDurationMins":300,"resetsAt":1000},
                "secondary":{"usedPercent":100,"windowDurationMins":10080}
            }}
        }));
        assert_eq!(
            json!(limits),
            json!([
                {"used_percent":12,"window_minutes":300,"resets_at_s":1000},
                {"used_percent":100,"window_minutes":10080}
            ])
        );
        assert!(limit_windows(&json!({})).is_empty());
    }

    #[tokio::test]
    #[ignore = "requires installed Codex CLI; isolated profile, no browser or model call"]
    async fn real_codex_signed_out_starts_oauth_and_rejects_inference() {
        let home = std::env::temp_dir().join(format!(
            "windagent-codex-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&home).unwrap();
        let probe = async {
            let mut server = Server::start(&home).await.unwrap();
            assert!(!server.signed_in().await.unwrap());
            let result = server
                .login(&|url| {
                    assert!(valid_auth_url(&url));
                    Box::pin(std::future::ready(Err("no GUI".into())))
                })
                .await;
            assert_eq!(result, Err("codex_browser"));
            drop(server);
            assert!(matches!(
                Server::authenticated(&home).await,
                Err(GatewayError::Auth)
            ));
        };
        timeout(Duration::from_secs(30), probe).await.unwrap();
        // The path was created exclusively above and never contains user credentials.
        let _ = std::fs::remove_dir_all(home);
    }
}
