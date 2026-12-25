//! Edge launch options, busy-profile preflight, Job Object containment, and
//! DevToolsActivePort CDP connection (DES-G4-052, SEC-G4-003, SEC-G4-004).

use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chromiumoxide::Browser as CdpBrowser;
use futures_util::StreamExt;
use tokio::task::JoinHandle;
use windagent_platform::fs::strip_verbatim;
use windagent_platform::job::{CommandSpec, Job, JobLimits, SpawnedProcess, spawn_process_in_job};

use crate::error::BrowserError;

const DEVTOOLS_WAIT_TIMEOUT: Duration = Duration::from_secs(20);
const DEVTOOLS_PROBE_TIMEOUT: Duration = Duration::from_millis(250);

/// Keep the managed profile separate from the Windows account: without these,
/// Edge signs a fresh profile in by itself and offers to sync it.
/// `msImplicitSignin` stops the sign-in; `--disable-sync` also covers a profile
/// that is already signed in.
const NO_ACCOUNT_ARGS: [&str; 2] = ["--disable-sync", "--disable-features=msImplicitSignin"];

/// Launch configuration for the managed Microsoft Edge instance.
#[derive(Debug, Clone)]
pub struct LaunchOptions {
    pub headless: bool,
    pub profile_dir: PathBuf,
    pub edge_path: Option<PathBuf>,
}

impl LaunchOptions {
    #[must_use]
    pub fn persistent(profile_dir: PathBuf) -> Self {
        Self {
            headless: false,
            profile_dir,
            edge_path: None,
        }
    }

    #[must_use]
    pub fn headless(profile_dir: PathBuf) -> Self {
        Self {
            headless: true,
            profile_dir,
            edge_path: None,
        }
    }
}

/// Builds the command-line arguments for launching Edge under CDP control.
#[must_use]
pub fn build_cdp_launch_args(options: &LaunchOptions, plain_profile_dir: &Path) -> Vec<String> {
    let mut args = vec![
        "--no-first-run".to_string(),
        "--no-default-browser-check".to_string(),
        "--remote-debugging-port=0".to_string(),
        format!("--user-data-dir={}", plain_profile_dir.display()),
        "--window-size=1180,820".to_string(),
    ];
    args.extend(NO_ACCOUNT_ARGS.map(str::to_string));
    if options.headless {
        args.push("--headless=new".to_string());
    }
    args
}

/// Builds the command-line arguments for `browser/open_profile` (visible manual
/// login, no CDP port and no headless flag).
#[must_use]
pub fn build_open_profile_args(plain_profile_dir: &Path) -> Vec<String> {
    let mut args = vec![
        "--no-first-run".to_string(),
        "--no-default-browser-check".to_string(),
        format!("--user-data-dir={}", plain_profile_dir.display()),
    ];
    args.extend(NO_ACCOUNT_ARGS.map(str::to_string));
    args
}

/// Resolves `profile_dir` to a plain absolute path without a `\\?\` verbatim
/// prefix (PoC P2 pitfall: `\\?\` breaks Edge cookie persistence).
pub fn resolve_plain_profile_dir(profile_dir: &Path) -> Result<PathBuf, BrowserError> {
    let abs = if profile_dir.is_absolute() {
        profile_dir.to_path_buf()
    } else {
        std::env::current_dir()?.join(profile_dir)
    };
    Ok(strip_verbatim(&abs))
}

fn read_devtools_port(profile_dir: &Path) -> Option<(u16, String)> {
    let text = std::fs::read_to_string(profile_dir.join("DevToolsActivePort")).ok()?;
    let mut lines = text.lines();
    let port = lines
        .next()?
        .trim()
        .parse::<u16>()
        .ok()
        .filter(|&port| port != 0)?;
    let path = lines.next().unwrap_or("").trim().to_string();
    if !path.starts_with("/devtools/browser/") {
        return None;
    }
    Some((port, path))
}

/// Returns `true` when `DevToolsActivePort` exists and its TCP endpoint accepts
/// connections on `127.0.0.1`.
#[must_use]
pub fn profile_looks_live(profile_dir: &Path) -> bool {
    let Some((port, _)) = read_devtools_port(profile_dir) else {
        return false;
    };
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, DEVTOOLS_PROBE_TIMEOUT).is_ok()
}

pub fn prepare_profile(profile_dir: &Path) -> Result<(), BrowserError> {
    std::fs::create_dir_all(profile_dir)?;
    if profile_looks_live(profile_dir) {
        return Err(BrowserError::ProfileBusy(format!(
            "Profile trình duyệt đang bận ({}): cổng DevTools đang hoạt động.",
            profile_dir.display()
        )));
    }
    let port_file = profile_dir.join("DevToolsActivePort");
    match std::fs::remove_file(&port_file) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

async fn wait_for_devtools(
    profile_dir: &Path,
    process: &SpawnedProcess,
    timeout: Duration,
) -> Result<String, BrowserError> {
    let started = Instant::now();
    loop {
        if let Some((port, path)) = read_devtools_port(profile_dir) {
            return Ok(format!("ws://127.0.0.1:{port}{path}"));
        }
        if let Ok(Some(code)) = process.try_wait() {
            if code == 0 {
                return Err(BrowserError::ProfileBusy(format!(
                    "Profile trình duyệt đang bận ({}): Edge thoát mã 0 mà không mở DevToolsActivePort (có thể một cửa sổ Edge khác đang dùng profile này).",
                    profile_dir.display()
                )));
            }
            return Err(BrowserError::Cdp(format!(
                "Edge thoát với mã {code} trước khi mở DevToolsActivePort"
            )));
        }
        if started.elapsed() >= timeout {
            return Err(BrowserError::Timeout(format!(
                "Edge không mở DevToolsActivePort trong {} ms",
                timeout.as_millis()
            )));
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

pub struct SpawnedBrowser {
    pub job: Option<Job>,
    pub process: SpawnedProcess,
    pub browser: CdpBrowser,
    pub handler_task: JoinHandle<()>,
    pub profile_dir: PathBuf,
    pub edge_path: PathBuf,
    pub ws_url: String,
    pub launch_ms: u128,
}

pub async fn spawn_edge_cdp(options: &LaunchOptions) -> Result<SpawnedBrowser, BrowserError> {
    let edge_path = match &options.edge_path {
        Some(path) if path.is_file() => strip_verbatim(path),
        Some(path) => {
            return Err(BrowserError::Platform(format!(
                "Không tìm thấy Edge tại {}",
                path.display()
            )));
        }
        None => windagent_platform::edge::find_edge().ok_or(BrowserError::EdgeNotInstalled)?,
    };

    let profile_dir = resolve_plain_profile_dir(&options.profile_dir)?;
    prepare_profile(&profile_dir)?;

    let job = Job::create(JobLimits {
        kill_on_close: true,
        active_process_limit: None,
        job_memory_limit_bytes: None,
        ui_restrictions: false,
        ..JobLimits::default()
    })
    .map_err(crate::error::platform)?;

    let args = build_cdp_launch_args(options, &profile_dir);
    let mut spec = CommandSpec::new(&edge_path).args(args);
    spec.no_window = false;

    let started = Instant::now();
    let process = spawn_process_in_job(&spec, &job).map_err(crate::error::platform)?;
    let ws_url = match wait_for_devtools(&profile_dir, &process, DEVTOOLS_WAIT_TIMEOUT).await {
        Ok(ws_url) => ws_url,
        Err(error) => {
            let _ = process.terminate(1);
            drop(job);
            return Err(error);
        }
    };

    let (browser, mut handler) = CdpBrowser::connect(&ws_url)
        .await
        .map_err(|error| BrowserError::Cdp(format!("Browser::connect thất bại: {error}")))?;
    let launch_ms = started.elapsed().as_millis();

    let handler_task = tokio::spawn(async move {
        while let Some(event) = handler.next().await {
            if event.is_err() {
                break;
            }
        }
    });

    Ok(SpawnedBrowser {
        job: Some(job),
        process,
        browser,
        handler_task,
        profile_dir,
        edge_path,
        ws_url,
        launch_ms,
    })
}

/// Launches Edge visibly on `profile_dir` with no CDP flags for manual login.
pub fn spawn_open_profile(
    profile_dir: &Path,
    edge_path: Option<&Path>,
) -> Result<std::process::Child, BrowserError> {
    let edge_path = match edge_path {
        Some(path) if path.is_file() => strip_verbatim(path),
        Some(path) => {
            return Err(BrowserError::Platform(format!(
                "Không tìm thấy Edge tại {}",
                path.display()
            )));
        }
        None => windagent_platform::edge::find_edge().ok_or(BrowserError::EdgeNotInstalled)?,
    };

    let profile_dir = resolve_plain_profile_dir(profile_dir)?;
    std::fs::create_dir_all(&profile_dir)?;
    if profile_looks_live(&profile_dir) {
        return Err(BrowserError::ProfileBusy(format!(
            "Profile trình duyệt đang bận ({}): hãy đóng trình duyệt điều khiển trước khi mở profile thủ công.",
            profile_dir.display()
        )));
    }

    let args = build_open_profile_args(&profile_dir);
    Ok(std::process::Command::new(&edge_path).args(&args).spawn()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_profile_args_are_visible_and_exclude_cdp() {
        let profile =
            PathBuf::from(r"C:\Users\Test\AppData\Roaming\WindAgentV2\browser\edge-profile");
        let args = build_open_profile_args(&profile);
        assert!(args.contains(&"--no-first-run".to_string()));
        assert!(args.contains(&"--no-default-browser-check".to_string()));
        assert!(args.contains(&format!("--user-data-dir={}", profile.display())));
        assert!(
            !args
                .iter()
                .any(|arg| arg.starts_with("--remote-debugging-port") || arg.contains("--headless")),
            "open_profile must not pass CDP or headless flags: {args:?}"
        );
        assert_no_account_args(&args);
    }

    fn assert_no_account_args(args: &[String]) {
        for flag in NO_ACCOUNT_ARGS {
            assert!(
                args.iter().any(|arg| arg == flag),
                "{flag} missing: {args:?}"
            );
        }
    }

    #[test]
    fn cdp_launch_args_respect_headless_and_ephemeral_port() {
        let profile = PathBuf::from(r"C:\Temp\edge-prof");
        let headful = build_cdp_launch_args(&LaunchOptions::persistent(profile.clone()), &profile);
        assert!(headful.contains(&"--remote-debugging-port=0".to_string()));
        assert!(!headful.contains(&"--headless=new".to_string()));

        let headless = build_cdp_launch_args(&LaunchOptions::headless(profile.clone()), &profile);
        assert!(headless.contains(&"--remote-debugging-port=0".to_string()));
        assert!(headless.contains(&"--headless=new".to_string()));
        assert_no_account_args(&headful);
        assert_no_account_args(&headless);
    }

    #[test]
    fn resolve_plain_profile_dir_strips_verbatim_prefix() {
        let verbatim = PathBuf::from(r"\\?\C:\WindAgent\browser\edge-profile");
        let resolved = resolve_plain_profile_dir(&verbatim).expect("resolve");
        assert_eq!(
            resolved,
            PathBuf::from(r"C:\WindAgent\browser\edge-profile")
        );
    }
}
