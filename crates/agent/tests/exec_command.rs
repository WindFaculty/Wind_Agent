#![cfg(windows)]

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use tokio_util::sync::CancellationToken;
use windagent_agent::exec::{
    ExecError, HEAD_BYTES, OutputSink, RunSpec, RunStatus, Shell, ShellFlavor, TAIL_BYTES,
    is_scrubbed_variable, run_command,
};
use windagent_platform::job;
use windagent_protocol::v3::ContentRef;

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "windagent-agent-{prefix}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
struct MemorySink(Mutex<Vec<u8>>);

impl OutputSink for MemorySink {
    fn put_large(&self, bytes: &[u8]) -> Result<ContentRef, ExecError> {
        self.0.lock().expect("sink lock").extend_from_slice(bytes);
        Ok(ContentRef::new("cas:test"))
    }
}

impl MemorySink {
    fn len(&self) -> usize {
        self.0.lock().expect("sink lock").len()
    }
}

fn wait_for_file(path: &Path) -> Option<String> {
    for _ in 0..300 {
        if let Ok(contents) = fs::read_to_string(path)
            && !contents.trim().is_empty()
        {
            return Some(contents.trim().to_string());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

#[tokio::test]
async fn echo_output_exits_zero_for_cmd_and_pwsh() {
    let directory = TempDir::new("echo");

    let cmd = RunSpec::new(r#"echo "hello world""#, Shell::Cmd, directory.path());
    let result = run_command(cmd, None, CancellationToken::new(), |_| {})
        .await
        .expect("run cmd");
    assert_eq!(result.status, RunStatus::Exited { code: 0 });
    assert_eq!(result.exit_code, Some(0));
    assert_eq!(result.shell, ShellFlavor::Cmd);
    assert!(
        result.head.to_lowercase().contains("hello world"),
        "{:?}",
        result.head
    );

    let pwsh = RunSpec::new("Write-Output hello", Shell::Pwsh, directory.path());
    let result = run_command(pwsh, None, CancellationToken::new(), |_| {})
        .await
        .expect("run pwsh");
    assert_eq!(result.status, RunStatus::Exited { code: 0 });
    assert!(matches!(
        result.shell,
        ShellFlavor::Pwsh | ShellFlavor::WindowsPowershell
    ));
    assert!(result.head.contains("hello"), "{:?}", result.head);
}

#[tokio::test]
async fn non_zero_exit_code_is_reported() {
    let directory = TempDir::new("exit");
    let spec = RunSpec::new("exit /b 3", Shell::Cmd, directory.path());
    let result = run_command(spec, None, CancellationToken::new(), |_| {})
        .await
        .expect("run cmd");
    assert_eq!(result.status, RunStatus::Exited { code: 3 });
    assert_eq!(result.exit_code, Some(3));
}

#[tokio::test]
async fn large_output_keeps_head_and_tail_and_streams_to_the_sink() {
    let directory = TempDir::new("large");
    let sink = MemorySink::default();
    let spec = RunSpec::new(
        "[Console]::Out.Write(('x' * (5 * 1024 * 1024)))",
        Shell::Pwsh,
        directory.path(),
    );
    let result = run_command(spec, Some(&sink), CancellationToken::new(), |_| {})
        .await
        .expect("run large output");
    assert_eq!(result.status, RunStatus::Exited { code: 0 });
    assert_eq!(result.total_bytes, 5 * 1024 * 1024);
    assert_eq!(result.head.len(), HEAD_BYTES);
    assert_eq!(result.tail.len(), TAIL_BYTES);
    assert!(result.truncated);
    assert_eq!(result.content_ref, Some(ContentRef::new("cas:test")));
    assert_eq!(sink.len(), 5 * 1024 * 1024);
}

#[tokio::test]
async fn timeout_kills_the_process_tree() {
    let directory = TempDir::new("timeout");
    let pid_file = directory.path().join("child.pid");
    let script = format!(
        "$p = Start-Process -FilePath ping -ArgumentList '-n','30','127.0.0.1' -PassThru; \
         Set-Content -LiteralPath '{}' -Value $p.Id; Wait-Process -Id $p.Id",
        pid_file.display()
    );
    let mut spec = RunSpec::new(script, Shell::Pwsh, directory.path());
    spec.timeout = Duration::from_secs(3);
    let started = Instant::now();
    let result = run_command(spec, None, CancellationToken::new(), |_| {})
        .await
        .expect("run timed out command");
    assert_eq!(result.status, RunStatus::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(5));

    let child_pid: u32 = wait_for_file(&pid_file)
        .expect("child pid file")
        .parse()
        .expect("child pid");
    assert!(
        !job::is_process_alive(result.root_pid),
        "root process survived"
    );
    assert!(!job::is_process_alive(child_pid), "child process survived");
}

#[tokio::test]
async fn cancel_returns_quickly_and_kills_the_process() {
    let directory = TempDir::new("cancel");
    let spec = RunSpec::new("Start-Sleep -Seconds 30", Shell::Pwsh, directory.path());
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(400)).await;
        trigger.cancel();
    });
    let started = Instant::now();
    let result = run_command(spec, None, cancel, |_| {})
        .await
        .expect("run cancelled command");
    assert_eq!(result.status, RunStatus::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(
        !job::is_process_alive(result.root_pid),
        "process survived cancel"
    );
}

#[tokio::test]
async fn environment_is_scrubbed_of_windagent_and_provider_keys() {
    let Some(name) = std::env::vars_os()
        .map(|(name, _)| name)
        .find(|name| is_scrubbed_variable(name))
    else {
        return; // no scrubbed variable exists in this environment
    };
    let name = name.to_string_lossy().replace('\'', "''");
    let directory = TempDir::new("env");
    let script = format!(
        "if ([Environment]::GetEnvironmentVariable('{name}')) {{ 'LEAK' }} else {{ 'CLEAN' }}"
    );
    let spec = RunSpec::new(script, Shell::Pwsh, directory.path());
    let result = run_command(spec, None, CancellationToken::new(), |_| {})
        .await
        .expect("run env probe");
    assert!(result.head.contains("CLEAN"), "head: {:?}", result.head);
    assert!(!result.head.contains("LEAK"), "head: {:?}", result.head);
}

#[tokio::test]
async fn progress_callback_is_throttled_to_250_ms() {
    let directory = TempDir::new("progress");
    let spec = RunSpec::new(
        "1..6 | ForEach-Object { Write-Output \"tick $_\"; Start-Sleep -Milliseconds 150 }",
        Shell::Pwsh,
        directory.path(),
    );
    let mut stamps = Vec::new();
    let result = run_command(spec, None, CancellationToken::new(), |_preview| {
        stamps.push(Instant::now());
    })
    .await
    .expect("run progress command");
    assert_eq!(result.status, RunStatus::Exited { code: 0 });
    assert!(
        stamps.len() >= 2,
        "expected at least two previews, got {stamps:?}"
    );
    for pair in stamps.windows(2) {
        assert!(
            pair[1].duration_since(pair[0]) >= Duration::from_millis(200),
            "progress fired too often: {pair:?}"
        );
    }
}
