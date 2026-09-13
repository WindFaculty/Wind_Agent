//! `std::process` launcher used outside Windows. AppContainer is a Windows
//! mechanism; requesting it here fails the launch instead of degrading.

use crate::error::PlatformError;
use crate::process::{
    CapturedOutput, ProcessOutcome, ProcessSandbox, ProcessSpec, ProcessState, ProcessStatus,
};
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};
use wind_kernel::CancellationToken;

pub struct LiveProcess {
    pid: u32,
    child: Mutex<std::process::Child>,
    executable: String,
}

impl LiveProcess {
    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn status(&self, process_id: &str) -> ProcessStatus {
        ProcessStatus {
            process_id: process_id.to_string(),
            pid: self.pid,
            executable: self.executable.clone(),
            running: self
                .child
                .lock()
                .map(|mut child| child.try_wait().ok().flatten().is_none())
                .unwrap_or(false),
        }
    }

    pub fn write_stdin(&self, bytes: &[u8]) -> Result<(), PlatformError> {
        let mut guard = self
            .child
            .lock()
            .map_err(|_| PlatformError::Invariant("child lock poisoned".to_string()))?;
        let handle = guard
            .stdin
            .as_mut()
            .ok_or_else(|| PlatformError::ProcessClosed("no stdin".to_string()))?;
        handle
            .write_all(bytes)
            .map_err(|error| PlatformError::ProcessClosed(format!("stdin write failed: {error}")))
    }

    pub fn terminate(&self) {
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
        }
    }

    pub fn wait(
        &self,
        process_id: &str,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<ProcessOutcome, PlatformError> {
        let deadline = Instant::now() + timeout;
        let mut state = ProcessState::Exited;
        let mut status = None;
        loop {
            if cancel.is_cancelled() {
                state = ProcessState::Cancelled;
                break;
            }
            if Instant::now() >= deadline {
                state = ProcessState::TimedOut;
                break;
            }
            let waited = self
                .child
                .lock()
                .map_err(|_| PlatformError::Invariant("child lock poisoned".to_string()))?
                .try_wait()
                .map_err(|error| PlatformError::ProcessSpawn(error.to_string()))?;
            if let Some(exited) = waited {
                status = Some(exited);
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        let mut tree_terminated = true;
        if state != ProcessState::Exited {
            if let Ok(mut child) = self.child.lock() {
                let _ = child.kill();
                if child.wait().is_err() {
                    tree_terminated = false;
                }
            }
        }
        let code = status.and_then(|status| status.code());
        let mut guard = self
            .child
            .lock()
            .map_err(|_| PlatformError::Invariant("child lock poisoned".to_string()))?;
        Ok(ProcessOutcome {
            process_id: process_id.to_string(),
            pid: self.pid,
            state,
            exit_code: if state == ProcessState::Exited {
                code
            } else {
                None
            },
            stdout: guard.stdout.take().and_then(read_all).unwrap_or_default(),
            stderr: guard.stderr.take().and_then(read_all).unwrap_or_default(),
            duration_ms: 0,
            tree_terminated,
        })
    }
}

fn read_all(mut reader: impl Read) -> Option<CapturedOutput> {
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).ok()?;
    Some(CapturedOutput {
        text: String::from_utf8_lossy(&bytes).to_string(),
        total_bytes: bytes.len() as u64,
        truncated: false,
    })
}

pub fn spawn(spec: &ProcessSpec, _process_id: &str) -> Result<LiveProcess, PlatformError> {
    if !spec.cwd.is_dir() {
        return Err(PlatformError::InvalidArguments(format!(
            "working directory does not exist: {}",
            spec.cwd.display()
        )));
    }
    if matches!(spec.sandbox, ProcessSandbox::AppContainer(_)) {
        return Err(PlatformError::SandboxUnsupported(
            "AppContainer process isolation is only available on Windows".to_string(),
        ));
    }
    let mut command = Command::new(&spec.executable);
    command
        .args(&spec.args)
        .current_dir(&spec.cwd)
        .env_clear()
        .envs(&spec.env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| PlatformError::ProcessSpawn(error.to_string()))?;
    let pid = child.id();
    if let Some(bytes) = &spec.stdin {
        if let Some(stdin) = child.stdin.as_mut() {
            let _ = stdin.write_all(bytes);
        }
    }
    drop(child.stdin.take());
    Ok(LiveProcess {
        pid,
        child: Mutex::new(child),
        executable: spec.executable.clone(),
    })
}

/// No verbatim prefixes outside Windows.
pub fn plain_path(path: &std::path::Path) -> std::path::PathBuf {
    path.to_path_buf()
}
