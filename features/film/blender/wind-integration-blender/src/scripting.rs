//! Headless `bpy` script generation and execution (WP10.1/WP10.2).
//!
//! Blender is driven the supported way: a generated Python program is run with
//! `blender --background --factory-startup --python <script>`. Scripts report
//! structured data by printing a single line prefixed with [`RESULT_MARKER`],
//! which the runner parses back into Rust. Every invocation is
//! `--background`: WP10 never needs a GUI for data operations.
//!
//! The runner owns process mechanics (capture, timeout, cancellation) and
//! cleans up the generated script. The profile and pipeline modules compose
//! concrete scripts on top of [`BpyScript`].

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::discovery::BlenderInstall;
use crate::error::{io_error, BlenderError};

/// Marker that opens the machine-readable result line.
pub const RESULT_MARKER: &str = "WIND_RESULT=";

/// A generated Python program plus the arguments appended after `--`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BpyScript {
    source: String,
    args: Vec<String>,
}

impl BpyScript {
    pub fn new(source: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            args: Vec::new(),
        }
    }

    /// Append one positional argument passed to Python's `sys.argv` after `--`.
    pub fn with_arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn args(&self) -> &[String] {
        &self.args
    }
}

/// The result of one headless Blender run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptOutcome {
    /// Non-empty stdout lines, verbatim.
    pub stdout: Vec<String>,
    /// Non-empty stderr lines, verbatim.
    pub stderr: Vec<String>,
    /// The parsed JSON payload from the single result line, when present.
    pub result: Option<serde_json::Value>,
    pub elapsed_ms: u64,
}

impl ScriptOutcome {
    /// Extract the result payload or fail with a typed error.
    pub fn require_result(&self) -> Result<serde_json::Value, BlenderError> {
        self.result
            .clone()
            .ok_or_else(|| BlenderError::MissingResult {
                marker: RESULT_MARKER.to_string(),
            })
    }

    /// Find the first stdout line containing `needle`.
    pub fn stdout_contains(&self, needle: &str) -> bool {
        self.stdout.iter().any(|line| line.contains(needle))
    }
}

/// Runs generated `bpy` scripts against one Blender install.
#[derive(Debug, Clone)]
pub struct BlenderScriptRunner {
    install: BlenderInstall,
    script_dir: PathBuf,
    timeout: Duration,
    poll_interval: Duration,
    cancel: Arc<AtomicBool>,
}

impl BlenderScriptRunner {
    /// A runner that stages scripts under `script_dir`.
    pub fn new(install: BlenderInstall, script_dir: impl AsRef<Path>) -> Self {
        Self {
            install,
            script_dir: script_dir.as_ref().to_path_buf(),
            timeout: Duration::from_secs(120),
            poll_interval: Duration::from_millis(20),
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn install(&self) -> &BlenderInstall {
        &self.install
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// A cancellation handle that terminates an in-flight process.
    pub fn cancel_handle(&self) -> CancelHandle {
        CancelHandle {
            flag: self.cancel.clone(),
        }
    }

    /// Run one script to completion.
    pub fn run(&self, script: &BpyScript) -> Result<ScriptOutcome, BlenderError> {
        if self.install.is_mock() {
            return Err(BlenderError::Launch {
                path: self.install.executable().display().to_string(),
                message: "mock installs cannot execute scripts; script the fixture runner"
                    .to_string(),
            });
        }
        crate::discovery::ensure_dir(&self.script_dir)?;
        let path = self.stage(script)?;
        let outcome = self.run_path(&path, script.args());
        std::fs::remove_file(&path).ok();
        outcome
    }

    /// Run a script that also renders: Blender-native `--render-output`,
    /// `--render-format PNG` and `-f <frame>` are passed before `--python` so
    /// the still is written by Blender itself, not by the script.
    pub fn run_render(
        &self,
        script: &BpyScript,
        output_prefix: &Path,
        frame: u32,
    ) -> Result<ScriptOutcome, BlenderError> {
        if self.install.is_mock() {
            return Err(BlenderError::Launch {
                path: self.install.executable().display().to_string(),
                message: "mock installs cannot execute scripts; script the fixture runner"
                    .to_string(),
            });
        }
        crate::discovery::ensure_dir(&self.script_dir)?;
        if let Some(parent) = output_prefix.parent() {
            crate::discovery::ensure_dir(parent)?;
        }
        let path = self.stage(script)?;
        let outcome = self.run_script_with(
            &path,
            script.args(),
            &[
                "--render-output".to_string(),
                output_prefix.to_string_lossy().to_string(),
                "--render-format".to_string(),
                "PNG".to_string(),
                "-f".to_string(),
                frame.to_string(),
            ],
        );
        std::fs::remove_file(&path).ok();
        outcome
    }

    /// Run a staged script path with extra positional arguments after `--`.
    pub fn run_path(&self, script: &Path, args: &[String]) -> Result<ScriptOutcome, BlenderError> {
        self.run_script_with(script, args, &[])
    }

    fn run_script_with(
        &self,
        script: &Path,
        args: &[String],
        blender_args: &[String],
    ) -> Result<ScriptOutcome, BlenderError> {
        if self.cancel.load(Ordering::SeqCst) {
            return Err(BlenderError::Cancelled);
        }

        let mut command = Command::new(self.install.executable());
        command.arg("--background").arg("--factory-startup");
        command.args(blender_args);
        command
            .arg("--python")
            .arg(script)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if !args.is_empty() {
            command.arg("--").args(args);
        }

        let started = Instant::now();
        let child = command.spawn().map_err(|error| BlenderError::Launch {
            path: self.install.executable().display().to_string(),
            message: error.to_string(),
        })?;

        let output = wait_with_deadline(child, self.timeout, self.poll_interval, &self.cancel)?;
        let elapsed_ms = started.elapsed().as_millis() as u64;

        if !output.status.success() {
            return Err(BlenderError::ProcessFailed {
                code: output.status.code().unwrap_or(-1),
                stderr: tail(&output.stderr),
            });
        }

        let stdout = non_empty_lines(&output.stdout);
        Ok(ScriptOutcome {
            result: parse_result(&stdout),
            stdout,
            stderr: non_empty_lines(&output.stderr),
            elapsed_ms,
        })
    }

    fn stage(&self, script: &BpyScript) -> Result<PathBuf, BlenderError> {
        let name = format!(
            "wind_bpy_{}_{}.py",
            std::process::id(),
            crate::manifest::now_ms()
        );
        let path = self.script_dir.join(name);
        std::fs::write(&path, script.source()).map_err(io_error)?;
        Ok(path)
    }
}

/// A cancellation handle for one in-flight operation.
#[derive(Debug, Clone)]
pub struct CancelHandle {
    flag: Arc<AtomicBool>,
}

impl CancelHandle {
    /// Request cancellation; the runner terminates the process on its next poll.
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }
}

struct CapturedOutput {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}

/// One reader thread per pipe, started the moment the child is spawned.
///
/// A pipe buffer is finite (64 KiB on Windows); a child that writes past it
/// blocks inside `write` and never exits. Polling `try_wait` while nobody
/// drains the pipes therefore deadlocks a run that has already finished its
/// work, so both pipes are read to EOF by their own threads for the whole
/// lifetime of the child.
struct PipeDrain {
    stdout: JoinHandle<std::io::Result<String>>,
    stderr: JoinHandle<std::io::Result<String>>,
}

impl PipeDrain {
    /// Take the child's pipes and start draining them concurrently.
    fn start(child: &mut Child) -> Option<Self> {
        Some(Self {
            stdout: spawn_reader(child.stdout.take()?),
            stderr: spawn_reader(child.stderr.take()?),
        })
    }

    /// Block until both pipes reach EOF and return their contents. Consuming
    /// `self` makes this a one-shot call; dropping the value instead detaches
    /// the threads, which is what the abort paths want.
    fn join(self) -> (String, String) {
        (collect(self.stdout), collect(self.stderr))
    }
}

/// Read one pipe to EOF on a dedicated thread.
fn spawn_reader<R: Read + Send + 'static>(pipe: R) -> JoinHandle<std::io::Result<String>> {
    std::thread::spawn(move || {
        let mut raw = Vec::new();
        let mut pipe = pipe;
        pipe.read_to_end(&mut raw)?;
        Ok(String::from_utf8_lossy(&raw).to_string())
    })
}

fn collect(reader: JoinHandle<std::io::Result<String>>) -> String {
    match reader.join() {
        Ok(Ok(text)) => text,
        Ok(Err(error)) => format!("<unreadable blender output: {error}>"),
        Err(_) => "<blender output reader panicked>".to_string(),
    }
}

/// Wait for a child with a deadline and cancellation, killing the whole
/// process tree on either. The pipes are drained for the entire wait.
fn wait_with_deadline(
    mut child: Child,
    timeout: Duration,
    poll_interval: Duration,
    cancel: &AtomicBool,
) -> Result<CapturedOutput, BlenderError> {
    let drain = PipeDrain::start(&mut child);
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => {
                terminate(&mut child);
                // `terminate` already reaped the child. The reader threads are
                // detached rather than joined: a descendant that outlived the
                // tree kill could still hold a pipe write handle, and blocking
                // on it would turn a bounded abort into a hang.
                drop(drain);
                return Err(io_error(format!("cannot poll blender process: {error}")));
            }
        }
        if cancel.load(Ordering::SeqCst) {
            terminate(&mut child);
            drop(drain);
            return Err(BlenderError::Cancelled);
        }
        if started.elapsed() >= timeout {
            terminate(&mut child);
            drop(drain);
            return Err(BlenderError::Timeout {
                timeout_ms: timeout.as_millis() as u64,
            });
        }
        std::thread::sleep(poll_interval);
    };

    // The child is reaped by `try_wait`, so the write ends of both pipes are
    // closed and the readers are already at or near EOF.
    let (stdout, stderr) = drain.map(PipeDrain::join).unwrap_or_default();
    Ok(CapturedOutput {
        status,
        stdout,
        stderr,
    })
}

/// Terminate a process and its children, then reap it. Windows uses
/// `taskkill /T`; other platforms signal the child directly. The trailing
/// `wait` is what closes the zombie: an abort path that only killed the child
/// would leave the process unreaped.
fn terminate(child: &mut Child) {
    #[cfg(windows)]
    {
        use std::process::Command as StdCommand;
        let _ = StdCommand::new("taskkill")
            .args(["/PID", &child.id().to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn non_empty_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty())
        .map(str::to_string)
        .collect()
}

fn parse_result(lines: &[String]) -> Option<serde_json::Value> {
    let line = lines
        .iter()
        .rev()
        .find_map(|line| line.strip_prefix(RESULT_MARKER))?;
    serde_json::from_str(line.trim()).ok()
}

fn tail(text: &str) -> String {
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let start = lines.len().saturating_sub(8);
    lines[start..].join(" | ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn result_line_is_parsed() {
        let lines = vec![
            "noise".to_string(),
            format!("{RESULT_MARKER}{{\"objects\": 3}}"),
        ];
        let value = parse_result(&lines).unwrap();
        assert_eq!(value["objects"], 3);
    }

    #[test]
    fn a_missing_result_is_a_typed_error() {
        let outcome = ScriptOutcome {
            stdout: vec!["nothing".to_string()],
            stderr: vec![],
            result: None,
            elapsed_ms: 1,
        };
        assert_eq!(
            outcome.require_result().unwrap_err().code(),
            "BLENDER_MISSING_RESULT"
        );
    }

    /// A stand-in for `blender` that ignores its argument vector and floods
    /// both pipes. `bpy` scripts print a whole `SceneInspectionReport` on one
    /// `WIND_RESULT=` line, so a few hundred objects overflow the 64 KiB pipe
    /// buffer; the runner must still finish instead of dead-locking on a
    /// `write` the parent never reads.
    const FLOOD_LINES: usize = 600;
    const FLOOD_WIDTH: usize = 300;

    fn write_flood_script(path: &Path, trailing: &str) {
        let filler = "x".repeat(FLOOD_WIDTH);
        let body = if cfg!(windows) {
            let mut script = String::from("@echo off\r\n");
            for tag in ["OUT", "ERR"] {
                let tail = if tag == "ERR" { " 1>&2" } else { "" };
                script.push_str(&format!(
                    "for /L %%i in (1,1,{FLOOD_LINES}) do echo {tag}-%%i {filler}{tail}\r\n"
                ));
            }
            script.push_str(&format!(
                "echo {RESULT_MARKER}{{\"objects\": 7}}\r\n{trailing}\r\n"
            ));
            script
        } else {
            let mut script = String::from("#!/bin/sh\ni=0\nwhile [ $i -lt ");
            script.push_str(&format!("{FLOOD_LINES} ]; do\n"));
            for tag in ["OUT", "ERR"] {
                let tail = if tag == "ERR" { " 1>&2" } else { "" };
                script.push_str(&format!("  printf '{tag}-%s {filler}\\n' \"$i\"{tail}\n"));
            }
            script.push_str("  i=$((i+1))\ndone\n");
            script.push_str(&format!("printf '{RESULT_MARKER}{{\"objects\": 7}}\\n'\n"));
            script.push_str(trailing);
            script.push('\n');
            script
        };
        std::fs::write(path, body).expect("write flood script");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        }
    }

    /// Build a scratch dir plus a runner whose "blender" is a flood emitter
    /// that has not been written yet. Returns the emitter path so each test can
    /// choose whether the child finishes or hangs.
    fn flood_fixture(tag: &str) -> (PathBuf, PathBuf, BlenderScriptRunner) {
        let root = std::env::temp_dir().join(format!(
            "wind_blender_pipe_{tag}_{}_{}",
            std::process::id(),
            crate::manifest::now_ms()
        ));
        let script_dir = root.join("scripts");
        crate::discovery::ensure_dir(&script_dir).expect("script dir");
        let emitter = root.join(if cfg!(windows) {
            "flood.bat"
        } else {
            "flood.sh"
        });
        let install = crate::discovery::parse_probe("Blender 4.5.12 LTS", emitter.clone())
            .expect("fixture install");
        assert!(!install.is_mock());
        let runner = BlenderScriptRunner::new(install, &script_dir);
        (root, emitter, runner)
    }

    #[test]
    fn a_child_that_floods_both_pipes_still_completes() {
        // stdout and stderr each carry well over one pipe buffer, and the
        // result line comes last so it is only reachable if both drains kept
        // up with the child.
        let (root, emitter, runner) = flood_fixture("flood");
        write_flood_script(&emitter, if cfg!(windows) { "exit /b 0" } else { "exit 0" });

        let outcome = runner
            .with_timeout(Duration::from_secs(120))
            .run(&BpyScript::new("# flood fixture\n"))
            .expect("a flooded child must complete, not time out");

        assert_eq!(outcome.result.as_ref().unwrap()["objects"], 7);
        let stdout_bytes: usize = outcome.stdout.iter().map(String::len).sum();
        let stderr_bytes: usize = outcome.stderr.iter().map(String::len).sum();
        assert!(
            stdout_bytes > 64 * 1024,
            "stdout fixture was only {stdout_bytes} bytes"
        );
        assert!(
            stderr_bytes > 64 * 1024,
            "stderr fixture was only {stderr_bytes} bytes"
        );
        assert!(outcome.stdout.iter().any(|l| l.starts_with("OUT-")));
        assert!(outcome.stderr.iter().any(|l| l.starts_with("ERR-")));

        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_hanging_child_still_times_out_and_is_killed() {
        // Floods first, so when the deadline fires the child is still blocked
        // on a full pipe; the kill and reap path has to work anyway.
        let (root, emitter, runner) = flood_fixture("hang");
        write_flood_script(
            &emitter,
            if cfg!(windows) {
                "ping -n 60 127.0.0.1 >nul"
            } else {
                "sleep 60"
            },
        );

        let error = runner
            .with_timeout(Duration::from_millis(1_500))
            .run(&BpyScript::new("# hang fixture\n"))
            .expect_err("a hanging child must hit the deadline");

        assert_eq!(error.code(), "BLENDER_TIMEOUT");
        assert!(
            matches!(error, BlenderError::Timeout { .. }),
            "unexpected error: {error}"
        );

        std::fs::remove_dir_all(&root).ok();
    }
}
