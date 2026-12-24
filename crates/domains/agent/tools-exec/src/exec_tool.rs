//! run_command: job-sandboxed shell execution (DES-G3-032).

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use windagent_disk::ObjectStore;
use windagent_policy_api::SandboxMode;
use windagent_policy_api::{
    Action, CanonicalPath, CommandContext, PathFacts, SandboxBackend as PolicySandboxBackend,
    Shell, is_protected_path,
};
use windagent_session_api::{ToolKind, ToolStatus};
use windagent_setting_api::HostSettings;
use windagent_types::ContentRef;
use windagent_workspace_api::PathError;
use windagent_workspace_api::WorkspaceError;

use crate::plain_read;
use windagent_agent_api::tool::{
    DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, ToolProfile, ToolSummary,
    host_description, params_schema,
};
use windagent_agent_api::vm_exec::OutputPreview;
use windagent_agent_api::vm_exec::{VmExec, VmExecRequest};
use windagent_exec as exec;
use windagent_exec::{ExecError, OutputSink, RunSpec, RunStatus, SandboxBackend, SandboxSpec};

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CommandShell {
    Bash,
    Pwsh,
    Cmd,
}

impl From<CommandShell> for Shell {
    fn from(value: CommandShell) -> Self {
        match value {
            CommandShell::Bash => Self::Bash,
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
    /// bash (Git for Windows), pwsh or cmd. Omit to use the host default.
    #[serde(default)]
    pub shell: Option<CommandShell>,
    /// Run with the job_only backend after a one-time install/download
    /// approval. Needed for HTTPS through Schannel, which the restricted token
    /// blocks.
    #[serde(default)]
    pub network: bool,
}

pub struct RunCommand;

impl RunCommandParams {
    fn effective_shell(&self) -> Shell {
        self.shell.map_or_else(exec::default_shell, Shell::from)
    }
}

impl Tool for RunCommand {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "run_command".to_string(),
            description: if cfg!(not(windows)) {
                "Run a build, test, git or probe command directly in the Linux guest shell (`/bin/bash`) as root inside the session workspace. Use it for work that must execute: `cargo test`, `pytest`, `go test`, `npm test`, `git status`/`git diff`, package installation, and reproduction scripts. Prefer native tools (`read_file`, `grep`, `glob`, `list_dir`, `search_symbol`) for reading and searching source. Only `bash` is supported; `pwsh` and `cmd` are rejected. Commands are non-interactive and run directly with root privileges without Windows sandbox or host-VM sync overhead. Set `timeout_s` for long suites (1-1800; default from settings). The first line of the result is always `exit code: N`. Never pipe a test runner through `tail`/`head` without `set -o pipefail` or `PIPESTATUS`. Output is capped (head+tail).".to_string()
            } else if exec::default_shell() == Shell::Bash {
                "Run a build, test, git or probe command in the workspace shell. Use it for work that must execute: `cargo test`, `pytest`, `go test`, `npm test`, `git status`/`git diff`, and reproduction scripts. Do NOT use it to read or search source when `read_file`, `grep`, `glob`, `list_dir` or `search_symbol` can answer. In a VM session every shell call pays a sync round-trip (measured ~10 s median overhead) while native tools run host-side (~0.2 s). It runs project tests and probes that native tools cannot execute, so execute the checks that matter here before finishing. Commands are non-interactive. Set `timeout_s` for long suites (1-1800; default from settings). The first line of the result is always `exit code: N`. Never pipe a test runner through `tail`/`head` without `set -o pipefail` or `PIPESTATUS`: a masked exit 0 is not a pass. Output is capped (head+tail); when truncated, narrow the command or redirect to a file and search it. Defaults to Git Bash; pass a direct command, do not wrap it in `bash -c`. Each call starts fresh. Bash requires one-time approval to run outside restricted (job_only). In a VM session this runs inside the session microVM as `/bin/sh` at `/tmp/work` (bash syntax; `pwsh`/`cmd` are rejected) with full guest access and needs no per-command approval. Paths under /tmp (outside /tmp/work) or /var/tmp in the VM are scratch files, never part of the change.".to_string()
            } else {
                "Run a build, test, git or probe command in the workspace shell. Use it for work that must execute: `cargo test`, `pytest`, `go test`, `npm test`, `git status`/`git diff`, and reproduction scripts. Do NOT use it to read or search source when `read_file`, `grep`, `glob`, `list_dir` or `search_symbol` can answer. In a VM session every shell call pays a sync round-trip (measured ~10 s median overhead) while native tools run host-side (~0.2 s). It runs project tests and probes that native tools cannot execute, so execute the checks that matter here before finishing. Commands are non-interactive. Set `timeout_s` for long suites (1-1800; default from settings). The first line of the result is always `exit code: N`. Never pipe a test runner through `tail`/`head` without `set -o pipefail` or `PIPESTATUS`: a masked exit 0 is not a pass. Output is capped (head+tail); when truncated, narrow the command or redirect to a file and search it. Defaults to PowerShell; Git Bash is unavailable. Restricted by default; `network: true` requires approval. In a VM session this runs inside the session microVM as `/bin/sh` at `/tmp/work` (bash syntax; `pwsh`/`cmd` are rejected) with full guest access and needs no per-command approval. Paths under /tmp (outside /tmp/work) or /var/tmp in the VM are scratch files, never part of the change.".to_string()
            },
            parameters: params_schema::<RunCommandParams>(),
            kind: ToolKind::Exec,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn description_in(&self, _profile: ToolProfile, vm: bool) -> String {
        let full = &self.manifest().description;
        if vm {
            return full.clone();
        }
        let mut text = host_description(
            full,
            &[
                (
                    "In a VM session every shell call pays a sync round-trip (measured ~10 s median overhead) while native tools run host-side (~0.2 s). ",
                    "",
                ),
                (
                    " In a VM session this runs inside the session microVM as `/bin/sh` at `/tmp/work` (bash syntax; `pwsh`/`cmd` are rejected) with full guest access and needs no per-command approval. Paths under /tmp (outside /tmp/work) or /var/tmp in the VM are scratch files, never part of the change.",
                    "",
                ),
            ],
        );
        // Tra PATH một lần cho cả tiến trình để mô tả không đổi giữa các lượt.
        static PYTHON_NOTE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
        if let Some(note) = PYTHON_NOTE.get_or_init(|| {
            cfg!(windows)
                .then(|| std::env::var_os("PATH"))
                .flatten()
                .and_then(|path| python_stub_note(&path))
        }) {
            text.push_str(note);
        }
        text
    }

    fn actions(&self, args: &Value, ctx: &ToolContext) -> Result<Vec<Action>, String> {
        let params: RunCommandParams =
            serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
        let shell = params.effective_shell();
        if ctx.vm.is_some() {
            // M5 (review G6): guest chỉ có bash — shell pwsh/cmd tường minh
            // phải lỗi rõ ràng thay vì bị âm thầm đổi thành bash. Bỏ trống
            // shell thì mặc định bash trong guest kể cả khi host không có Git Bash.
            match params.shell {
                Some(CommandShell::Pwsh) | Some(CommandShell::Cmd) => {
                    return Err(
                        "Máy ảo của phiên chỉ hỗ trợ shell bash. Hãy chạy lại không truyền shell (hoặc shell: bash)."
                            .to_string(),
                    );
                }
                _ => {}
            }
            // Máy ảo là ranh giới cô lập (ADR-G6-001): không phân loại lệnh
            // bằng văn bản và không thẻ duyệt từng lệnh. Mode gate
            // Plan/Spec vẫn chạy sau actions() như cũ; các ranh giới duyệt
            // còn lại (nhập ChangeSet, git push, tạo/xóa VM) nằm ở host.
            return Ok(vec![Action::Other]);
        }
        if ctx.session.is_guest_mode() {
            match params.shell {
                Some(CommandShell::Pwsh) => {
                    return Err(
                        "Runtime trong máy ảo Linux chỉ hỗ trợ shell bash; không hỗ trợ pwsh."
                            .to_string(),
                    );
                }
                Some(CommandShell::Cmd) => {
                    return Err(
                        "Runtime trong máy ảo Linux chỉ hỗ trợ shell bash; không hỗ trợ cmd."
                            .to_string(),
                    );
                }
                _ => {}
            }
            let (cwd, cwd_inside) = cwd_facts(ctx, params.cwd.as_deref())?;
            let profile = ctx
                .workspace
                .profile()
                .root()
                .to_string_lossy()
                .into_owned();
            let root = ctx.workspace.display_root().to_string_lossy().into_owned();
            let canonical_cwd = cwd.to_string_lossy().into_owned();
            return Ok(vec![Action::RunCommand {
                command_line: params.command,
                shell: Shell::Bash,
                cwd: PathFacts {
                    inside_workspace: cwd_inside,
                    is_secret: false,
                    is_protected: is_protected_path(&canonical_cwd, &profile, &root),
                },
                workspace_root: CanonicalPath::new(&root),
                secret_dirs: ctx.secret_dirs(),
                network: params.network,
                checked_read: false,
            }]);
        }
        if shell == Shell::Bash {
            if exec::default_shell() != Shell::Bash {
                return Err("Không tìm thấy Git Bash. Hãy chọn shell pwsh hoặc cmd.".to_string());
            }
            if windagent_platform::sandbox::is_workspace_write_revoked(
                ctx.workspace.profile().root(),
                ctx.workspace.display_root(),
            )
            .unwrap_or(true)
            {
                return Err("Quyền ghi workspace đã bị thu hồi hoặc không xác minh được. Dùng tool đọc hoặc shell pwsh trong restricted.".to_string());
            }
        }
        let (cwd, cwd_inside) = cwd_facts(ctx, params.cwd.as_deref())?;
        let profile = ctx
            .workspace
            .profile()
            .root()
            .to_string_lossy()
            .into_owned();
        let root = ctx.workspace.display_root().to_string_lossy().into_owned();
        let canonical_cwd = cwd.to_string_lossy().into_owned();
        let checked_read = shell == Shell::Bash
            && cwd_inside
            && read_only_statements(ctx, &params.command, shell).is_some_and(|statements| {
                plain_read::verify(&statements, &cwd, ctx.workspace.display_root())
            });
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
            checked_read,
        }])
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(Self::execute_limited(ctx, args, None, None))
    }
}

/// Stub `python`/`python3` của Microsoft Store (WindowsApps) thoát 49 với câu
/// này. Model hay kết luận máy không có Python, nên chỉ luôn lệnh chạy được.
pub fn python_stub_hint(output: &str) -> Option<String> {
    if !cfg!(windows) || !output.contains("Python was not found") {
        return None;
    }
    let path = std::env::var_os("PATH")?;
    Some(match real_python(&path) {
        Some(name) => format!(
            "Hint: that was the Microsoft Store stub, not a real interpreter. Python is installed: run `{name}` instead (no absolute path)."
        ),
        None => "Hint: that was the Microsoft Store stub; no other Python was found on PATH."
            .to_string(),
    })
}

/// Câu thêm vào mô tả `run_command` ở host khi `python3` là stub Store còn
/// một lệnh Python khác chạy được, để model không phải lỗi rồi mới biết.
fn python_stub_note(path: &std::ffi::OsStr) -> Option<String> {
    let python3 = first_on_path(path, "python3")?;
    if !python3.to_string_lossy().contains("WindowsApps") {
        return None;
    }
    real_python(path).map(|name| {
        format!(
            " `python3` here is a Microsoft Store stub that does not run; run Python with `{name}`."
        )
    })
}

fn first_on_path(path: &std::ffi::OsStr, name: &str) -> Option<std::path::PathBuf> {
    std::env::split_paths(path)
        .filter(|directory| directory.is_absolute())
        .find(|directory| {
            directory
                .join(format!("{name}.exe"))
                .symlink_metadata()
                .is_ok()
        })
}

/// Tên lệnh mà tra PATH ra một trình thông dịch thật (mục đầu tiên có
/// `<tên>.exe` không nằm trong WindowsApps). Không chạy thử chương trình nào.
pub fn real_python(path: &std::ffi::OsStr) -> Option<&'static str> {
    ["python", "python3", "py"].into_iter().find(|name| {
        first_on_path(path, name)
            .is_some_and(|directory| !directory.to_string_lossy().contains("WindowsApps"))
    })
}

impl RunCommand {
    /// Như `execute`, thêm trần bộ nhớ Job Object cho tool nội bộ chạy mã
    /// chưa kiểm (`solution_check`). Quyền, sandbox và audit không đổi.
    pub async fn execute_limited(
        ctx: &ToolContext,
        args: Value,
        job_memory_limit_bytes: Option<u64>,
        path_prefix: Option<&std::path::Path>,
    ) -> ToolOutcome {
        let params: RunCommandParams = match serde_json::from_value(args) {
            Ok(params) => params,
            Err(error) => return ToolOutcome::error(format!("Tham số không hợp lệ: {error}")),
        };
        let shell = if ctx.session.is_guest_mode() {
            match params.shell {
                Some(CommandShell::Pwsh) => {
                    return ToolOutcome::error(
                        "Runtime trong máy ảo Linux chỉ hỗ trợ shell bash; không hỗ trợ pwsh.",
                    );
                }
                Some(CommandShell::Cmd) => {
                    return ToolOutcome::error(
                        "Runtime trong máy ảo Linux chỉ hỗ trợ shell bash; không hỗ trợ cmd.",
                    );
                }
                _ => Shell::Bash,
            }
        } else {
            params.effective_shell()
        };
        if let Some(vm) = ctx.vm.clone() {
            return execute_in_vm(ctx, vm, params).await;
        }
        let cwd = match resolve_cwd(ctx, params.cwd.as_deref()) {
            Ok(cwd) => cwd,
            Err(error) => return ToolOutcome::error(error.to_string()),
        };
        let cwd_display = cwd.to_string_lossy().into_owned();
        let command_line = params.command.clone();
        let mut spec = RunSpec::new(params.command, shell, cwd);
        spec.extra_env = ctx.session.command_env();
        if shell == Shell::Bash && read_only_statements(ctx, &command_line, shell).is_some() {
            spec.extra_env.extend(
                plain_read::GIT_ENV
                    .iter()
                    .map(|(key, value)| ((*key).to_string(), (*value).to_string())),
            );
        }
        if let Some(prefix) = path_prefix {
            let path = std::env::var_os("PATH").unwrap_or_default();
            let dirs = std::iter::once(prefix.to_path_buf()).chain(std::env::split_paths(&path));
            if let Ok(path) = std::env::join_paths(dirs) {
                spec.extra_env
                    .push(("PATH".to_string(), path.to_string_lossy().into_owned()));
            }
        }
        if let Some(limit) = job_memory_limit_bytes {
            spec.job_memory_limit_bytes = limit;
        }
        if !ctx.session.is_guest_mode() {
            let mode = if shell == Shell::Bash {
                if !ctx.bash_job_only_approved {
                    return ToolOutcome::error(
                        "Chưa duyệt chạy Git Bash ngoài sandbox restricted.",
                    );
                }
                SandboxMode::JobOnly
            } else {
                windows_shell_mode(ctx, &command_line, shell, params.network)
            };
            spec.sandbox = Some(SandboxSpec {
                profile_root: ctx.workspace.profile().root().to_path_buf(),
                workspace_root: ctx.workspace.display_root().to_path_buf(),
                mode,
                network: params.network,
                fail_restricted_for_test: false,
            });
        }
        match params.timeout_s {
            Some(seconds) => spec.timeout = std::time::Duration::from_secs(seconds.clamp(1, 1800)),
            None => {
                spec.timeout =
                    std::time::Duration::from_secs(ctx.session.command_timeout_s().clamp(1, 1800))
            }
        }

        run_and_report(ctx, spec, command_line, cwd_display).await
    }
}

/// Phần chung của mọi lệnh chạy trên host: tiến độ, sandbox, audit, định hình
/// đầu ra. `run_command` và `skill_script` cùng đi qua đây.
pub(super) async fn run_and_report(
    ctx: &ToolContext,
    spec: RunSpec,
    command_line: String,
    cwd_display: String,
) -> ToolOutcome {
    let shell = spec.shell;
    let skill_env: std::collections::BTreeMap<String, String> = spec
        .extra_env
        .iter()
        .filter(|(name, _)| name.starts_with("WA_SKILL_"))
        .cloned()
        .collect();
    let argv = spec.direct.as_ref().map(|(program, args)| {
        std::iter::once(program.to_string_lossy().into_owned())
            .chain(args.iter().cloned())
            .collect::<Vec<_>>()
    });
    let (progress_tx, mut progress_rx) = tokio::sync::mpsc::unbounded_channel::<OutputPreview>();
    let session = ctx.session.clone();
    let turn_id = ctx.turn_id.clone();
    let tool_call_id = ctx.tool_call_id.clone();
    let emitter = tokio::spawn(async move {
        while let Some(preview) = progress_rx.recv().await {
            let update = windagent_session_api::SessionUpdate::ToolCallUpdate {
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
            .map(|result| backend_name(ctx, result))
            .unwrap_or("none");
        let sandbox_note = result
            .as_ref()
            .ok()
            .and_then(|result| result.sandbox_note.clone());
        let mut record = serde_json::json!({
                "command": command_line,
                "shell": result.as_ref().ok().map(|r| r.shell.as_str()),
                "cwd": cwd_display,
                "exit_code": exit_code,
                "duration_ms": duration_ms,
                "status": status,
                "sandbox": sandbox,
                "sandbox_note": sandbox_note,
                "session_id": ctx.session.id().as_str(),
                "session_title": ctx.session.title().ok(),
                "turn_id": ctx.turn_id.as_str(),
                "tool_call_id": ctx.tool_call_id.as_str(),
        });
        if let Some(argv) = &argv {
            record["argv"] = serde_json::json!(argv);
        }
        if !skill_env.is_empty() {
            record["skill_env"] = serde_json::json!(skill_env);
        }
        let _ = audit.append(windagent_audit::AuditRecord::new(
            windagent_audit::AuditKind::Command,
            record,
        ));
    }

    match result {
        Ok(result) => {
            if result.status == RunStatus::Cancelled {
                let mut cancelled = ToolOutcome::cancelled();
                cancelled.summary = Some(ToolSummary {
                    target: command_line.clone(),
                    exit_code: None,
                    total_bytes: result.total_bytes,
                    omitted_bytes: result.total_bytes,
                    artifact: result.content_ref.clone(),
                });
                return cancelled;
            }
            let exit_code = result.exit_code;
            let total_bytes = result.total_bytes;
            let original_ref = result.content_ref.clone();
            // Ghi chú đi sau phần thân: tính trước để chừa chỗ trong
            // ngân sách 16 KiB cho chúng và cho khung <untrusted>.
            let mut trailing = String::new();
            if network_blocked(&result) {
                trailing.push_str(
                    "\nGhi chú: HTTPS qua Schannel không chạy được trong sandbox restricted. \
                     Chạy lại đúng lệnh này với `network: true` (sẽ hỏi người dùng) để dùng backend job_only.\n",
                );
            }
            if let Some(hint) = python_stub_hint(&format!("{}\n{}", result.head, result.tail)) {
                trailing.push('\n');
                trailing.push_str(&hint);
                trailing.push('\n');
            }
            if shell == Shell::Bash
                && result.status == (RunStatus::Exited { code: 0 })
                && let Some(note) = masked_pipeline_note(&command_line)
            {
                trailing.push_str(note);
            }
            let shape_limit = (16 * 1024usize)
                .saturating_sub(trailing.len() + 512)
                .max(1024);
            let mut header = format!(
                "shell: {}\nsandbox: {}\n",
                if argv.is_some() {
                    "none"
                } else {
                    result.shell.as_str()
                },
                backend_name(ctx, &result)
            );
            if let Some(note) = &result.sandbox_note {
                header.push_str(&format!("sandbox note: {note}\n"));
            }
            if let Some(ms) = result.first_grant_ms.filter(|ms| *ms > 1000) {
                header.push_str(&format!(
                    "Ghi chú: Lần đầu cấp quyền ghi sandbox cho workspace này mất {ms} ms; các lệnh sau dùng lại quyền đã cấp.\n"
                ));
            }
            let status_suffix = format!(
                "; {:.1}s; {total_bytes} byte",
                result.duration.as_secs_f64()
            );
            // Nguồn định hình: output đầy đủ đã spill trong CAS khi
            // còn nguyên vẹn (để trích lỗi ở giữa và spill bản đã bỏ
            // ANSI); ngược lại dùng head+tail như trước.
            let mut source_missing = 0u64;
            let cas_raw = if result.truncated {
                cas_full_output(ctx, &result)
            } else {
                None
            };
            let (source, artifact_ref): (Vec<u8>, Option<ContentRef>) = match cas_raw {
                Some(raw) => {
                    let cleaned =
                        crate::output::strip_ansi(&String::from_utf8_lossy(&raw)).into_owned();
                    let respilled = if cleaned.is_empty() {
                        None
                    } else {
                        ctx.workspace
                            .objects()
                            .put_bytes(cleaned.as_bytes())
                            .ok()
                            .map(|hash| ContentRef::new(hash.as_str()))
                    };
                    (raw, respilled.or_else(|| original_ref.clone()))
                }
                None => {
                    if result.truncated {
                        source_missing = total_bytes
                            .saturating_sub((result.head.len() + result.tail.len()) as u64);
                    }
                    let mut fallback = Vec::new();
                    if result.truncated && !result.head.is_empty() && !result.tail.is_empty() {
                        // Giữ dấu lược phần giữa như trước: khi thân
                        // vừa khít, model vẫn thấy output không liền mạch.
                        fallback.extend_from_slice(result.head.as_bytes());
                        fallback
                            .extend_from_slice("\n[... đã lược bớt phần giữa ...]\n".as_bytes());
                        fallback.extend_from_slice(result.tail.as_bytes());
                    } else {
                        if !result.head.is_empty() {
                            fallback.extend_from_slice(result.head.as_bytes());
                            if !result.tail.is_empty() && !result.head.ends_with('\n') {
                                fallback.push(b'\n');
                            }
                        }
                        fallback.extend_from_slice(result.tail.as_bytes());
                    }
                    (fallback, original_ref.clone())
                }
            };
            let dedupe_failures = dedupe_run_errors(ctx);
            let shaped = crate::output::shape_output(
                exit_code,
                result.status == RunStatus::TimedOut,
                &status_suffix,
                &header,
                &source,
                &[],
                total_bytes,
                artifact_ref.as_ref().map(|reference| reference.as_str()),
                shape_limit,
                dedupe_failures,
            );
            let mut output = shaped.text;
            output.push_str(&trailing);
            let omitted_bytes = shaped.omitted_bytes.saturating_add(source_missing);
            let mut outcome = if result.status == RunStatus::TimedOut {
                ToolOutcome::error(format!(
                    "Lệnh vượt quá thời gian cho phép và đã bị dừng.\n{output}"
                ))
            } else {
                ToolOutcome::ok(output)
            };
            outcome.content_ref = artifact_ref.clone();
            outcome.summary = Some(ToolSummary {
                target: command_line.clone(),
                exit_code: exit_code.map(i64::from),
                total_bytes,
                omitted_bytes,
                artifact: artifact_ref,
            });
            outcome
        }
        Err(error) => ToolOutcome::error(exec_error(error)),
    }
}

/// Ghi chú khi lệnh thoát 0 nhưng có pipeline không bật `pipefail`: exit code
/// là của lệnh cuối (`tail`, `head`, `grep`...), lỗi của lệnh trước `|` (ví dụ
/// test runner) bị che. Đã gặp trong benchmark: `npm test | tail` báo 0 trên
/// một test hỏng và agent commit luôn.
const MASKED_PIPELINE_NOTE: &str = "\nGhi chú: lệnh có pipeline nên exit code 0 là của lệnh cuối cùng; \
lỗi của lệnh đứng trước `|` (ví dụ test runner) bị che. Muốn biết kết quả thật, chạy lại không qua pipe \
hoặc thêm `set -o pipefail;` ở đầu lệnh.\n";

fn masked_pipeline_note(command: &str) -> Option<&'static str> {
    if command.contains("pipefail") || command.contains("PIPESTATUS") {
        return None;
    }
    has_unquoted_pipe(command).then_some(MASKED_PIPELINE_NOTE)
}

/// Có `|` đơn (không phải `||`, `|&` vẫn tính) nằm ngoài nháy đơn/kép không.
fn has_unquoted_pipe(command: &str) -> bool {
    let bytes = command.as_bytes();
    let (mut single, mut double, mut escaped) = (false, false, false);
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
        } else if b == b'\\' && !single {
            escaped = true;
        } else if b == b'\'' && !double {
            single = !single;
        } else if b == b'"' && !single {
            double = !double;
        } else if b == b'|' && !single && !double {
            if bytes.get(i + 1) == Some(&b'|') {
                i += 2;
                continue;
            }
            return true;
        }
        i += 1;
    }
    false
}

struct CasSink {
    objects: ObjectStore,
}

/// Chạy lệnh trong máy ảo của phiên (G6 đợt V2). Định dạng output và ghi
/// audit bám theo đường host; output được định hình và spill vào CAS bởi
/// `tools::output` (xem P3.2) như đường host.
async fn execute_in_vm(
    ctx: &ToolContext,
    vm: std::sync::Arc<dyn VmExec>,
    params: RunCommandParams,
) -> ToolOutcome {
    let cwd = match resolve_cwd(ctx, params.cwd.as_deref()) {
        Ok(cwd) => cwd,
        Err(error) => return ToolOutcome::error(error.to_string()),
    };
    let cwd_display = cwd.to_string_lossy().into_owned();
    let command_line = params.command.clone();
    let timeout = std::time::Duration::from_secs(match params.timeout_s {
        Some(seconds) => seconds.clamp(1, 1800),
        None => ctx.session.command_timeout_s().clamp(1, 1800),
    });
    let (progress_tx, mut progress_rx) = tokio::sync::mpsc::channel::<OutputPreview>(1);
    let session = ctx.session.clone();
    let turn_id = ctx.turn_id.clone();
    let tool_call_id = ctx.tool_call_id.clone();
    let emitter = tokio::spawn(async move {
        while let Some(preview) = progress_rx.recv().await {
            let update = windagent_session_api::SessionUpdate::ToolCallUpdate {
                tool_call_id: tool_call_id.clone(),
                status: ToolStatus::Running,
                output_preview: Some(preview.tail),
                content_ref: None,
                citations: None,
            };
            let _ = session.emit_internal(update, Some(&turn_id)).await;
        }
    });
    let request = VmExecRequest {
        turn_id: ctx.turn_id.clone(),
        tool_call_id: ctx.tool_call_id.clone(),
        command: params.command,
        cwd_host: cwd,
        timeout,
        session_id: ctx.session.id().clone(),
        progress: Some(progress_tx),
    };
    let _run_guard = ctx.workspace.enter_command_run();
    let result = vm.exec(request, ctx.cancel.clone()).await;
    drop(_run_guard);
    let _ = emitter.await;
    let (outcome, error_text) = match result {
        Ok(outcome) => (Some(outcome), None),
        Err(message) => (None, Some(message)),
    };
    if let Some(audit) = ctx.workspace.audit() {
        let (exit_code, status) = match &outcome {
            Some(o) if o.timed_out => (o.exit_code, "timed_out"),
            Some(o) if o.cancelled || o.user_cancelled => (o.exit_code, "cancelled"),
            Some(o) => (o.exit_code, "exited"),
            None => (None, "spawn_failed"),
        };
        let _ = audit.append(windagent_audit::AuditRecord::new(
            windagent_audit::AuditKind::Command,
            serde_json::json!({
                "command": command_line,
                "shell": "sh",
                "cwd": cwd_display,
                "exit_code": exit_code,
                "duration_ms": outcome
                    .as_ref()
                    .map(|o| u64::try_from(o.duration.as_millis()).unwrap_or(u64::MAX))
                    .unwrap_or(0),
                "status": status,
                "sandbox": "vm",
                "sandbox_note": error_text.clone(),
            }),
        ));
    }
    let Some(outcome) = outcome else {
        return ToolOutcome::error(format!(
            "Không chạy được lệnh trong máy ảo: {}",
            error_text.unwrap_or_default()
        ));
    };
    if outcome.cancelled || outcome.rejected {
        let mut result = if outcome.cancelled {
            ToolOutcome::cancelled()
        } else {
            ToolOutcome::error("Máy ảo từ chối lệnh (guest agent không nhận workload này).")
        };
        if let Some(note) = &outcome.sync_note {
            result.text.push('\n');
            result.text.push_str(note);
        }
        let total_bytes = (outcome.stdout.len() + outcome.stderr.len()) as u64;
        result.summary = Some(ToolSummary {
            target: command_line.clone(),
            exit_code: outcome.exit_code.map(i64::from),
            total_bytes,
            omitted_bytes: total_bytes,
            artifact: None,
        });
        return result;
    }
    let total_bytes = (outcome.stdout.len() + outcome.stderr.len()) as u64;
    // Spill output đầy đủ (đã bỏ ANSI) vào CAS trước khi định hình, để gợi ý
    // ref= trong marker đọc lại được đúng bản sạch mà model nhìn thấy.
    let mut full =
        crate::output::strip_ansi(&String::from_utf8_lossy(&outcome.stdout)).into_owned();
    if !outcome.stderr.is_empty() {
        let stderr_clean =
            crate::output::strip_ansi(&String::from_utf8_lossy(&outcome.stderr)).into_owned();
        if !stderr_clean.is_empty() {
            if !full.is_empty() && !full.ends_with('\n') {
                full.push('\n');
            }
            full.push_str("--- stderr ---\n");
            full.push_str(&stderr_clean);
        }
    }
    let artifact_ref: Option<ContentRef> = if full.is_empty() {
        None
    } else {
        ctx.workspace
            .objects()
            .put_bytes(full.as_bytes())
            .ok()
            .map(|hash| ContentRef::new(hash.as_str()))
    };
    // Ghi chú đi sau phần thân: tính trước để chừa chỗ trong ngân sách 16 KiB
    // cho chúng và cho khung <untrusted> khi vòng lặp giới hạn lại.
    let mut trailing = String::new();
    if outcome.exit_code == Some(0)
        && let Some(note) = masked_pipeline_note(&command_line)
    {
        trailing.push_str(note);
    }
    if let Some(note) = &outcome.sync_note {
        trailing.push('\n');
        trailing.push_str(note);
    }
    let shape_limit = (16 * 1024usize)
        .saturating_sub(trailing.len() + 512)
        .max(1024);
    let mut header = String::from("shell: sh\nsandbox: vm\n");
    if outcome.truncated {
        header.push_str(
            "sandbox note: output vượt trần thu thập 50 MiB trong máy ảo, phần cuối bị lược.\n",
        );
    }
    let status_suffix = format!(
        "; {:.1}s; {total_bytes} byte",
        outcome.duration.as_secs_f64()
    );
    let dedupe_failures = dedupe_run_errors(ctx);
    let shaped = crate::output::shape_output(
        outcome.exit_code,
        outcome.timed_out,
        &status_suffix,
        &header,
        &outcome.stdout,
        &outcome.stderr,
        total_bytes,
        artifact_ref.as_ref().map(|reference| reference.as_str()),
        shape_limit,
        dedupe_failures,
    );
    let mut output = shaped.text;
    output.push_str(&trailing);
    let mut result = if outcome.user_cancelled {
        ToolOutcome::error(format!("Lệnh trong máy ảo đã bị người dùng hủy.\n{output}"))
    } else if outcome.timed_out {
        ToolOutcome::error(format!(
            "Lệnh trong máy ảo vượt quá thời gian cho phép và đã bị dừng.\n{output}"
        ))
    } else {
        ToolOutcome::ok(output)
    };
    result.content_ref = artifact_ref.clone();
    result.summary = Some(ToolSummary {
        target: command_line.clone(),
        exit_code: outcome.exit_code.map(i64::from),
        total_bytes,
        omitted_bytes: shaped.omitted_bytes,
        artifact: artifact_ref,
    });
    result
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

/// Cờ CT1 `ContextPolicy.dedupe_run_errors`, dùng chung cho đường host và VM.
fn dedupe_run_errors_for(
    policy: Option<&windagent_agent_api::context_policy::ContextPolicy>,
) -> bool {
    policy.is_none_or(|policy| policy.dedupe_run_errors)
}

fn dedupe_run_errors(ctx: &ToolContext) -> bool {
    let policy = ctx.session.context_policy().ok();
    dedupe_run_errors_for(policy.as_ref())
}

fn cwd_facts(ctx: &ToolContext, cwd: Option<&str>) -> Result<(std::path::PathBuf, bool), String> {
    match cwd {
        None => Ok((ctx.workspace.display_root().to_path_buf(), true)),
        Some(path) if path.is_empty() || path == "." => {
            Ok((ctx.workspace.display_root().to_path_buf(), true))
        }
        Some(path) => match ctx.workspace.resolve(path, None) {
            Ok(resolved) => Ok((display_path(&resolved.absolute), true)),
            Err(PathError::OutsideWorkspace { path }) => {
                Ok((std::path::PathBuf::from(path), false))
            }
            Err(error) => Err(error.to_string()),
        },
    }
}

/// Words of each statement when the policy lists the whole line as a plain read.
fn read_only_statements(ctx: &ToolContext, line: &str, shell: Shell) -> Option<Vec<Vec<String>>> {
    let workspace_root = CanonicalPath::new(&ctx.workspace.display_root().to_string_lossy());
    ctx.session.policy().plain_reads(
        line,
        shell,
        &CommandContext {
            workspace_root: &workspace_root,
            secret_dirs: &ctx.secret_dirs(),
        },
    )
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

pub(super) fn windows_shell_mode(
    ctx: &ToolContext,
    command: &str,
    shell: Shell,
    network: bool,
) -> SandboxMode {
    let mode = sandbox_mode(ctx);
    // Unknown revocation state forces the restricted path, where the runner
    // refuses the command if it cannot verify the journal.
    if mode == SandboxMode::Restricted
        && windagent_platform::sandbox::is_workspace_write_revoked(
            ctx.workspace.profile().root(),
            ctx.workspace.display_root(),
        )
        .unwrap_or(true)
    {
        return SandboxMode::Restricted;
    }
    let classification = ctx.session.policy().classify(
        command,
        shell,
        &CommandContext {
            workspace_root: &CanonicalPath::new(&ctx.workspace.display_root().to_string_lossy()),
            secret_dirs: &ctx.secret_dirs(),
        },
    );
    match windagent_policy_api::sandbox_backend(mode, &classification, network) {
        PolicySandboxBackend::Restricted => SandboxMode::Restricted,
        PolicySandboxBackend::JobOnly => SandboxMode::JobOnly,
    }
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

/// Output đầy đủ đã spill vào CAS khi còn nguyên vẹn so với tổng byte; `None`
/// khi không có ref, đọc lỗi hoặc sink đã cắt ở 50 MiB (khi đó head+tail của
/// `CommandResult` vẫn giữ phần đuôi thật).
fn cas_full_output(ctx: &ToolContext, result: &exec::CommandResult) -> Option<Vec<u8>> {
    // Sink đã cắt ở trần 50 MiB thì bản CAS không còn nguyên vẹn; khỏi đọc nó.
    if result.total_bytes > exec::SINK_MAX_BYTES as u64 {
        return None;
    }
    let reference = result.content_ref.as_ref()?;
    let hash = windagent_disk::Sha256Hex::parse(reference.as_str()).ok()?;
    let raw = ctx.workspace.objects().get(&hash).ok()?;
    (raw.len() as u64 == result.total_bytes).then_some(raw)
}

/// A restricted run failed with the Schannel credential error: tell the agent
/// it can re-run with `network: true`.
/// Nơi lệnh đã chạy, như người đọc và model thấy: guest-runtime chạy lệnh ngay
/// trong máy ảo nên không có sandbox nào của Windows.
fn backend_name(ctx: &ToolContext, result: &exec::CommandResult) -> &'static str {
    if ctx.session.is_guest_mode() {
        "vm"
    } else {
        result.backend.as_str()
    }
}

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

#[cfg(test)]
mod pipeline_note_tests {
    use super::{has_unquoted_pipe, masked_pipeline_note};

    #[test]
    fn nhan_ra_pipe_che_exit_code() {
        assert!(has_unquoted_pipe("npm test 2>&1 | tail -20"));
        assert!(has_unquoted_pipe("cargo test |& tail"));
        assert!(!has_unquoted_pipe("make || echo failed"));
        assert!(!has_unquoted_pipe("grep -E 'a|b' file.txt"));
        assert!(!has_unquoted_pipe("grep -E \"a|b\" file.txt"));
        assert!(!has_unquoted_pipe("echo a\\|b"));
        assert!(masked_pipeline_note("pytest -q | tail -5").is_some());
        assert!(masked_pipeline_note("set -o pipefail; pytest -q | tail -5").is_none());
        assert!(masked_pipeline_note("pytest -q; echo ${PIPESTATUS[0]}").is_none());
        assert!(masked_pipeline_note("pytest -q").is_none());
    }
}

#[cfg(test)]
mod tests {
    use super::{RunCommand, dedupe_run_errors_for};
    use windagent_agent_api::context_policy::ContextPolicy;
    use windagent_agent_api::tool::Tool;

    #[test]
    fn dedupe_run_errors_flag_is_read_from_policy_with_safe_default() {
        let on = ContextPolicy::default();
        assert!(dedupe_run_errors_for(Some(&on)));
        let off = ContextPolicy {
            dedupe_run_errors: false,
            ..ContextPolicy::default()
        };
        assert!(!dedupe_run_errors_for(Some(&off)));
        assert!(
            dedupe_run_errors_for(None),
            "không có policy thì mặc định bật như Default"
        );
    }

    #[test]
    fn run_command_is_not_primary_exploration() {
        let description = RunCommand.manifest().description.clone();
        assert!(
            !description.contains("Primary tool"),
            "run_command vẫn tự xưng là công cụ chính: {description}"
        );
        assert!(
            !description.contains("for workspace exploration"),
            "run_command vẫn được quảng cáo cho khảo sát: {description}"
        );
        assert!(
            description.contains("Do NOT use it to read or search"),
            "run_command phải cấm đọc/tìm qua shell khi tool native trả lời được: {description}"
        );
        for native in ["read_file", "grep", "glob", "list_dir", "search_symbol"] {
            assert!(
                description.contains(native),
                "thiếu {native}: {description}"
            );
        }
        // Shell vẫn sở hữu việc phải thực thi: build/test/git/probe.
        assert!(description.contains("must execute"), "{description}");
        assert!(description.contains("exit code: N"), "{description}");
        assert!(description.contains("pipefail"), "{description}");
    }
}

#[cfg(test)]
mod python_stub_tests {
    use super::*;

    #[test]
    fn suggests_the_name_that_resolves_outside_windows_apps() {
        let root = tempfile::tempdir().expect("tmp");
        let stubs = root.path().join("WindowsApps");
        let real = root.path().join("Python313");
        for (dir, names) in [
            (&stubs, &["python3", "python"][..]),
            (&real, &["python"][..]),
        ] {
            std::fs::create_dir_all(dir).expect("dir");
            for name in names {
                std::fs::write(dir.join(format!("{name}.exe")), b"").expect("exe");
            }
        }
        let path = |dirs: &[&std::path::PathBuf]| std::env::join_paths(dirs).expect("path");
        // python3 chỉ có stub; python thật đứng trước WindowsApps.
        assert_eq!(real_python(&path(&[&real, &stubs])), Some("python"));
        let note = python_stub_note(&path(&[&real, &stubs])).expect("note");
        assert!(note.ends_with("run Python with `python`."), "{note}");
        // Không có python3, hoặc python3 thật: không thêm câu nào.
        assert_eq!(python_stub_note(&path(&[&real])), None);
        // Stub đứng trước thì gọi theo tên vẫn trúng stub.
        assert_eq!(real_python(&path(&[&stubs, &real])), None);
        assert_eq!(python_stub_hint("Python 3.13.0"), None);
        assert_eq!(
            python_stub_hint("Python was not found; run without arguments").is_some(),
            cfg!(windows)
        );
    }
}
