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

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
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
    status: std::process::ExitStatus,
    stdout: String,
    stderr: String,
}

/// Wait for a child with a deadline and cancellation, killing the whole
/// process tree on either.
fn wait_with_deadline(
    mut child: Child,
    timeout: Duration,
    poll_interval: Duration,
    cancel: &AtomicBool,
) -> Result<CapturedOutput, BlenderError> {
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {}
            Err(error) => {
                terminate(&mut child);
                return Err(io_error(format!("cannot poll blender process: {error}")));
            }
        }
        if cancel.load(Ordering::SeqCst) {
            terminate(&mut child);
            return Err(BlenderError::Cancelled);
        }
        if started.elapsed() >= timeout {
            terminate(&mut child);
            return Err(BlenderError::Timeout {
                timeout_ms: timeout.as_millis() as u64,
            });
        }
        std::thread::sleep(poll_interval);
    }

    let output = child
        .wait_with_output()
        .map_err(|error| io_error(format!("cannot collect blender output: {error}")))?;
    Ok(CapturedOutput {
        status: output.status,
        stdout: String::from_utf8_lossy(&output.stdout).to_string(),
        stderr: String::from_utf8_lossy(&output.stderr).to_string(),
    })
}

/// Terminate a process and its children. Windows uses `taskkill /T`; other
/// platforms signal the child directly.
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
}
