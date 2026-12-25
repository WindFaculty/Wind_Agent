use crate::{memory::SessionStore, win32::CancellationToken};
use std::{
    collections::HashMap,
    fs,
    path::{Component, Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command, sync::oneshot};
use uuid::Uuid;
use windagent_platform::job::{Job, JobLimits};
use windagent_protocol::{
    ApprovalDecision, ErrorCode, RiskTier, RuntimeEvent, SubmitApprovalRequest,
    SubmitApprovalResult,
};
use windagent_redaction::redact_secrets;

#[derive(Debug, Clone)]
pub struct ToolManifest {
    pub tool_id: &'static str,
    pub risk_tier: RiskTier,
    pub timeout_ms: u64,
    pub max_output_bytes: usize,
    pub max_output_lines: usize,
}

#[derive(Debug, Clone)]
pub struct ToolOutput {
    pub trust: &'static str,
    pub truncated: bool,
    pub content: String,
}

#[derive(Debug, Clone)]
pub enum ToolInvocation {
    FsRead { rel_path: String },
    FsWrite { rel_path: String, content: String },
    ProcessRun { program: String, args: Vec<String> },
    Custom { tool_id: String },
}

struct PendingApproval {
    task_id: String,
    tx: oneshot::Sender<ApprovalDecision>,
}

#[derive(Default)]
pub struct ApprovalManager {
    pending: Mutex<HashMap<String, PendingApproval>>,
}

impl ApprovalManager {
    pub fn new() -> Self {
        Self::default()
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn request_approval(
        &self,
        task_id: &str,
        tool_id: &str,
        risk_tier: RiskTier,
        target_summary: String,
        scope_paths: Vec<String>,
        expires_ms: u64,
        cancel: CancellationToken,
        mut emit: impl FnMut(RuntimeEvent),
    ) -> Result<ApprovalDecision, ErrorCode> {
        let approval_id = format!("apr-{}", Uuid::new_v4());
        let (tx, rx) = oneshot::channel();
        {
            let mut guard = self
                .pending
                .lock()
                .map_err(|_| ErrorCode::BridgeUnavailable)?;
            guard.insert(
                approval_id.clone(),
                PendingApproval {
                    task_id: task_id.to_string(),
                    tx,
                },
            );
        }

        emit(RuntimeEvent::ApprovalRequested {
            approval_id: approval_id.clone(),
            task_id: task_id.to_string(),
            tool_id: tool_id.to_string(),
            risk_tier,
            target_summary,
            scope_paths,
            expires_ms,
        });

        let wait_result = tokio::select! {
            () = cancel.cancelled() => Err(ErrorCode::ProbeDisconnected),
            () = tokio::time::sleep(Duration::from_millis(expires_ms)) => Err(ErrorCode::PolicyDenied),
            res = rx => match res {
                Ok(decision) => Ok(decision),
                Err(_) => Err(ErrorCode::PolicyDenied),
            }
        };

        if wait_result.is_err()
            && let Ok(mut guard) = self.pending.lock()
        {
            guard.remove(&approval_id);
        }

        wait_result
    }

    pub fn submit_approval(
        &self,
        req: &SubmitApprovalRequest,
    ) -> Result<SubmitApprovalResult, ErrorCode> {
        let entry = {
            let mut guard = self
                .pending
                .lock()
                .map_err(|_| ErrorCode::BridgeUnavailable)?;
            guard.remove(&req.approval_id)
        };
        let Some(pending) = entry else {
            return Err(ErrorCode::PolicyDenied);
        };
        let accepted = pending.tx.send(req.decision).is_ok();
        if !accepted {
            return Err(ErrorCode::PolicyDenied);
        }
        Ok(SubmitApprovalResult {
            approval_id: req.approval_id.clone(),
            task_id: pending.task_id,
            decision: req.decision,
            accepted: true,
        })
    }
}

pub struct ToolExecutor {
    store: Arc<SessionStore>,
    approvals: Arc<ApprovalManager>,
    manifests: HashMap<&'static str, ToolManifest>,
    process_cleanup_grace: Duration,
}

impl ToolExecutor {
    pub fn new(store: Arc<SessionStore>, approvals: Arc<ApprovalManager>) -> Self {
        let mut manifests = HashMap::new();
        manifests.insert(
            "fs_read",
            ToolManifest {
                tool_id: "fs_read",
                risk_tier: RiskTier::ReadScoped,
                timeout_ms: 5_000,
                max_output_bytes: 16 * 1024,
                max_output_lines: 200,
            },
        );
        manifests.insert(
            "fs_write",
            ToolManifest {
                tool_id: "fs_write",
                risk_tier: RiskTier::WriteScoped,
                timeout_ms: 5_000,
                max_output_bytes: 8 * 1024,
                max_output_lines: 100,
            },
        );
        manifests.insert(
            "process_run",
            ToolManifest {
                tool_id: "process_run",
                risk_tier: RiskTier::Process,
                timeout_ms: 10_000,
                max_output_bytes: 16 * 1024,
                max_output_lines: 200,
            },
        );
        Self {
            store,
            approvals,
            manifests,
            process_cleanup_grace: Duration::from_millis(150),
        }
    }

    pub fn lookup_manifest(&self, tool_id: &str) -> Result<&ToolManifest, ErrorCode> {
        self.manifests.get(tool_id).ok_or(ErrorCode::PolicyDenied)
    }

    pub async fn execute(
        &self,
        task_id: &str,
        workspace_id: &str,
        invocation: ToolInvocation,
        cancel: CancellationToken,
        mut emit: impl FnMut(RuntimeEvent) + Send,
    ) -> Result<ToolOutput, ErrorCode> {
        let workspace_root = self.store.resolve_workspace(workspace_id)?;

        match invocation {
            ToolInvocation::Custom { tool_id } => {
                self.store.record_audit(
                    task_id,
                    &tool_id,
                    "deny",
                    "unregistered tool denied by default-deny policy",
                );
                Err(ErrorCode::PolicyDenied)
            }
            ToolInvocation::FsRead { rel_path } => {
                let manifest = self.lookup_manifest("fs_read")?.clone();
                let resolved = match resolve_contained_path(&workspace_root, &rel_path) {
                    Ok(path) => path,
                    Err(code) => {
                        self.store.record_audit(
                            task_id,
                            manifest.tool_id,
                            "deny",
                            &format!("path out of scope: {rel_path}"),
                        );
                        return Err(code);
                    }
                };
                let raw = fs::read_to_string(&resolved).map_err(|_| ErrorCode::InvalidResponse)?;
                let output =
                    sanitize_and_bound(&raw, manifest.max_output_bytes, manifest.max_output_lines);
                self.store.record_audit(
                    task_id,
                    manifest.tool_id,
                    "allow",
                    &format!("read {}", resolved.display()),
                );
                Ok(output)
            }
            ToolInvocation::FsWrite { rel_path, content } => {
                let manifest = self.lookup_manifest("fs_write")?.clone();
                let resolved = match resolve_contained_path(&workspace_root, &rel_path) {
                    Ok(path) => path,
                    Err(code) => {
                        self.store.record_audit(
                            task_id,
                            manifest.tool_id,
                            "deny",
                            &format!("write path out of scope: {rel_path}"),
                        );
                        return Err(code);
                    }
                };
                let decision = self
                    .approvals
                    .request_approval(
                        task_id,
                        manifest.tool_id,
                        manifest.risk_tier,
                        format!("Write file: {rel_path}"),
                        vec![resolved.to_string_lossy().into_owned()],
                        30_000,
                        cancel.clone(),
                        &mut emit,
                    )
                    .await?;
                if decision != ApprovalDecision::AllowOnce {
                    self.store.record_audit(
                        task_id,
                        manifest.tool_id,
                        "deny",
                        &format!("user denied write to {}", resolved.display()),
                    );
                    return Err(ErrorCode::PolicyDenied);
                }
                if let Some(parent) = resolved.parent() {
                    fs::create_dir_all(parent).map_err(|_| ErrorCode::InvalidResponse)?;
                }
                fs::write(&resolved, content.as_bytes()).map_err(|_| ErrorCode::InvalidResponse)?;
                self.store.record_audit(
                    task_id,
                    manifest.tool_id,
                    "allow_once",
                    &format!("wrote {} bytes to {}", content.len(), resolved.display()),
                );
                Ok(ToolOutput {
                    trust: "untrusted",
                    truncated: false,
                    content: format!("Wrote {} bytes to {rel_path}", content.len()),
                })
            }
            ToolInvocation::ProcessRun { program, args } => {
                let manifest = self.lookup_manifest("process_run")?.clone();
                let summary = if args.is_empty() {
                    program.clone()
                } else {
                    format!("{program} {}", args.join(" "))
                };
                let decision = self
                    .approvals
                    .request_approval(
                        task_id,
                        manifest.tool_id,
                        manifest.risk_tier,
                        format!("Execute process: {summary}"),
                        vec![workspace_root.to_string_lossy().into_owned()],
                        30_000,
                        cancel.clone(),
                        &mut emit,
                    )
                    .await?;
                if decision != ApprovalDecision::AllowOnce {
                    self.store.record_audit(
                        task_id,
                        manifest.tool_id,
                        "deny",
                        &format!("user denied process: {summary}"),
                    );
                    return Err(ErrorCode::PolicyDenied);
                }
                let output = self
                    .run_sandboxed_process(&workspace_root, &program, &args, &manifest, cancel)
                    .await?;
                self.store.record_audit(
                    task_id,
                    manifest.tool_id,
                    "allow_once",
                    &format!("executed process: {program}"),
                );
                Ok(output)
            }
        }
    }

    async fn run_sandboxed_process(
        &self,
        workspace_root: &Path,
        program: &str,
        args: &[String],
        manifest: &ToolManifest,
        cancel: CancellationToken,
    ) -> Result<ToolOutput, ErrorCode> {
        let job = Job::create(JobLimits {
            kill_on_close: true,
            ..JobLimits::default()
        })
        .map_err(|_| ErrorCode::ProbeSpawnFailed)?;
        let mut command = Command::new(program);
        command
            .args(args)
            .current_dir(workspace_root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW

        let mut child = command.spawn().map_err(|_| ErrorCode::ProbeSpawnFailed)?;
        if let Some(pid) = child.id() {
            job.assign_pid(pid)
                .map_err(|_| ErrorCode::ProbeSpawnFailed)?;
        }

        let mut stdout = child.stdout.take();
        let mut stderr = child.stderr.take();
        let stdout_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            if let Some(ref mut out) = stdout {
                let _ = out.read_to_end(&mut buf).await;
            }
            buf
        });
        let stderr_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            if let Some(ref mut err) = stderr {
                let _ = err.read_to_end(&mut buf).await;
            }
            buf
        });

        let timeout_fut = tokio::time::sleep(Duration::from_millis(manifest.timeout_ms));
        tokio::pin!(timeout_fut);

        tokio::select! {
            () = cancel.cancelled() => {
                if tokio::time::timeout(self.process_cleanup_grace, child.wait()).await.is_err() {
                    let _ = job.terminate(1);
                    let _ = child.kill().await;
                    if tokio::time::timeout(Duration::from_secs(2), child.wait()).await.is_err() {
                        return Err(ErrorCode::CleanupTimeout);
                    }
                }
                stdout_task.abort();
                stderr_task.abort();
                Err(ErrorCode::ProbeDisconnected)
            }
            () = &mut timeout_fut => {
                let _ = job.terminate(1);
                let _ = child.kill().await;
                let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                stdout_task.abort();
                stderr_task.abort();
                Err(ErrorCode::ProbeTimeout)
            }
            status = child.wait() => {
                let exit = status.map_err(|_| ErrorCode::ProbeDisconnected)?;
                let out_bytes = stdout_task.await.unwrap_or_default();
                let err_bytes = stderr_task.await.unwrap_or_default();
                let mut combined = String::from_utf8_lossy(&out_bytes).into_owned();
                if !err_bytes.is_empty() {
                    if !combined.is_empty() {
                        combined.push('\n');
                    }
                    combined.push_str(&String::from_utf8_lossy(&err_bytes));
                }
                if !exit.success() {
                    combined.push_str(&format!("\n[exit_code={:?}]", exit.code()));
                }
                Ok(sanitize_and_bound(&combined, manifest.max_output_bytes, manifest.max_output_lines))
            }
        }
    }
}

pub fn resolve_contained_path(
    workspace_root: &Path,
    candidate: &str,
) -> Result<PathBuf, ErrorCode> {
    if candidate.is_empty() || candidate.contains('\0') {
        return Err(ErrorCode::PathOutOfScope);
    }
    let canonical_root = fs::canonicalize(workspace_root).map_err(|_| ErrorCode::PathOutOfScope)?;
    let raw_path = Path::new(candidate);
    let joined = if raw_path.is_absolute() {
        raw_path.to_path_buf()
    } else {
        canonical_root.join(raw_path)
    };

    if joined.exists() {
        let canonical_target = fs::canonicalize(&joined).map_err(|_| ErrorCode::PathOutOfScope)?;
        if is_within_root(&canonical_target, &canonical_root) {
            return Ok(canonical_target);
        }
        return Err(ErrorCode::PathOutOfScope);
    }

    if raw_path.is_absolute() {
        let mut tail = Vec::new();
        let mut cursor = joined.clone();
        while !cursor.exists() {
            let name = cursor.file_name().ok_or(ErrorCode::PathOutOfScope)?;
            tail.push(name.to_os_string());
            cursor = cursor
                .parent()
                .ok_or(ErrorCode::PathOutOfScope)?
                .to_path_buf();
        }
        let canonical_ancestor =
            fs::canonicalize(&cursor).map_err(|_| ErrorCode::PathOutOfScope)?;
        if !is_within_root(&canonical_ancestor, &canonical_root) {
            return Err(ErrorCode::PathOutOfScope);
        }
        let mut out = canonical_ancestor;
        for part in tail.into_iter().rev() {
            out.push(part);
        }
        return Ok(out);
    }

    let mut clean_rel = PathBuf::new();
    for component in raw_path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => clean_rel.push(part),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(ErrorCode::PathOutOfScope);
            }
        }
    }

    let candidate_path = canonical_root.join(&clean_rel);
    let mut probe = candidate_path.clone();
    while !probe.exists() {
        let Some(parent) = probe.parent() else {
            return Err(ErrorCode::PathOutOfScope);
        };
        probe = parent.to_path_buf();
    }
    let canonical_ancestor = fs::canonicalize(&probe).map_err(|_| ErrorCode::PathOutOfScope)?;
    if !is_within_root(&canonical_ancestor, &canonical_root) {
        return Err(ErrorCode::PathOutOfScope);
    }
    Ok(candidate_path)
}

fn is_within_root(target: &Path, root: &Path) -> bool {
    let norm_target = normalize_win_path(target);
    let norm_root = normalize_win_path(root);
    let target_path = Path::new(&norm_target);
    let root_path = Path::new(&norm_root);
    target_path.starts_with(root_path)
}

fn normalize_win_path(path: &Path) -> String {
    let s = path.to_string_lossy();
    let stripped = s.strip_prefix(r"\\?\").unwrap_or(&s);
    if cfg!(windows) {
        stripped.to_ascii_lowercase()
    } else {
        stripped.to_string()
    }
}

fn sanitize_and_bound(raw: &str, max_bytes: usize, max_lines: usize) -> ToolOutput {
    let (redacted, _) = redact_secrets(raw);
    let mut lines = Vec::new();
    let mut byte_count = 0usize;
    let mut truncated = false;

    for (idx, line) in redacted.lines().enumerate() {
        if idx >= max_lines {
            truncated = true;
            break;
        }
        let needed = line.len() + usize::from(!lines.is_empty());
        if byte_count + needed > max_bytes {
            let remaining = max_bytes.saturating_sub(byte_count);
            if remaining > 0 {
                let partial: String = line.chars().take(remaining).collect();
                lines.push(partial);
            }
            truncated = true;
            break;
        }
        byte_count += needed;
        lines.push(line.to_string());
    }

    ToolOutput {
        trust: "untrusted",
        truncated,
        content: lines.join("\n"),
    }
}
