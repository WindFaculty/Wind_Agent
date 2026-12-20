//! Khung binary `windagent-guest-runtime` chạy trong máy ảo Linux guest
//! (ADR-G7-005, TC-G7-001).
//!
//! Ở pha P0a, binary cung cấp hai lệnh:
//! - `--version`: in tên và phiên bản gói.
//! - `selftest [--gateway-url URL]`: tự kiểm tra mở SQLite (qua
//!   `windagent-store`), khởi tạo `windagent-workspace` và `windagent-agent`
//!   tối thiểu để chứng minh liên kết đầy đủ trên Linux musl, khởi tạo
//!   `reqwest` (rustls) và (khi có `--gateway-url`) gọi GET tới URL đó.

use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use windagent_agent::{NoopSink, NoopWorkspaceSink, Session, SessionParams, ToolRegistry};
use windagent_protocol::v3::{ModelId, ModelRef, ProviderId, StorageMode, WorkspaceId};
use windagent_store::{IndexReader, IndexWriter, ProfileRoot, SessionKind, WorkspaceInfo, now_ms};
use windagent_workspace::registry::WorkspaceRegistry;

const PKG_NAME: &str = env!("CARGO_PKG_NAME");
const PKG_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Version,
    Help,
    Selftest { gateway_url: Option<String> },
}

#[derive(Debug, Clone, Serialize)]
struct StepResult {
    step: &'static str,
    ok: bool,
    detail: String,
}

impl StepResult {
    fn ok(step: &'static str, detail: impl Into<String>) -> Self {
        Self {
            step,
            ok: true,
            detail: detail.into(),
        }
    }

    fn err(step: &'static str, detail: impl Into<String>) -> Self {
        Self {
            step,
            ok: false,
            detail: detail.into(),
        }
    }
}

fn parse_args<I>(args: I) -> Result<Command, String>
where
    I: IntoIterator<Item = String>,
{
    let mut iter = args.into_iter();
    let Some(first) = iter.next() else {
        return Err("Thiếu lệnh con. Dùng `--version` hoặc `selftest [--gateway-url URL]`.".into());
    };
    match first.as_str() {
        "--version" | "-V" => {
            if let Some(extra) = iter.next() {
                return Err(format!("Tham số không mong đợi sau --version: {extra}"));
            }
            Ok(Command::Version)
        }
        "--help" | "-h" | "help" => Ok(Command::Help),
        "selftest" => {
            let mut gateway_url = None;
            while let Some(arg) = iter.next() {
                if arg == "--gateway-url" {
                    let Some(url) = iter.next() else {
                        return Err("Thiếu giá trị URL sau `--gateway-url`.".into());
                    };
                    if url.trim().is_empty() {
                        return Err("Giá trị `--gateway-url` không được để trống.".into());
                    }
                    gateway_url = Some(url);
                } else if let Some(url) = arg.strip_prefix("--gateway-url=") {
                    if url.trim().is_empty() {
                        return Err("Giá trị `--gateway-url` không được để trống.".into());
                    }
                    gateway_url = Some(url.to_string());
                } else {
                    return Err(format!("Tham số không hợp lệ cho selftest: {arg}"));
                }
            }
            Ok(Command::Selftest { gateway_url })
        }
        other => Err(format!(
            "Lệnh không hợp lệ `{other}`. Dùng `--version` hoặc `selftest [--gateway-url URL]`."
        )),
    }
}

fn print_usage() {
    println!(
        "{PKG_NAME} {PKG_VERSION}\n\
         Cách dùng:\n  \
           {PKG_NAME} --version\n  \
           {PKG_NAME} selftest [--gateway-url URL]"
    );
}

fn emit_step(result: &StepResult) {
    match serde_json::to_string(result) {
        Ok(line) => println!("{line}"),
        Err(error) => eprintln!("không tuần tự hóa được kết quả JSON: {error}"),
    }
}

fn step_version() -> StepResult {
    StepResult::ok(
        "version",
        format!(
            "{PKG_NAME} {PKG_VERSION} ({}/{})",
            std::env::consts::OS,
            std::env::consts::ARCH
        ),
    )
}

fn step_sqlite(profile: &ProfileRoot) -> StepResult {
    let index_path = profile.index_path();
    let writer = match IndexWriter::open(&index_path) {
        Ok(writer) => writer,
        Err(error) => return StepResult::err("sqlite", format!("mở IndexWriter lỗi: {error}")),
    };
    let info = WorkspaceInfo {
        id: WorkspaceId::from("selftest-ws"),
        root: profile.root().display().to_string(),
        name: "selftest".to_string(),
        storage_mode: StorageMode::AppData,
        last_opened: now_ms(),
    };
    if let Err(error) = writer.upsert_workspace(info) {
        return StepResult::err("sqlite", format!("ghi bản ghi workspace lỗi: {error}"));
    }
    if let Err(error) = writer.flush() {
        return StepResult::err("sqlite", format!("flush SQLite lỗi: {error}"));
    }
    let reader = match IndexReader::open(&index_path) {
        Ok(reader) => reader,
        Err(error) => return StepResult::err("sqlite", format!("mở IndexReader lỗi: {error}")),
    };
    match reader.workspaces() {
        Ok(rows) if !rows.is_empty() => StepResult::ok(
            "sqlite",
            format!(
                "đã mở và đọc/ghi SQLite index tại {} (schema v{}, workspaces={})",
                index_path.display(),
                windagent_store::SCHEMA_VERSION,
                rows.len()
            ),
        ),
        Ok(_) => StepResult::err("sqlite", "đọc lại bảng workspaces trống sau khi ghi"),
        Err(error) => StepResult::err("sqlite", format!("truy vấn SQLite lỗi: {error}")),
    }
}

fn step_workspace(
    profile: ProfileRoot,
    ws_dir: &std::path::Path,
) -> (
    StepResult,
    Option<Arc<windagent_workspace::registry::Workspace>>,
) {
    if let Err(error) = std::fs::create_dir_all(ws_dir) {
        return (
            StepResult::err("workspace", format!("tạo thư mục workspace lỗi: {error}")),
            None,
        );
    }
    let sample = ws_dir.join("probe.txt");
    if let Err(error) = std::fs::write(&sample, "windagent guest selftest\n") {
        return (
            StepResult::err("workspace", format!("ghi tệp thử lỗi: {error}")),
            None,
        );
    }
    let registry = WorkspaceRegistry::new(profile);
    let workspace = match registry.open(ws_dir) {
        Ok(ws) => ws,
        Err(error) => {
            return (
                StepResult::err("workspace", format!("mở workspace lỗi: {error}")),
                None,
            );
        }
    };
    match windagent_workspace::paths::resolve(&workspace, "probe.txt", None) {
        Ok(resolved) => (
            StepResult::ok(
                "workspace",
                format!(
                    "mở workspace id={} và phân giải {}",
                    workspace.id(),
                    resolved.display
                ),
            ),
            Some(workspace),
        ),
        Err(error) => (
            StepResult::err("workspace", format!("phân giải đường dẫn lỗi: {error}")),
            None,
        ),
    }
}

async fn step_agent(
    workspace: Option<Arc<windagent_workspace::registry::Workspace>>,
) -> StepResult {
    let Some(workspace) = workspace else {
        return StepResult::err("agent", "bỏ qua vì bước workspace thất bại");
    };
    let mut tools = ToolRegistry::m1();
    tools.register_m3a_tools();
    let tool_count = tools.names().len();
    let system_prompt_len = windagent_agent::prompt::compose_system(&workspace).len();
    let session = Session::create(SessionParams {
        workspace,
        model_ref: ModelRef {
            provider_id: ProviderId::from("selftest"),
            model_id: ModelId::from("selftest"),
        },
        title: Some("guest selftest".to_string()),
        kind: SessionKind::Main,
        parent_session_id: None,
        sink: Arc::new(NoopSink),
        workspace_sink: Arc::new(NoopWorkspaceSink),
        log_path: None,
        log_dir: None,
        record_workspace_id: None,
        context_window: None,
        max_steps: Some(1),
        summary_model: None,
        mode: None,
        context: None,
    })
    .await;
    match session {
        Ok(session) => StepResult::ok(
            "agent",
            format!(
                "khởi tạo windagent-agent thành công: session_id={}, tools={}, system_prompt_bytes={}",
                session.id(),
                tool_count,
                system_prompt_len
            ),
        ),
        Err(error) => StepResult::err("agent", format!("tạo Session thất bại: {error}")),
    }
}

fn build_http_client() -> Result<reqwest::Client, String> {
    // Cả `ring` và `aws-lc-rs` đều có thể được kéo qua phụ thuộc gián tiếp;
    // cài đặt tường minh một CryptoProvider mặc định giống `runtime-host` để
    // rustls không panic ở lần tạo kết nối TLS đầu tiên.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|error| error.to_string())
}

async fn step_gateway(gateway_url: Option<&str>) -> StepResult {
    let client = match build_http_client() {
        Ok(client) => client,
        Err(error) => {
            return StepResult::err(
                "gateway",
                format!("khởi tạo reqwest (rustls) thất bại: {error}"),
            );
        }
    };
    let Some(url) = gateway_url else {
        return StepResult::ok(
            "gateway",
            "đã khởi tạo reqwest (rustls/aws-lc-rs); bỏ qua GET vì không truyền --gateway-url",
        );
    };
    match client.get(url).send().await {
        Ok(response) => {
            let status = response.status();
            let ok = status.as_u16() < 500;
            if ok {
                StepResult::ok("gateway", format!("GET {url} -> HTTP {}", status.as_u16()))
            } else {
                StepResult::err("gateway", format!("GET {url} -> HTTP {}", status.as_u16()))
            }
        }
        Err(error) => StepResult::err("gateway", format!("GET {url} lỗi: {error}")),
    }
}

async fn run_selftest(gateway_url: Option<&str>) -> Vec<StepResult> {
    let mut results = Vec::with_capacity(5);
    results.push(step_version());

    let temp = match tempfile::tempdir() {
        Ok(dir) => dir,
        Err(error) => {
            results.push(StepResult::err(
                "sqlite",
                format!("không tạo được thư mục tạm: {error}"),
            ));
            return results;
        }
    };
    let profile = ProfileRoot::new(temp.path().join("profile"));
    results.push(step_sqlite(&profile));

    let ws_dir = temp.path().join("workspace");
    let (ws_result, workspace) = step_workspace(profile, &ws_dir);
    results.push(ws_result);

    results.push(step_agent(workspace).await);
    results.push(step_gateway(gateway_url).await);
    results
}

#[tokio::main]
async fn main() -> ExitCode {
    let command = match parse_args(std::env::args().skip(1)) {
        Ok(cmd) => cmd,
        Err(message) => {
            eprintln!("Lỗi: {message}");
            return ExitCode::from(2);
        }
    };

    match command {
        Command::Version => {
            println!("{PKG_NAME} {PKG_VERSION}");
            ExitCode::SUCCESS
        }
        Command::Help => {
            print_usage();
            ExitCode::SUCCESS
        }
        Command::Selftest { gateway_url } => {
            let results = run_selftest(gateway_url.as_deref()).await;
            let mut all_ok = true;
            for result in &results {
                emit_step(result);
                if !result.ok {
                    all_ok = false;
                }
            }
            if all_ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_args_handles_version_and_selftest_variants() {
        assert_eq!(parse_args(["--version".to_string()]), Ok(Command::Version));
        assert_eq!(
            parse_args(["selftest".to_string()]),
            Ok(Command::Selftest { gateway_url: None })
        );
        assert_eq!(
            parse_args([
                "selftest".to_string(),
                "--gateway-url".to_string(),
                "http://10.0.0.1:8080/health".to_string(),
            ]),
            Ok(Command::Selftest {
                gateway_url: Some("http://10.0.0.1:8080/health".to_string()),
            })
        );
        assert_eq!(
            parse_args([
                "selftest".to_string(),
                "--gateway-url=https://10.0.0.1:8443/v1/models".to_string(),
            ]),
            Ok(Command::Selftest {
                gateway_url: Some("https://10.0.0.1:8443/v1/models".to_string()),
            })
        );
        assert!(parse_args(Vec::<String>::new()).is_err());
        assert!(parse_args(["selftest".to_string(), "--gateway-url".to_string()]).is_err());
    }

    #[tokio::test]
    async fn selftest_without_gateway_succeeds_all_steps() {
        let results = run_selftest(None).await;
        assert_eq!(results.len(), 5);
        for step in &results {
            assert!(step.ok, "bước {} thất bại: {}", step.step, step.detail);
        }
    }
}
