//! run_command: job-sandboxed shell execution (DES-G3-032).

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use windagent_policy::{
    Action, CanonicalPath, CommandContext, PathFacts, SandboxBackend as PolicySandboxBackend,
    Shell, is_protected_path,
};
use windagent_protocol::v3::{ContentRef, HostSettings, SandboxMode, ToolKind, ToolStatus};
use windagent_store::ObjectStore;
use windagent_workspace::PathError;
use windagent_workspace::error::WorkspaceError;

use crate::exec::{
    self, ExecError, OutputPreview, OutputSink, RunSpec, RunStatus, SandboxBackend, SandboxSpec,
};
use crate::tools::{DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, params_schema};

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CommandShell {
    Pwsh,
    Cmd,
}

impl From<CommandShell> for Shell {
    fn from(value: CommandShell) -> Self {
        match value {
            CommandShell::Pwsh => Self::Pwsh,
            CommandShell::Cmd => Self::Cmd,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunCommandParams {
    /// Command line to run.
    pub command: String,
    /// Working directory; defaults to the workspace root.
    #[serde(default)]
    pub cwd: Option<String>,
    /// Timeout in seconds (1 to 1800); defaults to 120.
    #[serde(default)]
    pub timeout_s: Option<u64>,
    /// `pwsh` (default) or `cmd`.
    #[serde(default)]
    pub shell: Option<CommandShell>,
    /// Run with the job_only backend after a one-time install/download
    /// approval. Needed for HTTPS through Schannel, which the restricted token
    /// blocks.
    #[serde(default)]
    pub network: bool,
}

pub struct RunCommand;

impl Tool for RunCommand {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "run_command".to_string(),
            description: "Run a shell command inside the workspace in a Job Object, by default under a restricted token. Use it for builds, tests and programs, not for file search. HTTPS through Schannel is blocked by the restricted token; re-run the same command with network: true (one-time install/download approval) to use the job_only backend. Output is capped and the whole process tree is killed on timeout or cancel.".to_string(),
            parameters: params_schema::<RunCommandParams>(),
            kind: ToolKind::Exec,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(&self, args: &Value, ctx: &ToolContext) -> Result<Vec<Action>, String> {
        let params: RunCommandParams =
            serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
        let shell = params.shell.unwrap_or(CommandShell::Pwsh).into();
        let (cwd, cwd_inside) = cwd_facts(ctx, params.cwd.as_deref())?;
        let profile = ctx
            .workspace
            .profile()
            .root()
            .to_string_lossy()
            .into_owned();
        let root = ctx.workspace.display_root().to_string_lossy().into_owned();
        let canonical_cwd = cwd.to_string_lossy().into_owned();
        Ok(vec![Action::RunCommand {
            command_line: params.command,
            shell,
            cwd: PathFacts {
                inside_workspace: cwd_inside,
                is_secret: false,
                is_protected: is_protected_path(&canonical_cwd, &profile, &root),
            },
            workspace_root: CanonicalPath::new(&root),
            secret_dirs: ctx.secret_dirs(),
            network: params.network,
        }])
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: RunCommandParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => return ToolOutcome::error(format!("Tham số không hợp lệ: {error}")),
            };
            let shell = params.shell.unwrap_or(CommandShell::Pwsh).into();
            let cwd = match resolve_cwd(ctx, params.cwd.as_deref()) {
                Ok(cwd) => cwd,
                Err(error) => return ToolOutcome::error(error.to_string()),
            };
            let cwd_display = cwd.to_string_lossy().into_owned();
            let command_line = params.command.clone();
            let mut spec = RunSpec::new(params.command, shell, cwd);
            let mode = sandbox_mode(ctx);
            let root = ctx.workspace.display_root().to_string_lossy().into_owned();
            let secret_dirs = ctx.secret_dirs();
            let root_canonical = CanonicalPath::new(&root);
            let classification = windagent_policy::classify(
                &command_line,
                shell,
                &CommandContext {
                    workspace_root: &root_canonical,
                    secret_dirs: &secret_dirs,
                },
            );
            let policy_backend =
                windagent_policy::sandbox_backend(mode, &classification, params.network);
            // Unknown revocation state forces the restricted path, where
            // `run_command` refuses the command fail-closed.
            let revoked = mode == SandboxMode::Restricted
                && windagent_platform::sandbox::is_workspace_write_revoked(
                    ctx.workspace.profile().root(),
                    ctx.workspace.display_root(),
                )
                .unwrap_or(true);
            let sandbox_mode = if revoked {
                SandboxMode::Restricted
            } else {
                match policy_backend {
                    PolicySandboxBackend::Restricted => SandboxMode::Restricted,
                    PolicySandboxBackend::JobOnly => SandboxMode::JobOnly,
                }
            };
            spec.sandbox = Some(SandboxSpec {
                profile_root: ctx.workspace.profile().root().to_path_buf(),
                workspace_root: ctx.workspace.display_root().to_path_buf(),
                mode: sandbox_mode,
                network: params.network,
                fail_restricted_for_test: false,
            });
            match params.timeout_s {
                Some(seconds) => {
                    spec.timeout = std::time::Duration::from_secs(seconds.clamp(1, 1800))
                }
                None => {
                    spec.timeout = std::time::Duration::from_secs(
                        ctx.session.command_timeout_s().clamp(1, 1800),
                    )
                }
            }

            let (progress_tx, mut progress_rx) =
                tokio::sync::mpsc::unbounded_channel::<OutputPreview>();
            let session = ctx.session.clone();
            let turn_id = ctx.turn_id.clone();
            let tool_call_id = ctx.tool_call_id.clone();
            let emitter = tokio::spawn(async move {
                while let Some(preview) = progress_rx.recv().await {
                    let update = windagent_protocol::v3::SessionUpdate::ToolCallUpdate {
                        tool_call_id: tool_call_id.clone(),
                        status: ToolStatus::Running,
                        output_preview: Some(preview.tail),
                        content_ref: None,
                        citations: None,
                    };
                    let _ = session.emit_internal(update, Some(&turn_id)).await;
                }
            });

            let objects = ctx.workspace.objects().clone();
            let sink = CasSink { objects };
            let _run_guard = ctx.workspace.enter_command_run();
            let result = exec::run_command(spec, Some(&sink), ctx.cancel.clone(), move |preview| {
                let _ = progress_tx.send(preview);
            })
            .await;
            drop(_run_guard);
            let _ = emitter.await;

            if let Some(audit) = ctx.workspace.audit() {
                let (exit_code, status) = match &result {
                    Ok(result) => (
                        result.exit_code,
                        match result.status {
                            RunStatus::Exited { .. } => "exited",
                            RunStatus::TimedOut => "timed_out",
                            RunStatus::Cancelled => "cancelled",
                        },
                    ),
                    Err(_) => (None, "spawn_failed"),
                };
                let duration_ms = result
                    .as_ref()
                    .map(|result| u64::try_from(result.duration.as_millis()).unwrap_or(u64::MAX))
                    .unwrap_or(0);
                let sandbox = result
                    .as_ref()
                    .map(|result| result.backend.as_str())
                    .unwrap_or("none");
                let sandbox_note = result
                    .as_ref()
                    .ok()
                    .and_then(|result| result.sandbox_note.clone());
                let _ = audit.append(windagent_store::AuditRecord::new(
                    windagent_store::AuditKind::Command,
                    serde_json::json!({
                        "command": command_line,
                        "cwd": cwd_display,
                        "exit_code": exit_code,
                        "duration_ms": duration_ms,
                        "status": status,
                        "sandbox": sandbox,
                        "sandbox_note": sandbox_note,
                    }),
                ));
            }

            match result {
                Ok(result) => {
                    if result.status == RunStatus::Cancelled {
                        return ToolOutcome::cancelled();
                    }
                    let mut output = String::new();
                    let status_line = match result.status {
                        RunStatus::Exited { code } => format!("exit code: {code}"),
                        RunStatus::TimedOut => "exit code: (hết thời gian)".to_string(),
                        RunStatus::Cancelled => "exit code: (đã hủy)".to_string(),
                    };
                    output.push_str(&format!(
                        "{status_line}; {:.1}s; {} byte\n",
                        result.duration.as_secs_f64(),
                        result.total_bytes
                    ));
                    match result.shell {
                        exec::ShellFlavor::Pwsh => output.push_str("shell: pwsh\n"),
                        exec::ShellFlavor::WindowsPowershell => {
                            output.push_str("shell: powershell\n")
                        }
                        exec::ShellFlavor::Cmd => output.push_str("shell: cmd\n"),
                    }
                    output.push_str(&format!("sandbox: {}\n", result.backend.as_str()));
                    if let Some(note) = &result.sandbox_note {
                        output.push_str(&format!("sandbox note: {note}\n"));
                    }
                    if let Some(ms) = result.first_grant_ms.filter(|ms| *ms > 1000) {
                        output.push_str(&format!(
                            "Ghi chú: Lần đầu cấp quyền ghi sandbox cho workspace này mất {ms} ms; các lệnh sau dùng lại quyền đã cấp.\n"
                        ));
                    }
                    output.push_str("--- output ---\n");
                    if result.truncated && !result.head.is_empty() && !result.tail.is_empty() {
                        output.push_str(&result.head);
                        output.push_str("\n[... đã lược bớt phần giữa ...]\n");
                        output.push_str(&result.tail);
                    } else if !result.head.is_empty() {
                        output.push_str(&result.head);
                    } else {
                        output.push_str(&result.tail);
                    }
                    if output.len() > 16 * 1024 {
                        output = crate::tools::head_tail(&output, 16 * 1024);
                    }
                    if network_blocked(&result) {
                        output.push_str(
                            "\nGhi chú: HTTPS qua Schannel không chạy được trong sandbox restricted. \
                             Chạy lại đúng lệnh này với `network: true` (sẽ hỏi người dùng) để dùng backend job_only.\n",
                        );
                    }
                    if result.status == RunStatus::TimedOut {
                        return ToolOutcome::error(format!(
                            "Lệnh vượt quá thời gian cho phép và đã bị dừng.\n{output}"
                        ))
                        .with_content_ref(result.content_ref);
                    }
                    ToolOutcome::ok(output).with_content_ref(result.content_ref)
                }
                Err(error) => ToolOutcome::error(exec_error(error)),
            }
        })
    }
}

struct CasSink {
    objects: ObjectStore,
}

impl OutputSink for CasSink {
    fn put_large(&self, bytes: &[u8]) -> Result<ContentRef, ExecError> {
        let hash = self
            .objects
            .put_bytes(bytes)
            .map_err(|error| ExecError::Sink(error.to_string()))?;
        Ok(ContentRef::new(hash.as_str()))
    }
}

fn cwd_facts(ctx: &ToolContext, cwd: Option<&str>) -> Result<(std::path::PathBuf, bool), String> {
    match cwd {
        None => Ok((ctx.workspace.display_root().to_path_buf(), true)),
        Some(path) if path.is_empty() || path == "." => {
            Ok((ctx.workspace.display_root().to_path_buf(), true))
        }
        Some(path) => match windagent_workspace::paths::resolve(&ctx.workspace, path, None) {
            Ok(resolved) => Ok((display_path(&resolved.absolute), true)),
            Err(PathError::OutsideWorkspace { path }) => {
                Ok((std::path::PathBuf::from(path), false))
            }
            Err(error) => Err(error.to_string()),
        },
    }
}

fn resolve_cwd(ctx: &ToolContext, cwd: Option<&str>) -> Result<std::path::PathBuf, WorkspaceError> {
    match cwd {
        None => Ok(ctx.workspace.display_root().to_path_buf()),
        Some(path) if path.is_empty() || path == "." => {
            Ok(ctx.workspace.display_root().to_path_buf())
        }
        Some(path) => Ok(display_path(&ctx.resolve(path)?.absolute)),
    }
}

fn display_path(path: &std::path::Path) -> std::path::PathBuf {
    windagent_platform::fs::final_path_display(path).unwrap_or_else(|_| path.to_path_buf())
}

fn exec_error(error: ExecError) -> String {
    error.to_string()
}

/// `settings.sandbox.mode`; the host persists it atomically at
/// `<profile>/config/settings.json`. Absent or invalid means restricted.
fn sandbox_mode(ctx: &ToolContext) -> SandboxMode {
    let path = ctx.workspace.profile().config_dir().join("settings.json");
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<HostSettings>(&raw).ok())
        .and_then(|settings| settings.sandbox)
        .map(|settings| settings.mode)
        .unwrap_or(SandboxMode::Restricted)
}

/// A restricted run failed with the Schannel credential error: tell the agent
/// it can re-run with `network: true`.
fn network_blocked(result: &exec::CommandResult) -> bool {
    if result.backend != SandboxBackend::Restricted {
        return false;
    }
    if matches!(result.status, RunStatus::Exited { code: 0 }) {
        return false;
    }
    let text = format!("{}\n{}", result.head, result.tail).to_ascii_lowercase();
    text.contains("sec_e_no_credentials")
        || text.contains("0x8009030e")
        || (text.contains("schannel") && text.contains("credential"))
}
