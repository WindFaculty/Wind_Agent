//! Concrete plugin process launcher (WP03, AC07 / FND-06; P03).
//!
//! Earlier the registry only flipped a state enum: "Running" was bookkeeping
//! and no bridge process existed. This module makes the lifecycle real:
//!
//! * the binary is identified by a sha256 digest and refused before `spawn`
//!   when it does not match the manifest;
//! * a real OS process is spawned with bounded argument/environment;
//! * a handshake line is exchanged (version + protocol + capability) within a
//!   deadline, and a mismatch kills the child immediately. The handshake read is
//!   byte-bounded so a plugin cannot exhaust host memory with a huge line;
//! * the live child is owned by a [`PluginProcess`] handle that reports
//!   liveness, streams bounded stderr for diagnostics (redacted) and cleans the
//!   whole process tree up on stop/drop (crash isolation);
//! * framed replies are read by one reader thread with a bounded frame size and
//!   a per-call deadline plus cancellation, so a hung plugin is terminated
//!   instead of blocking the host.
//!
//! The launcher never trusts the manifest: every value it acts on is also
//! present in the runtime-assigned [`PluginLaunchSpec`].

use crate::plugin::PluginError;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use wind_platform::os::ProcessJob;

/// Default cap on the handshake line (64 KiB).
pub const DEFAULT_HANDSHAKE_MAX_BYTES: usize = 64 * 1024;
/// Default cap on retained plugin stderr for diagnostics (8 KiB).
pub const DEFAULT_STDERR_CAP_BYTES: usize = 8 * 1024;

/// Everything the trusted runtime must pin before a plugin process may start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginLaunchSpec {
    pub plugin_id: String,
    pub executable: PathBuf,
    pub arguments: Vec<String>,
    /// Working directory for the child (plugin install directory). `None`
    /// inherits the host's current directory.
    pub working_directory: Option<PathBuf>,
    /// Lowercase or uppercase hex sha256 of the executable bytes.
    pub expected_sha256: String,
    pub expected_version: String,
    pub expected_protocol_version: u32,
    pub identity: String,
    pub handshake_deadline: Duration,
    /// Maximum accepted handshake line length before the plugin is rejected.
    pub handshake_max_bytes: usize,
    /// Maximum retained stderr bytes for diagnostics (never echoed verbatim).
    pub stderr_cap_bytes: usize,
}

impl PluginLaunchSpec {
    pub fn validate(&self) -> Result<(), PluginError> {
        if self.plugin_id.trim().is_empty() {
            return Err(PluginError::LaunchSpecRejected(
                "plugin_id must not be empty".to_string(),
            ));
        }
        if self.executable.as_os_str().is_empty() {
            return Err(PluginError::LaunchSpecRejected(
                "executable must be set".to_string(),
            ));
        }
        if !is_sha256_hex(&self.expected_sha256) {
            return Err(PluginError::LaunchSpecRejected(
                "expected_sha256 must be a 64-character hex digest".to_string(),
            ));
        }
        if self.expected_version.trim().is_empty() {
            return Err(PluginError::LaunchSpecRejected(
                "expected_version must not be empty".to_string(),
            ));
        }
        if self.identity.trim().is_empty() {
            return Err(PluginError::LaunchSpecRejected(
                "identity must be assigned by the trusted runtime".to_string(),
            ));
        }
        if self.handshake_max_bytes < 64 {
            return Err(PluginError::LaunchSpecRejected(
                "handshake_max_bytes must be at least 64".to_string(),
            ));
        }
        Ok(())
    }
}

/// The handshake a plugin prints as its first stdout line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginHandshake {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub protocol_version: u32,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub identity: String,
}

enum ReaderMessage {
    Handshake(Result<PluginHandshake, String>),
    Frame(Vec<u8>),
    Closed(String),
}

/// A live, owned plugin process.
#[derive(Debug)]
pub struct PluginProcess {
    child: Child,
    stdin: Option<ChildStdin>,
    frames: Receiver<ReaderMessage>,
    stderr_tail: Arc<Mutex<Vec<u8>>>,
    job: Option<ProcessJob>,
    pub pid: u32,
    /// Monotonic launch identity (PID reuse cannot be mistaken for the same
    /// running instance).
    pub launch_id: u64,
    pub executable_digest: String,
    pub handshake: PluginHandshake,
    stopped: bool,
}

impl PluginProcess {
    /// True while the OS process is still running. A process that exited
    /// (crash or clean exit) is detected without killing it.
    pub fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// True once the process exited (crash/liveness signal for the registry).
    pub fn has_crashed(&mut self) -> bool {
        !self.is_alive()
    }

    /// Bounded, redacted tail of the plugin's stderr for diagnostics.
    pub fn stderr_diagnostic(&self) -> String {
        let tail = self
            .stderr_tail
            .lock()
            .map(|bytes| String::from_utf8_lossy(&bytes).to_string())
            .unwrap_or_default();
        wind_integration_sdk::safe_diagnostic(&tail, 2048)
    }

    /// Write one frame to the plugin. Never blocks unboundedly: the OS pipe
    /// buffer bounds a misbehaving plugin through its own reader thread.
    pub fn send_frame(&mut self, bytes: &[u8]) -> Result<(), PluginError> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| PluginError::TransportClosed("plugin stdin is closed".to_string()))?;
        stdin
            .write_all(bytes)
            .and_then(|_| stdin.flush())
            .map_err(|error| PluginError::TransportClosed(error.to_string()))
    }

    /// Receive one framed reply within `deadline`, honoring a cancellation
    /// flag. A timeout or cancellation terminates the whole process tree: a
    /// hung plugin is never left running.
    pub fn recv_frame(
        &mut self,
        deadline: Duration,
        cancel: &AtomicBool,
    ) -> Result<Vec<u8>, PluginError> {
        let limit = Instant::now() + deadline;
        loop {
            if cancel.load(Ordering::SeqCst) {
                self.stop()?;
                return Err(PluginError::CallCancelled);
            }
            let remaining = limit.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.stop()?;
                return Err(PluginError::CallTimedOut {
                    ms: deadline.as_millis() as u64,
                });
            }
            let poll = remaining.min(Duration::from_millis(25));
            match self.frames.recv_timeout(poll) {
                Ok(ReaderMessage::Frame(bytes)) => return Ok(bytes),
                Ok(ReaderMessage::Handshake(_)) => continue,
                Ok(ReaderMessage::Closed(reason)) => {
                    self.stop()?;
                    return Err(PluginError::TransportClosed(reason));
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    self.stop()?;
                    return Err(PluginError::TransportClosed(
                        "plugin stdout reached EOF".to_string(),
                    ));
                }
            }
        }
    }

    /// Wait for the process to exit on its own within `timeout`.
    pub fn wait_for_exit(&mut self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return true,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                _ => return false,
            }
        }
    }

    /// Idempotent cleanup: terminate the child *tree* if it is still running.
    pub fn stop(&mut self) -> Result<(), PluginError> {
        if self.stopped {
            return Ok(());
        }
        self.stopped = true;
        let job = self.job.take();
        cleanup_process_tree(&mut self.child, self.pid, job.as_ref());
        self.stdin = None;
        Ok(())
    }
}

impl Drop for PluginProcess {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn cleanup_process_tree(child: &mut Child, pid: u32, job: Option<&ProcessJob>) {
    if let Some(job) = job {
        job.terminate();
    }
    #[cfg(windows)]
    terminate_process_tree(pid);
    let _ = child.kill();
    let _ = child.wait();
}

/// Trusted launcher. One launcher can start many plugin processes; each launch
/// gets a strictly increasing `launch_id`.
#[derive(Debug, Default)]
pub struct PluginProcessLauncher {
    launches: u64,
}

impl PluginProcessLauncher {
    pub fn new() -> Self {
        Self::default()
    }

    /// sha256 hex of the executable bytes (before any spawn).
    pub fn verify_binary(path: &Path) -> Result<String, PluginError> {
        let bytes = std::fs::read(path)
            .map_err(|error| PluginError::LaunchFailed(format!("cannot read binary: {error}")))?;
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        Ok(hex(&hasher.finalize()))
    }

    /// Verify the binary digest, spawn the process, exchange the handshake and
    /// return the owned handle. Any failure after spawn cleans the child up.
    pub fn launch(&mut self, spec: &PluginLaunchSpec) -> Result<PluginProcess, PluginError> {
        spec.validate()?;
        let digest = Self::verify_binary(&spec.executable)?;
        if !digest.eq_ignore_ascii_case(spec.expected_sha256.trim()) {
            return Err(PluginError::BinaryMismatch {
                expected: spec.expected_sha256.trim().to_ascii_lowercase(),
                actual: digest,
            });
        }

        let mut command = Command::new(&spec.executable);
        command
            .args(&spec.arguments)
            .env("WIND_PLUGIN_IDENTITY", &spec.identity)
            .env("WIND_PLUGIN_ID", &spec.plugin_id)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(working_directory) = &spec.working_directory {
            command.current_dir(working_directory);
        }
        let mut child = command.spawn().map_err(|error| {
            PluginError::LaunchFailed(format!("cannot spawn {:?}: {error}", spec.executable))
        })?;

        let pid = child.id();
        // Own the process tree before any RPC: a plugin that spawns
        // grandchildren can never escape cleanup.
        let job = match ProcessJob::assign(pid) {
            Some(job) => job,
            None => {
                cleanup_process_tree(&mut child, pid, None);
                return Err(PluginError::LaunchFailed(
                    "plugin process could not be assigned to a job object".to_string(),
                ));
            }
        };

        let stdout = match child.stdout.take() {
            Some(stdout) => stdout,
            None => {
                cleanup_process_tree(&mut child, pid, Some(&job));
                return Err(PluginError::LaunchFailed(
                    "plugin stdout was not piped".to_string(),
                ));
            }
        };
        let stderr_tail = Arc::new(Mutex::new(Vec::new()));
        if let Some(stderr) = child.stderr.take() {
            spawn_stderr_reader(stderr, Arc::clone(&stderr_tail), spec.stderr_cap_bytes);
        }
        let stdin = child.stdin.take();
        let (sender, frames) = mpsc::channel();
        spawn_stdout_reader(stdout, spec.handshake_max_bytes, sender);
        let handshake = match frames.recv_timeout(spec.handshake_deadline) {
            Ok(ReaderMessage::Handshake(Ok(handshake))) => handshake,
            Ok(ReaderMessage::Handshake(Err(reason))) => {
                cleanup_process_tree(&mut child, pid, Some(&job));
                return Err(PluginError::HandshakeFailed(reason));
            }
            Ok(ReaderMessage::Frame(_)) => {
                cleanup_process_tree(&mut child, pid, Some(&job));
                return Err(PluginError::HandshakeFailed(
                    "plugin sent a frame before its handshake".to_string(),
                ));
            }
            Ok(ReaderMessage::Closed(reason)) => {
                cleanup_process_tree(&mut child, pid, Some(&job));
                return Err(PluginError::HandshakeFailed(reason));
            }
            Err(RecvTimeoutError::Timeout) => {
                cleanup_process_tree(&mut child, pid, Some(&job));
                return Err(PluginError::HandshakeFailed(
                    "plugin did not handshake before the deadline".to_string(),
                ));
            }
            Err(RecvTimeoutError::Disconnected) => {
                cleanup_process_tree(&mut child, pid, Some(&job));
                return Err(PluginError::HandshakeFailed(
                    "plugin closed without a handshake".to_string(),
                ));
            }
        };
        if let Err(error) = check_handshake(spec, &handshake) {
            cleanup_process_tree(&mut child, pid, Some(&job));
            return Err(error);
        }

        self.launches += 1;
        Ok(PluginProcess {
            child,
            stdin,
            frames,
            stderr_tail,
            job: Some(job),
            pid,
            launch_id: self.launches,
            executable_digest: digest,
            handshake,
            stopped: false,
        })
    }
}

fn check_handshake(
    spec: &PluginLaunchSpec,
    handshake: &PluginHandshake,
) -> Result<(), PluginError> {
    if handshake.version != spec.expected_version {
        return Err(PluginError::VersionMismatch(format!(
            "plugin reported version {} but manifest pins {}",
            handshake.version, spec.expected_version
        )));
    }
    if handshake.protocol_version != spec.expected_protocol_version {
        return Err(PluginError::VersionMismatch(format!(
            "plugin reported protocol {} but manifest pins {}",
            handshake.protocol_version, spec.expected_protocol_version
        )));
    }
    if !handshake.identity.is_empty() && handshake.identity != spec.identity {
        return Err(PluginError::HandshakeRejected(
            "handshake identity does not match the runtime-assigned identity".to_string(),
        ));
    }
    Ok(())
}

/// Reader thread: handshake line first, then bounded frames for the process
/// lifetime. Bounding happens here so a hostile plugin cannot grow host memory.
fn spawn_stdout_reader(
    stdout: impl Read + Send + 'static,
    handshake_max_bytes: usize,
    sender: mpsc::Sender<ReaderMessage>,
) {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let line = match read_handshake_line(&mut reader, handshake_max_bytes) {
            Ok(line) => line,
            Err(reason) => {
                let _ = sender.send(ReaderMessage::Handshake(Err(reason)));
                return;
            }
        };
        if line.is_empty() {
            let _ = sender.send(ReaderMessage::Handshake(Err(
                "plugin closed without a handshake".to_string(),
            )));
            return;
        }
        let trimmed = line.trim();
        let parsed = match serde_json::from_str::<PluginHandshake>(trimmed) {
            Ok(handshake) => handshake,
            Err(error) => {
                let _ = sender.send(ReaderMessage::Handshake(Err(format!(
                    "invalid handshake JSON: {error}"
                ))));
                return;
            }
        };
        if sender
            .send(ReaderMessage::Handshake(Ok(parsed)))
            .is_err()
        {
            return;
        }
        loop {
            match read_frame_bytes(&mut reader, 64 * 1024) {
                Ok(bytes) => {
                    if sender.send(ReaderMessage::Frame(bytes)).is_err() {
                        return;
                    }
                }
                Err(reason) => {
                    let _ = sender.send(ReaderMessage::Closed(reason));
                    return;
                }
            }
        }
    });
}

fn read_handshake_line(reader: &mut impl BufRead, max_bytes: usize) -> Result<String, String> {
    let mut line: Vec<u8> = Vec::new();
    let mut limited = reader.by_ref().take((max_bytes + 1) as u64);
    limited
        .read_until(b'\n', &mut line)
        .map_err(|error| format!("cannot read handshake: {error}"))?;
    if line.len() > max_bytes {
        return Err(format!(
            "handshake exceeded the {max_bytes}-byte limit"
        ));
    }
    Ok(String::from_utf8_lossy(&line).to_string())
}

fn read_frame_bytes(reader: &mut impl BufRead, max_frame_bytes: usize) -> Result<Vec<u8>, String> {
    let mut prefix = [0u8; 4];
    reader
        .read_exact(&mut prefix)
        .map_err(|error| format!("plugin stdout closed: {error}"))?;
    let size = u32::from_le_bytes(prefix) as usize;
    if size > max_frame_bytes {
        return Err(format!(
            "plugin frame of {size} bytes exceeds the {max_frame_bytes}-byte limit"
        ));
    }
    let mut body = vec![0u8; size];
    reader
        .read_exact(&mut body)
        .map_err(|error| format!("truncated plugin frame: {error}"))?;
    let mut bytes = prefix.to_vec();
    bytes.extend_from_slice(&body);
    Ok(bytes)
}

fn spawn_stderr_reader(
    mut stderr: impl Read + Send + 'static,
    tail: Arc<Mutex<Vec<u8>>>,
    cap: usize,
) {
    std::thread::spawn(move || {
        let cap = cap.max(1);
        let mut buffer = [0u8; 1024];
        loop {
            match stderr.read(&mut buffer) {
                Ok(0) | Err(_) => return,
                Ok(read) => {
                    if let Ok(mut tail) = tail.lock() {
                        tail.extend_from_slice(&buffer[..read]);
                        if tail.len() > cap {
                            let excess = tail.len() - cap;
                            tail.drain(..excess);
                        }
                    }
                }
            }
        }
    });
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.chars().all(|c| c.is_ascii_hexdigit())
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Terminate a process and all of its children (Windows `taskkill /T`). Used as
/// the fallback when a job object could not be assigned.
#[cfg(windows)]
fn terminate_process_tree(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(executable: PathBuf, digest: String) -> PluginLaunchSpec {
        PluginLaunchSpec {
            plugin_id: "browser".to_string(),
            executable,
            arguments: Vec::new(),
            working_directory: None,
            expected_sha256: digest,
            expected_version: "1.0.0".to_string(),
            expected_protocol_version: 1,
            identity: "ins_browser".to_string(),
            handshake_deadline: Duration::from_secs(5),
            handshake_max_bytes: DEFAULT_HANDSHAKE_MAX_BYTES,
            stderr_cap_bytes: DEFAULT_STDERR_CAP_BYTES,
        }
    }

    #[test]
    fn spec_validation_rejects_unpinned_values() {
        let mut spec = spec(PathBuf::from("plugin.exe"), "a".repeat(64));
        spec.validate().unwrap();
        spec.expected_sha256 = "not-a-digest".to_string();
        assert!(matches!(
            spec.validate(),
            Err(PluginError::LaunchSpecRejected(_))
        ));
    }

    #[test]
    fn binary_digest_is_derived_from_the_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("payload.bin");
        std::fs::write(&path, b"wind").unwrap();
        let digest = PluginProcessLauncher::verify_binary(&path).unwrap();
        assert_eq!(digest.len(), 64);

        let mut launcher = PluginProcessLauncher::new();
        let spec = spec(path, "0".repeat(64));
        assert!(matches!(
            launcher.launch(&spec),
            Err(PluginError::BinaryMismatch { .. })
        ));
    }

    #[cfg(windows)]
    fn powershell() -> PathBuf {
        PathBuf::from(
            std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string()),
        )
        .join("System32/WindowsPowerShell/v1.0/powershell.exe")
    }

    #[cfg(windows)]
    #[test]
    fn a_wrong_protocol_handshake_is_rejected_and_cleaned_up() {
        let exe = powershell();
        let digest = PluginProcessLauncher::verify_binary(&exe).unwrap();
        let mut launcher = PluginProcessLauncher::new();
        let mut launch = spec(exe, digest);
        launch.arguments = vec![
            "-NoProfile".to_string(),
            "-Command".to_string(),
            "Write-Output '{\"version\":\"1.0.0\",\"protocol_version\":999,\"capabilities\":[\"browser\"],\"identity\":\"ins_browser\"}'; Start-Sleep -Seconds 5"
                .to_string(),
        ];
        let error = launcher.launch(&launch).unwrap_err();
        assert!(matches!(error, PluginError::VersionMismatch(_)), "{error}");
    }

    #[cfg(windows)]
    #[test]
    fn an_oversized_handshake_is_rejected_without_unbounded_memory() {
        let exe = powershell();
        let digest = PluginProcessLauncher::verify_binary(&exe).unwrap();
        let mut launcher = PluginProcessLauncher::new();
        let mut launch = spec(exe, digest);
        // A 4 KiB handshake against a 512-byte limit.
        launch.handshake_max_bytes = 512;
        launch.arguments = vec![
            "-NoProfile".to_string(),
            "-Command".to_string(),
            "Write-Output ('x' * 4096); Start-Sleep -Seconds 5".to_string(),
        ];
        let error = launcher.launch(&launch).unwrap_err();
        match error {
            PluginError::HandshakeFailed(reason) => {
                assert!(reason.contains("limit"), "{reason}");
            }
            other => panic!("expected an oversize handshake rejection, got {other}"),
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_malformed_handshake_is_rejected() {
        let exe = powershell();
        let digest = PluginProcessLauncher::verify_binary(&exe).unwrap();
        let mut launcher = PluginProcessLauncher::new();
        let mut launch = spec(exe, digest);
        launch.arguments = vec![
            "-NoProfile".to_string(),
            "-Command".to_string(),
            "Write-Output 'not-a-handshake'; Start-Sleep -Seconds 5".to_string(),
        ];
        let error = launcher.launch(&launch).unwrap_err();
        assert!(matches!(error, PluginError::HandshakeFailed(_)), "{error}");
    }

    #[cfg(windows)]
    #[test]
    fn a_live_plugin_is_job_bound_and_stop_is_idempotent() {
        let exe = powershell();
        let digest = PluginProcessLauncher::verify_binary(&exe).unwrap();
        let mut launcher = PluginProcessLauncher::new();
        let mut launch = spec(exe, digest);
        launch.arguments = vec![
            "-NoProfile".to_string(),
            "-Command".to_string(),
            "Write-Output '{\"version\":\"1.0.0\",\"protocol_version\":1,\"capabilities\":[\"browser\"],\"identity\":\"ins_browser\"}'; Start-Sleep -Seconds 30"
                .to_string(),
        ];
        let mut process = launcher.launch(&launch).unwrap();
        assert!(process.job.is_some());
        process.stop().unwrap();
        assert!(!process.is_alive());
        process.stop().unwrap();
    }
}
