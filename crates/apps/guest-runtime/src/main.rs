//! Binary `windagent-guest-runtime` chạy một phiên agent trong máy ảo Linux
//! guest (ADR-G7-005).
//!
//! Các lệnh con:
//! - `--version`: in tên và phiên bản gói.
//! - `selftest [--gateway-url URL]`: tự kiểm tra SQLite, workspace, agent và HTTP/rustls.
//! - `serve --session <sid> --root <dir>`: chạy server JSON-RPC 2.0 theo dòng trên
//!   stdin/stdout cho đúng một phiên, không mở cổng mạng nào.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;
use windagent_toolset::BuiltinTools as _;

use serde::Serialize;
use tokio::io::BufReader;
use windagent_agent::session::{Session, SessionParams};
use windagent_agent_api::sink::{NoopSink, NoopWorkspaceSink};
use windagent_agent_api::tool::ToolRegistry;
use windagent_clock::now_ms;
use windagent_disk::ProfileRoot;
use windagent_guest_runtime::rpc;
use windagent_guest_runtime::runtime::GuestRuntime;
use windagent_guest_runtime::transport::RpcWriter;
use windagent_session_api::log::SessionKind;
use windagent_session_store::{IndexReader, IndexWriter, WorkspaceInfo};
use windagent_types::{ModelId, ModelRef, ProviderId, SessionId, WorkspaceId};
use windagent_workspace::registry::WorkspaceRegistry;
use windagent_workspace_api::StorageMode;

const PKG_NAME: &str = env!("CARGO_PKG_NAME");
const PKG_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Version,
    Help,
    Selftest { gateway_url: Option<String> },
    Serve { session_id: String, root: PathBuf },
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
        return Err(
            "Thiếu lệnh con. Dùng `--version`, `selftest [--gateway-url URL]`, hoặc `serve --session <sid> --root <dir>`."
                .into(),
        );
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
        "serve" => {
            let mut session_id: Option<String> = None;
            let mut root: Option<PathBuf> = None;
            while let Some(arg) = iter.next() {
                if arg == "--session" {
                    let Some(val) = iter.next() else {
                        return Err("Thiếu giá trị sau `--session`.".into());
                    };
                    if val.trim().is_empty() {
                        return Err("Giá trị `--session` không được để trống.".into());
                    }
                    session_id = Some(val);
                } else if let Some(val) = arg.strip_prefix("--session=") {
                    if val.trim().is_empty() {
                        return Err("Giá trị `--session` không được để trống.".into());
                    }
                    session_id = Some(val.to_string());
                } else if arg == "--root" {
                    let Some(val) = iter.next() else {
                        return Err("Thiếu giá trị sau `--root`.".into());
                    };
                    if val.trim().is_empty() {
                        return Err("Giá trị `--root` không được để trống.".into());
                    }
                    root = Some(PathBuf::from(val));
                } else if let Some(val) = arg.strip_prefix("--root=") {
                    if val.trim().is_empty() {
                        return Err("Giá trị `--root` không được để trống.".into());
                    }
                    root = Some(PathBuf::from(val));
                } else {
                    return Err(format!("Tham số không hợp lệ cho serve: {arg}"));
                }
            }
            let session_id =
                session_id.ok_or_else(|| "Lệnh `serve` yêu cầu `--session <sid>`.".to_string())?;
            let root = root.ok_or_else(|| "Lệnh `serve` yêu cầu `--root <dir>`.".to_string())?;
            Ok(Command::Serve { session_id, root })
        }
        other => Err(format!(
            "Lệnh không hợp lệ `{other}`. Dùng `--version`, `selftest [--gateway-url URL]`, hoặc `serve --session <sid> --root <dir>`."
        )),
    }
}

fn print_usage() {
    println!(
        "{PKG_NAME} {PKG_VERSION}\n\
         Cách dùng:\n  \
           {PKG_NAME} --version\n  \
           {PKG_NAME} selftest [--gateway-url URL]\n  \
           {PKG_NAME} serve --session <sid> --root <dir>"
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
    let index_path = profile.session_db();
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
                windagent_session_store::SCHEMA_VERSION,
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
    let tools = ToolRegistry::guest();
    let tool_count = tools.names().len();
    let system_prompt_len = windagent_agent_context::prompt::compose_system(&*workspace).len();
    let session = Session::create(SessionParams {
        services: windagent_guest_runtime::session_services(),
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

async fn run_serve(session_id: String, root: PathBuf) -> ExitCode {
    let writer = RpcWriter::new(tokio::io::stdout());
    let runtime = GuestRuntime::new(SessionId::from(session_id), root, Arc::clone(&writer));
    let reader = BufReader::new(tokio::io::stdin());
    match rpc::serve_loop(reader, runtime, writer).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("windagent-guest-runtime: lỗi vòng lặp JSON-RPC: {error}");
            ExitCode::from(1)
        }
    }
}

fn main() -> ExitCode {
    let command = match parse_args(std::env::args().skip(1)) {
        Ok(cmd) => cmd,
        Err(message) => {
            eprintln!("Lỗi: {message}");
            return ExitCode::from(2);
        }
    };

    // Thiết lập HOME=<root>/home trước khi khởi tạo runtime đa luồng Tokio
    // để lệnh bash con của phiên luôn dùng thư mục home riêng của phiên.
    if let Command::Serve { ref root, .. } = command {
        let home = root.join("home");
        if let Err(error) = std::fs::create_dir_all(&home) {
            eprintln!(
                "Lỗi: không tạo được thư mục home {}: {error}",
                home.display()
            );
            return ExitCode::from(1);
        }
        // SAFETY: gọi trên luồng main duy nhất trước khi sinh bất kỳ luồng nào.
        unsafe {
            std::env::set_var("HOME", &home);
        }
    }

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
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(error) => {
                    eprintln!("Lỗi khởi tạo Tokio runtime: {error}");
                    return ExitCode::from(1);
                }
            };
            let results = rt.block_on(run_selftest(gateway_url.as_deref()));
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
        Command::Serve { session_id, root } => {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(error) => {
                    eprintln!("Lỗi khởi tạo Tokio runtime: {error}");
                    return ExitCode::from(1);
                }
            };
            rt.block_on(run_serve(session_id, root))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_args_handles_version_selftest_and_serve_variants() {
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
        assert_eq!(
            parse_args([
                "serve".to_string(),
                "--session".to_string(),
                "s1".to_string(),
                "--root".to_string(),
                "/agents/s1".to_string(),
            ]),
            Ok(Command::Serve {
                session_id: "s1".to_string(),
                root: PathBuf::from("/agents/s1"),
            })
        );
        assert_eq!(
            parse_args([
                "serve".to_string(),
                "--session=s2".to_string(),
                "--root=/agents/s2".to_string(),
            ]),
            Ok(Command::Serve {
                session_id: "s2".to_string(),
                root: PathBuf::from("/agents/s2"),
            })
        );
        assert!(parse_args(Vec::<String>::new()).is_err());
        assert!(parse_args(["selftest".to_string(), "--gateway-url".to_string()]).is_err());
        assert!(
            parse_args([
                "serve".to_string(),
                "--session".to_string(),
                "s1".to_string()
            ])
            .is_err()
        );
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
