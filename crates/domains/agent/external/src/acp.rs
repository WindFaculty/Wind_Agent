//! ACP client over stdio (ADR-G3-001): initialize, session/new, session/prompt,
//! handle session/update, answer session/request_permission through the
//! permission broker and serve fs/read_text_file / fs/write_text_file through
//! the Workspace Engine.

pub use std::io::{BufRead, BufReader, Write};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use windagent_platform::job::{Job, JobLimits};
use windagent_policy_api::PermissionCategory;
use windagent_session_api::{SessionMode, ToolKind};
use windagent_types::{ToolCallId, TurnId};

use super::{
    ACP_PROTOCOL_VERSION, AcpActivity, AcpAgentConfig, AcpProbeOutcome, EXTERNAL_TIMEOUT,
    ExternalContext, ExternalError, ExternalRunResult, ItemSink, PROBE_TIMEOUT, acp_environment,
    acp_spawn, command_spec, kind_of, pin_matches, resolve_acp_command,
    resolve_acp_command_current, status_of, unpinned_package_spec_error,
};
use windagent_workspace_api::Workspace;

/// Capability-based negotiation outcome (DES-G5-311): any negotiated
/// protocol version is accepted; there is no strict `protocolVersion == 1`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AcpNegotiated {
    pub protocol_version: u64,
    pub reported_version: Option<String>,
    pub agent_name: Option<String>,
    pub auth_method_ids: Vec<String>,
    pub capabilities: Vec<String>,
}

fn flatten_capabilities(value: &Value, prefix: &str, out: &mut Vec<String>) {
    match value {
        Value::Bool(true) => {
            if !prefix.is_empty() {
                out.push(prefix.to_string());
            }
        }
        Value::Object(map) => {
            for (key, nested) in map {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                flatten_capabilities(nested, &path, out);
            }
        }
        _ => {}
    }
}

/// Parses an `initialize` result into the negotiated view.
#[must_use]
pub fn negotiate_acp_initialize(result: &Value) -> AcpNegotiated {
    let mut capabilities = Vec::new();
    if let Some(caps) = result.get("agentCapabilities") {
        flatten_capabilities(caps, "", &mut capabilities);
    }
    capabilities.sort();
    AcpNegotiated {
        protocol_version: result
            .get("protocolVersion")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        reported_version: result
            .get("agentInfo")
            .and_then(|info| info.get("version"))
            .and_then(Value::as_str)
            .map(str::to_string),
        agent_name: result
            .get("agentInfo")
            .and_then(|info| info.get("name"))
            .and_then(Value::as_str)
            .map(str::to_string),
        auth_method_ids: result
            .get("authMethods")
            .and_then(Value::as_array)
            .map(|methods| {
                methods
                    .iter()
                    .filter_map(|method| method.get("id").and_then(Value::as_str))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        capabilities,
    }
}

/// Fail-closed permission classification for the auto-allow decision
/// (SEC-G5-105): only `read`/`edit`/`search` kinds whose every location
/// resolves inside the workspace (junctions included) may be auto-allowed.
/// Agent-supplied `kind`/`rawInput` never widen this on their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpPermissionClass {
    AutoAllowable,
    NeedsApproval,
}

#[must_use]
pub fn classify_acp_permission(tool_call: &Value, workspace: &dyn Workspace) -> AcpPermissionClass {
    let kind = tool_call
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    if !matches!(kind.as_str(), "read" | "edit" | "search") {
        return AcpPermissionClass::NeedsApproval;
    }
    let Some(locations) = tool_call.get("locations").and_then(Value::as_array) else {
        return AcpPermissionClass::NeedsApproval;
    };
    if locations.is_empty() {
        return AcpPermissionClass::NeedsApproval;
    }
    for location in locations {
        let Some(path) = location.get("path").and_then(Value::as_str) else {
            return AcpPermissionClass::NeedsApproval;
        };
        match workspace.resolve(path, None) {
            Ok(resolved) if !resolved.secret => {}
            _ => return AcpPermissionClass::NeedsApproval,
        }
    }
    AcpPermissionClass::AutoAllowable
}

/// The only option the client ever auto-selects is `allow_once` (DES-G5-311):
/// an agent offering only `allow_always` yields `None` (cancelled outcome).
#[must_use]
pub fn select_permission_option(options: &[Value], allow: bool) -> Option<String> {
    let wanted: &[&str] = if allow {
        &["allow_once"]
    } else {
        &["reject_once", "reject_always"]
    };
    for kind in wanted {
        if let Some(option) = options
            .iter()
            .find(|option| option.get("kind").and_then(Value::as_str) == Some(kind))
            && let Some(id) = option.get("optionId").and_then(Value::as_str)
        {
            return Some(id.to_string());
        }
    }
    None
}

fn option_outcome(option_id: Option<String>) -> Value {
    match option_id {
        Some(option_id) => json!({ "outcome": { "outcome": "selected", "optionId": option_id } }),
        None => json!({ "outcome": { "outcome": "cancelled" } }),
    }
}

/// Result of one `session/prompt` on a persistent [`AcpSession`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcpPromptOutcome {
    Ended {
        stop_reason: String,
        final_text: String,
    },
    /// A permission request became a PH11 approval request: the prompt was
    /// soft-cancelled (`session/cancel`) and the runner must enter
    /// `WaitingApproval`; a later `session/prompt` carries the answer.
    ApprovalPaused {
        stop_reason: String,
        final_text: String,
    },
}

/// One ACP permission request mapped to a PH11 policy action + approval
/// parameters (PH13, DES-ORCH-015).
#[derive(Debug, Clone)]
pub struct AcpPermissionAsk {
    pub action: windagent_policy_api::Action,
    pub category: PermissionCategory,
    pub reason: String,
    pub details: Vec<String>,
    pub identity: Value,
    /// Set when policy hard-denies the request (protected path, write outside
    /// the workspace): no approval is created.
    pub hard_deny: Option<String>,
}

fn acp_locations(tool_call: &Value) -> Vec<String> {
    tool_call
        .get("locations")
        .and_then(Value::as_array)
        .map(|locations| {
            locations
                .iter()
                .filter_map(|location| location.get("path").and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn acp_path_protected(workspace: &dyn Workspace, path: &str) -> bool {
    let raw = std::path::Path::new(path);
    let absolute = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        workspace.root().join(raw)
    };
    windagent_policy_api::is_protected_path(
        &absolute.to_string_lossy(),
        &workspace.profile().root().to_string_lossy(),
        &workspace.display_root().to_string_lossy(),
    )
}

fn bounded_redacted(value: &str) -> String {
    let (redacted, _) = windagent_redaction::redact_secrets(value);
    let (cut, _) = windagent_agent_api::tool::truncate_bytes(&redacted, 1024);
    cut
}

/// Maps an ACP `toolCall` to the PH11 approval table (out/ph13.md c.2):
/// single-location `delete` inside the worktree -> `DeleteFile` + `Delete`
/// (coordinator-approvable via G7); `read`/`search`/`edit` -> file action with
/// the policy category (SecretFile/OutsideWorkspace -> human-only; hard deny
/// from policy); everything else (`execute`, `fetch`, `move`, multi-location
/// delete, unknown) -> `Action::Other` + `ExternalAgent` (human-only, never
/// auto-allowed because `rawInput` is untrusted agent data).
#[must_use]
pub fn map_acp_permission(
    policy: &dyn windagent_policy_api::Policy,
    tool_call: &Value,
    workspace: &dyn Workspace,
    agent: &str,
) -> AcpPermissionAsk {
    let kind = tool_call
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let title = tool_call
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("ACP tool")
        .to_string();
    let locations = acp_locations(tool_call);
    let raw_input = tool_call.get("rawInput").cloned().unwrap_or(Value::Null);
    let identity = json!({
        "kind": kind,
        "title": title,
        "locations": locations,
        "rawInput": raw_input,
    });
    let fallback_details = |title: &str, raw_input: &Value| -> Vec<String> {
        let mut details = vec![title.to_string()];
        if !raw_input.is_null() {
            details.push(bounded_redacted(&raw_input.to_string()));
        }
        details
    };
    let other = |reason: String, details: Vec<String>| AcpPermissionAsk {
        action: windagent_policy_api::Action::Other,
        category: PermissionCategory::ExternalAgent,
        reason,
        details,
        identity: identity.clone(),
        hard_deny: None,
    };
    let hard_deny = |reason: String, details: Vec<String>| AcpPermissionAsk {
        action: windagent_policy_api::Action::Other,
        category: PermissionCategory::OutsideWorkspace,
        reason: reason.clone(),
        details,
        identity: identity.clone(),
        hard_deny: Some(reason),
    };
    // Protected locations (profile store, `.git` internals) are hard-denied
    // before any filesystem resolution: worktree `.git` is a gitfile, so a
    // path below it may not exist yet and must still never be approvable.
    if let Some(protected) = locations
        .iter()
        .find(|path| acp_path_protected(workspace, path))
    {
        return hard_deny(
            format!("protected path: {protected}"),
            vec![protected.clone()],
        );
    }
    match kind.as_str() {
        "delete" if locations.len() == 1 => {
            match windagent_agent_api::tool::file_action(
                workspace,
                &locations[0],
                FileActionKind::Delete,
            ) {
                Ok(action) => AcpPermissionAsk {
                    action,
                    category: PermissionCategory::Delete,
                    reason: format!("Agent ACP `{agent}` yêu cầu xóa tệp: {}", locations[0]),
                    details: vec![locations[0].clone()],
                    identity,
                    hard_deny: None,
                },
                Err(error) => {
                    if error.to_ascii_lowercase().contains("protected") {
                        hard_deny(error, vec![locations[0].clone()])
                    } else {
                        other(
                            format!("Agent ACP `{agent}` yêu cầu xóa: {title}"),
                            fallback_details(&title, &raw_input),
                        )
                    }
                }
            }
        }
        "read" | "search" | "edit" if !locations.is_empty() => {
            let file_kind = if kind == "edit" {
                FileActionKind::Write
            } else {
                FileActionKind::Read
            };
            let mut actions = Vec::new();
            for path in &locations {
                match windagent_agent_api::tool::file_action(workspace, path, file_kind) {
                    Ok(action) => actions.push(action),
                    Err(error) => {
                        if error.to_ascii_lowercase().contains("protected") {
                            return hard_deny(error, locations.clone());
                        }
                        return other(
                            format!("Agent ACP `{agent}` yêu cầu quyền: {title}"),
                            fallback_details(&title, &raw_input),
                        );
                    }
                }
            }
            let default_rules = windagent_policy_api::Rules::default();
            let mut category = None;
            let mut reason = format!("Agent ACP `{agent}` yêu cầu quyền: {title}");
            for action in &actions {
                match policy.evaluate(action, &default_rules) {
                    windagent_policy_api::Decision::Deny { reason: deny } => {
                        return AcpPermissionAsk {
                            action: actions[0].clone(),
                            category: PermissionCategory::OutsideWorkspace,
                            reason: deny.clone(),
                            details: locations.clone(),
                            identity,
                            hard_deny: Some(deny),
                        };
                    }
                    windagent_policy_api::Decision::Ask {
                        category: cat,
                        reason: ask_reason,
                        ..
                    } => {
                        category.get_or_insert(cat);
                        reason = ask_reason;
                    }
                    windagent_policy_api::Decision::Allow => {}
                }
            }
            AcpPermissionAsk {
                action: actions.into_iter().next().expect("locations non-empty"),
                category: category.unwrap_or(PermissionCategory::ExternalAgent),
                reason,
                details: locations.clone(),
                identity,
                hard_deny: None,
            }
        }
        _ => other(
            format!("Agent ACP `{agent}` yêu cầu quyền: {title}"),
            fallback_details(&title, &raw_input),
        ),
    }
}

/// Persistent ACP session used by PH13 orchestration workers: one process in
/// its Job Object (kill-on-close), `session/new` with `mcpServers`, then
/// multiple sequential `session/prompt` calls (preamble, wake/answer mail).
pub struct AcpSession {
    client: Client,
    /// Requested `model`/`effort` options the agent did not advertise.
    pub unsupported_options: Vec<String>,
}

impl AcpSession {
    /// Spawns the ACP process and opens one session: `initialize` (no
    /// `authenticate` when `skip_authenticate` is set), `session/new` with
    /// `mcpServers`, mode mapping and `model`/`effort` config options.
    pub async fn open(ctx: &ExternalContext) -> Result<Self, String> {
        let config = ctx
            .acp
            .as_ref()
            .ok_or_else(|| "ACP agent chưa được cấu hình.".to_string())?;
        if let Some(reason) = unpinned_package_spec_error(config) {
            return Err(reason);
        }
        let launch = resolve_acp_command(config, &ctx.cwd).map_err(|error| error.0)?;
        if let Some(pin) = &config.declaration_pin {
            let current = resolve_acp_command_current(config, &ctx.cwd).map_err(|error| error.0)?;
            if !pin_matches(pin, &current) {
                return Err(
                    "Lệnh ACP đã phân giải không còn khớp ghim khai báo: từ chối chạy \
                     cho tới khi người dùng xác nhận lại ghim."
                        .to_string(),
                );
            }
        }
        let mut environment = acp_environment(config).map_err(|error| error.0)?;
        for (name, value) in &ctx.acp_options.extra_env {
            environment
                .retain(|(existing, _)| !existing.to_string_lossy().eq_ignore_ascii_case(name));
            environment.push((
                std::ffi::OsString::from(name),
                std::ffi::OsString::from(value),
            ));
        }
        let spec = command_spec(&launch.found, &launch.args, &ctx.cwd);
        let job = Job::create(JobLimits {
            kill_on_close: true,
            active_process_limit: Some(64),
            job_memory_limit_bytes: Some(4 * 1024 * 1024 * 1024),
            ui_restrictions: true,
            ..JobLimits::default()
        })
        .map_err(|error| error.to_string())?;
        let mut child = acp_spawn(&spec, &job, &environment).map_err(|error| error.0)?;
        let stdin = child
            .take_stdin()
            .ok_or_else(|| "ACP: không mở được stdin.".to_string())?;
        let stdout = child
            .take_stdout()
            .ok_or_else(|| "ACP: không mở được stdout.".to_string())?;
        let stderr_pipe = child
            .take_stderr()
            .ok_or_else(|| "ACP: không mở được stderr.".to_string())?;
        let (tx, rx) = mpsc::channel::<String>();
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let stderr = Arc::new(Mutex::new(String::new()));
        let stderr_writer = Arc::clone(&stderr);
        std::thread::spawn(move || {
            let reader = BufReader::new(stderr_pipe);
            for line in reader.lines().map_while(Result::ok) {
                if let Ok(mut tail) = stderr_writer.lock() {
                    tail.push_str(&line);
                    tail.push('\n');
                    if tail.len() > super::STDERR_TAIL_BYTES {
                        let (cut, _) = windagent_agent_api::tool::truncate_bytes(
                            &tail,
                            super::STDERR_TAIL_BYTES,
                        );
                        *tail = cut;
                    }
                }
            }
        });
        let mut client = Client {
            job,
            child,
            stdin,
            messages: rx,
            stderr,
            next_id: 1,
            session_id: None,
            activity: AcpActivity::default(),
            approval_paused: false,
        };
        let mut sink = ItemSink::new(Arc::clone(&ctx.session), ctx.turn_id.clone());
        let deadline = Instant::now() + EXTERNAL_TIMEOUT;
        let init = client
            .request(
                "initialize",
                json!({
                    "protocolVersion": ACP_PROTOCOL_VERSION,
                    "clientCapabilities": {
                        "fs": { "readTextFile": true, "writeTextFile": true },
                        "terminal": false,
                    },
                    "clientInfo": { "name": "WindAgent", "version": env!("CARGO_PKG_VERSION") },
                }),
                ctx,
                &mut sink,
                Instant::now() + PROBE_TIMEOUT,
            )
            .await
            .map_err(|error| format!("initialize: {}", error.0))?;
        let negotiated = negotiate_acp_initialize(&init);
        if !ctx.acp_options.skip_authenticate
            && let Some(method_id) = negotiated.auth_method_ids.first()
        {
            client
                .request(
                    "authenticate",
                    json!({ "methodId": method_id }),
                    ctx,
                    &mut sink,
                    Instant::now() + PROBE_TIMEOUT,
                )
                .await
                .map_err(|error| format!("authenticate: {}", error.0))?;
        }
        let mcp_servers: Vec<Value> = ctx
            .acp_options
            .mcp_servers
            .iter()
            .map(super::AcpMcpServer::to_acp_json)
            .collect();
        let created = client
            .request(
                "session/new",
                json!({
                    "cwd": ctx.cwd.to_string_lossy(),
                    "mcpServers": mcp_servers,
                }),
                ctx,
                &mut sink,
                deadline,
            )
            .await
            .map_err(|error| format!("session/new: {}", error.0))?;
        let session_id = created
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| "ACP: session/new không trả sessionId.".to_string())?
            .to_string();
        client.session_id = Some(session_id.clone());
        if ctx.cancel.is_cancelled() {
            return Err("Đã hủy.".to_string());
        }
        let agent_key = config.id.clone().unwrap_or_else(|| config.name.clone());
        let available_modes: Vec<String> = created
            .get("modes")
            .and_then(|modes| modes.get("availableModes"))
            .and_then(Value::as_array)
            .map(|modes| {
                modes
                    .iter()
                    .filter_map(|mode| mode.get("id").and_then(Value::as_str))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let current_mode = created
            .get("modes")
            .and_then(|modes| modes.get("currentModeId"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let session_mode = ctx.session.mode().unwrap_or_default();
        if let Some(mode_id) = resolve_acp_mode_id(&agent_key, session_mode, &available_modes)
            && current_mode.as_deref() != Some(mode_id.as_str())
        {
            let _ = client
                .request(
                    "session/set_mode",
                    json!({ "sessionId": session_id, "modeId": mode_id }),
                    ctx,
                    &mut sink,
                    deadline,
                )
                .await;
        }
        let config_options = created
            .get("configOptions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut unsupported_options = Vec::new();
        if let Some(model) = ctx.acp_options.model.as_deref() {
            if let Some(choice) = resolve_acp_config_option(&config_options, "model", model) {
                let _ = client
                    .request(
                        "session/set_config_option",
                        json!({
                            "sessionId": session_id,
                            "configId": choice.config_id,
                            "value": choice.value,
                        }),
                        ctx,
                        &mut sink,
                        deadline,
                    )
                    .await;
            } else {
                unsupported_options.push("model".to_string());
            }
        }
        if let Some(effort) = ctx.acp_options.effort.as_deref() {
            let choice = resolve_acp_config_option(&config_options, "effort", effort)
                .or_else(|| resolve_acp_config_option(&config_options, "reasoning_effort", effort));
            if let Some(choice) = choice {
                let _ = client
                    .request(
                        "session/set_config_option",
                        json!({
                            "sessionId": session_id,
                            "configId": choice.config_id,
                            "value": choice.value,
                        }),
                        ctx,
                        &mut sink,
                        deadline,
                    )
                    .await;
            } else {
                unsupported_options.push("effort".to_string());
            }
        }
        Ok(Self {
            client,
            unsupported_options,
        })
    }

    /// Sends one `session/prompt` on the open session and waits for its
    /// result, streaming `session/update` items into `turn_id`.
    pub async fn prompt(
        &mut self,
        ctx: &ExternalContext,
        turn_id: &TurnId,
        text: String,
    ) -> Result<AcpPromptOutcome, String> {
        let session_id = self
            .client
            .session_id
            .clone()
            .ok_or_else(|| "ACP session is not open.".to_string())?;
        let mut turn_ctx = super::clone_context(ctx);
        turn_ctx.turn_id = turn_id.clone();
        let mut sink = ItemSink::new(Arc::clone(&turn_ctx.session), turn_id.clone());
        let deadline = Instant::now() + EXTERNAL_TIMEOUT;
        self.client.approval_paused = false;
        let prompt = self
            .client
            .request(
                "session/prompt",
                json!({
                    "sessionId": session_id,
                    "prompt": [{ "type": "text", "text": text }],
                }),
                &turn_ctx,
                &mut sink,
                deadline,
            )
            .await
            .map_err(|error| self.error_with_stderr(error.0))?;
        let stop_reason = prompt
            .get("stopReason")
            .and_then(Value::as_str)
            .unwrap_or("end_turn")
            .to_string();
        self.client.activity.on_stop_reason();
        if std::mem::take(&mut self.client.approval_paused) {
            return Ok(AcpPromptOutcome::ApprovalPaused {
                stop_reason,
                final_text: sink.final_text.clone(),
            });
        }
        Ok(AcpPromptOutcome::Ended {
            stop_reason,
            final_text: sink.final_text.clone(),
        })
    }

    /// Appends the redacted, bounded stderr tail to a prompt error (the
    /// agent's own error message often omits why it exited).
    fn error_with_stderr(&self, error: String) -> String {
        let stderr_tail = self
            .client
            .stderr
            .lock()
            .map(|tail| tail.clone())
            .unwrap_or_default();
        let trimmed = stderr_tail.trim();
        if trimmed.is_empty() {
            return error;
        }
        let (redacted, _) = windagent_redaction::redact_secrets(trimmed);
        let (cut, _) = windagent_agent_api::tool::truncate_bytes(&redacted, 2048);
        format!("{error}\n[stderr]\n{cut}")
    }

    /// Sends the `session/cancel` notification without terminating the
    /// process (the session stays usable for a later prompt).
    pub fn cancel_soft(&mut self) {
        if let Some(session_id) = &self.client.session_id {
            let _ = self.client.send(&json!({
                "jsonrpc": "2.0",
                "method": "session/cancel",
                "params": { "sessionId": session_id },
            }));
        }
    }

    /// Sends `session/cancel` (best effort), terminates the Job Object and
    /// waits up to 5 s for the process to exit. Returns whether it exited.
    pub async fn shutdown(&mut self) -> bool {
        self.cancel_soft();
        let _ = self.client.job.terminate(1);
        for _ in 0..500 {
            if matches!(self.client.child.try_wait(), Ok(Some(_))) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        matches!(self.client.child.try_wait(), Ok(Some(_)))
    }
}

fn find_mode_exact<'a>(available: &'a [String], wanted: &str) -> Option<&'a String> {
    available
        .iter()
        .find(|id| id.eq_ignore_ascii_case(wanted))
        .or_else(|| {
            available
                .iter()
                .find(|id| id.to_ascii_lowercase().contains(wanted))
        })
}

/// Maps a WindAgent session mode onto an advertised agent mode id via a
/// small per-agent table with a generic fallback (DES-G5-311, R7 goose).
#[must_use]
pub fn resolve_acp_mode_id(
    agent_key: &str,
    mode: SessionMode,
    available: &[String],
) -> Option<String> {
    if available.is_empty() {
        return None;
    }
    let key = agent_key.to_ascii_lowercase();
    // Autonomous maps onto the same unrestricted agent ids as Normal: an
    // external agent has no autonomous mode to select, so it gets the
    // build/default mode that can edit and run commands. Orchestrate is a
    // host coordinator mode with no separate ACP mode, so it uses the same ids.
    let table: &[&str] = if key.contains("opencode") {
        match mode {
            SessionMode::Normal | SessionMode::Orchestrate => &["build", "default"],
            SessionMode::Autonomous => &["build", "default"],
            SessionMode::Plan | SessionMode::Spec => &["plan"],
        }
    } else if key.contains("claude") {
        match mode {
            SessionMode::Normal | SessionMode::Orchestrate => &["default", "acceptedits"],
            SessionMode::Autonomous => &["default", "acceptedits"],
            SessionMode::Plan | SessionMode::Spec => &["plan"],
        }
    } else if key.contains("codex") {
        match mode {
            SessionMode::Normal | SessionMode::Orchestrate => &["agent"],
            SessionMode::Autonomous => &["agent"],
            SessionMode::Plan | SessionMode::Spec => &["read-only", "plan"],
        }
    } else {
        match mode {
            SessionMode::Normal | SessionMode::Orchestrate => &["default", "build", "agent"],
            SessionMode::Autonomous => &["default", "build", "agent"],
            SessionMode::Plan => &["plan"],
            SessionMode::Spec => &["spec", "plan"],
        }
    };
    for wanted in table {
        if let Some(found) = find_mode_exact(available, wanted) {
            return Some(found.clone());
        }
    }
    None
}

/// One resolved `session/set_config_option` call (DES-G5-311).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpConfigOptionChoice {
    pub config_id: String,
    pub value: String,
}

/// Finds the config option for `wanted_id` (by id or name) that accepts
/// `value`; a fixed value list that does not contain it yields `None`.
#[must_use]
pub fn resolve_acp_config_option(
    options: &[Value],
    wanted_id: &str,
    value: &str,
) -> Option<AcpConfigOptionChoice> {
    for option in options {
        let id = option.get("id").and_then(Value::as_str);
        let name = option.get("name").and_then(Value::as_str);
        if !id.is_some_and(|id| id.eq_ignore_ascii_case(wanted_id))
            && !name.is_some_and(|name| name.eq_ignore_ascii_case(wanted_id))
        {
            continue;
        }
        if let Some(values) = option.get("options").and_then(Value::as_array)
            && !values.is_empty()
        {
            let accepted = values.iter().any(|entry| {
                entry.as_str() == Some(value)
                    || entry.get("value").and_then(Value::as_str) == Some(value)
            });
            if !accepted {
                return None;
            }
        }
        return Some(AcpConfigOptionChoice {
            config_id: id.unwrap_or(wanted_id).to_string(),
            value: value.to_string(),
        });
    }
    None
}

/// Multiset line diff: (added, removed) between two texts.
fn diff_line_counts(old_text: &str, new_text: &str) -> (u64, u64) {
    let mut remaining: Vec<&str> = old_text.lines().collect();
    let mut added = 0u64;
    for line in new_text.lines() {
        if let Some(position) = remaining.iter().position(|candidate| *candidate == line) {
            remaining.remove(position);
        } else {
            added += 1;
        }
    }
    (added, remaining.len() as u64)
}

fn record_diff_blocks(activity: &mut AcpActivity, tool_call_id: &str, content: Option<&Value>) {
    let Some(blocks) = content.and_then(Value::as_array) else {
        return;
    };
    for block in blocks {
        if block.get("type").and_then(Value::as_str) != Some("diff") {
            continue;
        }
        let Some(path) = block.get("path").and_then(Value::as_str) else {
            continue;
        };
        let old_text = block.get("oldText").and_then(Value::as_str).unwrap_or("");
        let new_text = block.get("newText").and_then(Value::as_str).unwrap_or("");
        let (added, removed) = diff_line_counts(old_text, new_text);
        activity.record_diff_block(tool_call_id, path, added, removed);
    }
}

/// One short blocking `initialize` handshake in its own Job Object
/// (DES-G5-311 probe). The process is terminated on every path.
#[must_use]
pub fn probe_agent(config: &AcpAgentConfig, cwd: &std::path::Path) -> AcpProbeOutcome {
    let unreachable = |error: String| AcpProbeOutcome {
        reachable: false,
        error: Some(error),
        ..AcpProbeOutcome::default()
    };
    // A probe handshakes whatever the config resolves to *now*; the pin
    // only governs real launches.
    let launch = match resolve_acp_command_current(config, cwd) {
        Ok(launch) => launch,
        Err(error) => return unreachable(error.0),
    };
    let environment = match acp_environment(config) {
        Ok(env) => env,
        Err(error) => return unreachable(error.0),
    };
    let job = match Job::create(JobLimits {
        kill_on_close: true,
        active_process_limit: Some(16),
        job_memory_limit_bytes: Some(1024 * 1024 * 1024),
        ui_restrictions: true,
        ..JobLimits::default()
    }) {
        Ok(job) => job,
        Err(error) => return unreachable(error.to_string()),
    };
    let spec = command_spec(&launch.found, &launch.args, cwd);
    let mut child = match acp_spawn(&spec, &job, &environment) {
        Ok(child) => child,
        Err(error) => return unreachable(error.0),
    };
    let Some(mut stdin) = child.take_stdin() else {
        return unreachable("ACP probe: không mở được stdin.".to_string());
    };
    let Some(stdout) = child.take_stdout() else {
        return unreachable("ACP probe: không mở được stdout.".to_string());
    };
    if let Some(stderr) = child.take_stderr() {
        std::thread::spawn(move || {
            let reader = BufReader::new(stderr);
            for _ in reader.lines() {}
        });
    }
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let request = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": ACP_PROTOCOL_VERSION,
            "clientCapabilities": {
                "fs": { "readTextFile": true, "writeTextFile": true },
                "terminal": false,
            },
            "clientInfo": { "name": "WindAgent", "version": env!("CARGO_PKG_VERSION") },
        },
    });
    let mut line = match serde_json::to_string(&request) {
        Ok(line) => line,
        Err(error) => return unreachable(error.to_string()),
    };
    line.push('\n');
    if stdin
        .write_all(line.as_bytes())
        .and_then(|_| stdin.flush())
        .is_err()
    {
        let _ = job.terminate(1);
        return unreachable("ACP probe: không ghi được stdin.".to_string());
    }
    let deadline = Instant::now() + PROBE_TIMEOUT;
    let outcome = loop {
        if Instant::now() >= deadline {
            break unreachable(
                "Agent ACP không trả lời probe trong thời gian cho phép.".to_string(),
            );
        }
        match rx.try_recv() {
            Ok(raw) => {
                let Ok(value) = serde_json::from_str::<Value>(&raw) else {
                    continue;
                };
                if value.get("id").and_then(Value::as_u64) != Some(1)
                    || value.get("method").is_some()
                {
                    continue;
                }
                if let Some(error) = value.get("error") {
                    let message = error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("agent trả lỗi khi initialize");
                    break unreachable(message.to_string());
                }
                // A bare JSON-RPC result is not a negotiation: the agent
                // must report a protocolVersion (any u64) before the probe
                // may mark it reachable (DES-G5-311).
                let Some(result) = value.get("result") else {
                    break unreachable(
                        "Agent ACP trả lời initialize không kèm kết quả.".to_string(),
                    );
                };
                if result
                    .get("protocolVersion")
                    .and_then(Value::as_u64)
                    .is_none()
                {
                    break unreachable(
                        "Agent ACP trả lời initialize thiếu protocolVersion.".to_string(),
                    );
                }
                let negotiated = negotiate_acp_initialize(result);
                break AcpProbeOutcome {
                    reachable: true,
                    protocol_version: Some(negotiated.protocol_version),
                    reported_version: negotiated.reported_version,
                    agent_name: negotiated.agent_name,
                    capabilities: negotiated.capabilities,
                    auth_method_ids: negotiated.auth_method_ids,
                    error: None,
                };
            }
            Err(mpsc::TryRecvError::Empty) => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                break unreachable("Agent ACP đã đóng stdout trước khi trả lời probe.".to_string());
            }
        }
    };
    let _ = job.terminate(1);
    outcome
}
use windagent_agent_api::tool::FileActionKind;
use windagent_agent_api::tool::{ApproveOutcome, ToolServices as _};

struct Client {
    job: Job,
    child: windagent_platform::job::ChildPipes,
    stdin: std::fs::File,
    messages: mpsc::Receiver<String>,
    stderr: Arc<Mutex<String>>,
    next_id: u64,
    session_id: Option<String>,
    activity: AcpActivity,
    /// Set when a worker permission request became a pending PH11 approval
    /// and the prompt was soft-cancelled (PH13).
    approval_paused: bool,
}

impl Client {
    fn send(&mut self, value: &Value) -> Result<(), ExternalError> {
        let mut line =
            serde_json::to_string(value).map_err(|error| ExternalError(error.to_string()))?;
        line.push('\n');
        self.stdin
            .write_all(line.as_bytes())
            .and_then(|_| self.stdin.flush())
            .map_err(|error| ExternalError(format!("ACP stdin: {error}")))
    }

    fn respond_result(&mut self, id: &Value, result: Value) -> Result<(), ExternalError> {
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "result": result }))
    }

    fn respond_error(&mut self, id: &Value, message: &str) -> Result<(), ExternalError> {
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32000, "message": message },
        }))
    }

    async fn request(
        &mut self,
        method: &str,
        params: Value,
        ctx: &ExternalContext,
        sink: &mut ItemSink,
        deadline: Instant,
    ) -> Result<Value, ExternalError> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))?;
        self.wait_response(id, ctx, sink, deadline).await
    }

    async fn wait_response(
        &mut self,
        id: u64,
        ctx: &ExternalContext,
        sink: &mut ItemSink,
        deadline: Instant,
    ) -> Result<Value, ExternalError> {
        loop {
            if ctx.cancel.is_cancelled() {
                self.cancel(ctx)?;
                return Err(ExternalError("Đã hủy.".to_string()));
            }
            if Instant::now() >= deadline {
                let _ = self.job.terminate(1);
                return Err(ExternalError(
                    "Agent ACP không trả lời trong thời gian cho phép.".to_string(),
                ));
            }
            match self.messages.try_recv() {
                Ok(line) => {
                    let Ok(value) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    if value.get("id").and_then(Value::as_u64) == Some(id)
                        && value.get("method").is_none()
                    {
                        if let Some(error) = value.get("error") {
                            return Err(ExternalError(format!(
                                "ACP trả lỗi: {}",
                                error.get("message").and_then(Value::as_str).unwrap_or("?")
                            )));
                        }
                        return Ok(value.get("result").cloned().unwrap_or(Value::Null));
                    }
                    // A late response to an earlier (cancelled/abandoned)
                    // request carries an id without a method: ignore it
                    // instead of answering it as an unsupported method.
                    if value.get("method").is_none() {
                        continue;
                    }
                    self.handle_incoming(&value, ctx, sink).await?;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    return Err(ExternalError(
                        "Agent ACP đã đóng stdout trước khi trả lời.".to_string(),
                    ));
                }
            }
        }
    }

    fn cancel(&mut self, ctx: &ExternalContext) -> Result<(), ExternalError> {
        let _ = ctx;
        if let Some(session_id) = &self.session_id {
            let _ = self.send(&json!({
                "jsonrpc": "2.0",
                "method": "session/cancel",
                "params": { "sessionId": session_id },
            }));
        }
        let _ = self.job.terminate(1);
        Ok(())
    }

    async fn handle_incoming(
        &mut self,
        value: &Value,
        ctx: &ExternalContext,
        sink: &mut ItemSink,
    ) -> Result<(), ExternalError> {
        let method = value.get("method").and_then(Value::as_str).unwrap_or("");
        match method {
            "session/update" => {
                self.handle_update(value, sink).await?;
            }
            "session/request_permission" => {
                let params = value.get("params").cloned().unwrap_or(Value::Null);
                self.activity.on_permission_pending();
                let decision = self.decide_permission(&params, ctx).await?;
                self.activity.on_permission_answered();
                if decision.is_none()
                    && ctx.acp_options.worker
                    && ctx.session.has_background_pending()
                {
                    // PH11: the permission ask became an approval request.
                    // Answer `cancelled`, cancel the current prompt softly and
                    // let the runner wait at WaitingApproval for the answer.
                    self.approval_paused = true;
                    self.cancel_soft_inner();
                }
                let options = params
                    .get("options")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                // Only `allow_once` is ever selected (DES-G5-311); a missing
                // rating, a background stop, or an agent offering only
                // `allow_always` all answer `cancelled`.
                let result = match decision {
                    Some(allow) => option_outcome(select_permission_option(&options, allow)),
                    None => option_outcome(None),
                };
                if let Some(id) = value.get("id") {
                    self.respond_result(id, result)?;
                }
            }
            "fs/read_text_file" => {
                let params = value.get("params").cloned().unwrap_or(Value::Null);
                let result = self.read_text(&params, ctx).await;
                match (value.get("id"), result) {
                    (Some(id), Ok(content)) => {
                        self.respond_result(id, json!({ "content": content }))?
                    }
                    (Some(id), Err(error)) => self.respond_error(id, &error)?,
                    _ => {}
                }
            }
            "fs/write_text_file" => {
                let params = value.get("params").cloned().unwrap_or(Value::Null);
                let result = self.write_text(&params, ctx).await;
                match (value.get("id"), result) {
                    (Some(id), Ok(())) => self.respond_result(id, Value::Null)?,
                    (Some(id), Err(error)) => self.respond_error(id, &error)?,
                    _ => {}
                }
            }
            _ if value.get("id").is_some() => {
                if let Some(id) = value.get("id") {
                    self.respond_error(id, "WindAgent không hỗ trợ phương thức ACP này.")?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    async fn handle_update(
        &mut self,
        value: &Value,
        sink: &mut ItemSink,
    ) -> Result<(), ExternalError> {
        let update = value
            .get("params")
            .and_then(|params| params.get("update"))
            .cloned()
            .unwrap_or(Value::Null);
        let kind = update
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .unwrap_or("");
        match kind {
            "agent_message_chunk" => {
                if let Some(text) = content_text(update.get("content")) {
                    sink.text(&text).await?;
                }
            }
            "agent_thought_chunk" => {
                self.activity.on_thought_chunk();
                if let Some(text) = content_text(update.get("content")) {
                    sink.reasoning(&text).await?;
                }
            }
            "usage_update" => {
                self.activity.record_usage(&update);
            }
            "tool_call" => {
                let id = update
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .unwrap_or("acp-tool");
                let title = update
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("ACP tool");
                let tool_kind = kind_of(
                    &update
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or("other")
                        .to_ascii_lowercase(),
                );
                let status = status_of(update.get("status").and_then(Value::as_str));
                let args = update
                    .get("rawInput")
                    .map(|value| value.to_string())
                    .unwrap_or_default();
                sink.tool(id, title, tool_kind, status, &args, None).await?;
                self.activity.on_tool_call(id, title, status);
                record_diff_blocks(&mut self.activity, id, update.get("content"));
                // rawInput path is the last fallback (DES-G5-312): it only
                // lists the path (zero counts) and is a no-op when a diff
                // block for this tool+path was already recorded.
                if matches!(tool_kind, ToolKind::Edit)
                    && let Some(path) = raw_input_path(update.get("rawInput"))
                {
                    self.activity.record_diff_fallback(id, &path, 0, 0);
                }
            }
            "tool_call_update" => {
                let id = update
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .unwrap_or("acp-tool");
                let status = status_of(update.get("status").and_then(Value::as_str));
                let output = content_text(update.get("content"));
                sink.tool(
                    id,
                    "ACP tool",
                    ToolKind::Other,
                    status,
                    "",
                    output.as_deref(),
                )
                .await?;
                self.activity.on_tool_call(id, "ACP tool", status);
                record_diff_blocks(&mut self.activity, id, update.get("content"));
            }
            _ => {}
        }
        Ok(())
    }

    /// Background turns never block on a human: only a declared agent with
    /// an auto-allowable classification (SEC-G5-105) is allowed silently;
    /// everything else answers `cancelled` and the run stops for approval.
    /// Interactive turns always ask the present user.
    async fn decide_permission(
        &mut self,
        params: &Value,
        ctx: &ExternalContext,
    ) -> Result<Option<bool>, ExternalError> {
        if let Some(background) = &ctx.acp_options.background {
            let tool_call = params.get("toolCall").cloned().unwrap_or(Value::Null);
            let class = classify_acp_permission(&tool_call, &*ctx.workspace);
            if background.declared && class == AcpPermissionClass::AutoAllowable {
                return Ok(Some(true));
            }
            if ctx.acp_options.worker {
                return self.ask_permission_worker(params, ctx).await;
            }
            if ctx.session.safety_guard().is_none() {
                return Ok(None);
            }
        }
        self.ask_permission(params, ctx).await
    }

    /// PH13 worker permission: map the ACP toolCall to a policy action and
    /// route it through PH11 (`ask_user` -> `WorkerApprovalGuard`). A pending
    /// approval leaves `background_pending` set and returns `None` (the caller
    /// answers `cancelled` + soft `session/cancel`).
    async fn ask_permission_worker(
        &mut self,
        params: &Value,
        ctx: &ExternalContext,
    ) -> Result<Option<bool>, ExternalError> {
        let tool_call = params.get("toolCall").cloned().unwrap_or(Value::Null);
        let ask = map_acp_permission(
            ctx.session.policy(),
            &tool_call,
            &*ctx.workspace,
            &ctx.agent,
        );
        if ask.hard_deny.is_some() {
            return Ok(Some(false));
        }
        let rules = ctx.session.rules().unwrap_or_default();
        if let windagent_policy_api::Decision::Deny { .. } =
            ctx.session.policy().evaluate(&ask.action, &rules)
        {
            return Ok(Some(false));
        }
        let tool_call_id = tool_call
            .get("toolCallId")
            .and_then(Value::as_str)
            .unwrap_or("acp-permission");
        let outcome = ctx
            .session
            .ask_user(
                "acp_permission",
                &ask.action,
                &ask.identity,
                &ToolCallId::from(format!("acp-perm-{tool_call_id}")),
                &ctx.turn_id,
                ask.category,
                &ask.reason,
                ask.details,
                &ctx.cancel,
            )
            .await
            .map_err(|error| ExternalError(error.to_string()))?;
        Ok(match outcome {
            windagent_agent::session::permission::WaitOutcome::Allow => Some(true),
            windagent_agent::session::permission::WaitOutcome::Deny => Some(false),
            windagent_agent::session::permission::WaitOutcome::Cancelled => None,
        })
    }

    fn cancel_soft_inner(&mut self) {
        if let Some(session_id) = &self.session_id {
            let _ = self.send(&json!({
                "jsonrpc": "2.0",
                "method": "session/cancel",
                "params": { "sessionId": session_id },
            }));
        }
    }

    async fn ask_permission(
        &mut self,
        params: &Value,
        ctx: &ExternalContext,
    ) -> Result<Option<bool>, ExternalError> {
        let tool_call = params.get("toolCall").cloned().unwrap_or(Value::Null);
        let tool_call_id = tool_call
            .get("toolCallId")
            .and_then(Value::as_str)
            .unwrap_or("acp-permission");
        let title = tool_call
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("agent ngoài xin quyền");
        let details: Vec<String> = tool_call
            .get("locations")
            .and_then(Value::as_array)
            .map(|locations| {
                locations
                    .iter()
                    .filter_map(|location| location.get("path").and_then(Value::as_str))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let outcome = ctx
            .session
            .ask_user(
                if ctx.session.safety_guard().is_some() {
                    "acp_permission"
                } else {
                    "spawn_agent"
                },
                &windagent_policy_api::Action::SpawnAgent {
                    kind: windagent_policy_api::AgentKind::External(ctx.agent.clone()),
                    first_use_in_session: false,
                },
                params,
                &ToolCallId::from(tool_call_id),
                &ctx.turn_id,
                PermissionCategory::ExternalAgent,
                &format!("Agent ngoài yêu cầu quyền: {title}"),
                details,
                &ctx.cancel,
            )
            .await
            .map_err(|error| ExternalError(error.to_string()))?;
        Ok(match outcome {
            windagent_agent::session::permission::WaitOutcome::Allow => Some(true),
            windagent_agent::session::permission::WaitOutcome::Deny => Some(false),
            windagent_agent::session::permission::WaitOutcome::Cancelled => None,
        })
    }

    async fn read_text(&mut self, params: &Value, ctx: &ExternalContext) -> Result<String, String> {
        let path = params
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| "ACP fs/read_text_file thiếu path.".to_string())?;
        let action =
            windagent_agent_api::tool::file_action(&*ctx.workspace, path, FileActionKind::Read)?;
        if !self.approve(&action, params, ctx).await? {
            return Err("Người dùng từ chối đọc tệp.".to_string());
        }
        let approval = match &action {
            windagent_policy_api::Action::ReadFile { facts, .. } if !facts.inside_workspace => {
                let candidate = std::path::Path::new(path);
                let candidate = if candidate.is_absolute() {
                    candidate.to_path_buf()
                } else {
                    ctx.workspace.root().join(candidate)
                };
                Some(
                    ctx.workspace
                        .approve_outside(&candidate)
                        .map_err(|error| error.to_string())?,
                )
            }
            _ => None,
        };
        let resolved = ctx
            .workspace
            .resolve(path, approval.as_ref())
            .map_err(|error| error.to_string())?;
        let read = ctx
            .workspace
            .read_text(&resolved)
            .map_err(|error| error.to_string())?;
        let windagent_workspace_api::ReadResult::Text(text) = read else {
            return Err("Tệp nhị phân không đọc được qua ACP.".to_string());
        };
        let lines: Vec<&str> = text.text.split('\n').collect();
        // ACP `line` is 1-based; default to the first line.
        let start = params
            .get("line")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .max(1) as usize
            - 1;
        let limit = params
            .get("limit")
            .and_then(Value::as_u64)
            .map(|limit| limit as usize)
            .unwrap_or(usize::MAX);
        Ok(lines
            .iter()
            .skip(start)
            .take(limit)
            .copied()
            .collect::<Vec<_>>()
            .join("\n"))
    }

    async fn write_text(&mut self, params: &Value, ctx: &ExternalContext) -> Result<(), String> {
        use windagent_workspace_api::{ChangeSetMeta, Edit, FileEdit};
        let path = params
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| "ACP fs/write_text_file thiếu path.".to_string())?;
        let content = params
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let action =
            windagent_agent_api::tool::file_action(&*ctx.workspace, path, FileActionKind::Write)?;
        if !self.approve(&action, params, ctx).await? {
            return Err("Người dùng từ chối ghi tệp.".to_string());
        }
        let resolved = ctx
            .workspace
            .resolve(path, None)
            .map_err(|error| error.to_string())?;
        let meta = ChangeSetMeta {
            source: windagent_workspace_api::ChangeSource::ExternalAgent,
            session_id: Some(ctx.session.id().clone()),
            turn_id: Some(ctx.turn_id.clone()),
            tool_call_id: None,
        };
        let added_lines = content.lines().count() as u64;
        let edit = if resolved.absolute.exists() {
            let read = ctx
                .workspace
                .read_text(&resolved)
                .map_err(|error| error.to_string())?;
            let base = match read {
                windagent_workspace_api::ReadResult::Text(text) => text.version,
                windagent_workspace_api::ReadResult::Binary(binary) => binary.version,
            };
            FileEdit::Update {
                path: path.to_string(),
                base,
                edit: Edit::Text(content),
            }
        } else {
            FileEdit::Create {
                path: path.to_string(),
                text: content,
            }
        };
        let changeset = ctx
            .workspace
            .draft(meta, vec![edit])
            .map_err(|error| error.to_string())?;
        ctx.workspace
            .commit(changeset.clone())
            .await
            .map_err(|error| error.to_string())?;
        ctx.session
            .record_changeset(&changeset)
            .await
            .map_err(|error| error.to_string())?;
        // Diff fallback for the aggregator when the agent sends no diff
        // block of its own (DES-G5-312): the ChangeSet above is the truth.
        // `record_diff_fallback` is a no-op when a diff block for the
        // current tool call already covered this path, and a later diff
        // block replaces this fallback instead of adding to it.
        let tool_id = self
            .activity
            .current_tool_id()
            .unwrap_or_default()
            .to_string();
        self.activity
            .record_diff_fallback(&tool_id, path, added_lines, 0);
        Ok(())
    }

    async fn approve(
        &mut self,
        action: &windagent_policy_api::Action,
        params: &Value,
        ctx: &ExternalContext,
    ) -> Result<bool, String> {
        let call_id = ToolCallId::from(format!("acp-fs-{}", uuid::Uuid::new_v4()));
        let outcome = ctx
            .session
            .approve_action(
                "spawn_agent",
                params,
                &call_id,
                &ctx.turn_id,
                action,
                &ctx.cancel,
            )
            .await
            .map_err(|error| error.to_string())?;
        Ok(match outcome {
            ApproveOutcome::Allow => true,
            ApproveOutcome::Deny(_) => false,
            ApproveOutcome::Cancelled => false,
        })
    }
}

/// Last-resort diff path from a tool call's `rawInput` (DES-G5-312): only a
/// path listing, never a permission input.
fn raw_input_path(raw_input: Option<&Value>) -> Option<String> {
    let raw_input = raw_input?;
    [
        "path",
        "filePath",
        "file_path",
        "targetFilePath",
        "target_file_path",
    ]
    .iter()
    .find_map(|key| raw_input.get(*key).and_then(Value::as_str))
    .map(str::to_string)
}

fn content_text(value: Option<&Value>) -> Option<String> {
    let value = value?;
    if let Some(text) = value.as_str() {
        return Some(text.to_string());
    }
    if let Some(array) = value.as_array() {
        let text = array
            .iter()
            .filter_map(|block| {
                if block.get("type").and_then(Value::as_str) == Some("text") {
                    block.get("text").and_then(Value::as_str)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        return (!text.is_empty()).then_some(text);
    }
    value
        .get("text")
        .and_then(Value::as_str)
        .map(str::to_string)
}

pub(super) async fn run(ctx: &ExternalContext) -> Result<ExternalRunResult, String> {
    let config = ctx
        .acp
        .as_ref()
        .ok_or_else(|| "ACP agent chưa được cấu hình.".to_string())?;
    // Defense in depth (SEC-G5-106): the delegation gate already refuses a
    // floating npx/uvx spec at schedule declaration, but a background run
    // must refuse it at launch too instead of re-resolving the newest
    // release unattended. Interactive runs keep their own-login behaviour.
    if ctx.acp_options.background.is_some()
        && let Some(reason) = unpinned_package_spec_error(config)
    {
        return Err(reason);
    }
    let launch = resolve_acp_command(config, &ctx.cwd).map_err(|error| error.0)?;
    // Fail closed at launch (SEC-G5-106): a present declaration pin must
    // still match the current resolution, never silently launch whatever
    // the config resolves to now.
    if let Some(pin) = &config.declaration_pin {
        let current = resolve_acp_command_current(config, &ctx.cwd).map_err(|error| error.0)?;
        if !pin_matches(pin, &current) {
            return Err(
                "Lệnh ACP đã phân giải không còn khớp ghim khai báo: từ chối chạy \
                 cho tới khi người dùng xác nhận lại ghim."
                    .to_string(),
            );
        }
    }
    let environment = acp_environment(config).map_err(|error| error.0)?;
    let spec = command_spec(&launch.found, &launch.args, &ctx.cwd);
    let job = Job::create(JobLimits {
        kill_on_close: true,
        active_process_limit: Some(64),
        job_memory_limit_bytes: Some(4 * 1024 * 1024 * 1024),
        ui_restrictions: true,
        ..JobLimits::default()
    })
    .map_err(|error| error.to_string())?;
    let mut child = acp_spawn(&spec, &job, &environment).map_err(|error| error.0)?;
    let stdin = child
        .take_stdin()
        .ok_or_else(|| "ACP: không mở được stdin.".to_string())?;
    let stdout = child
        .take_stdout()
        .ok_or_else(|| "ACP: không mở được stdout.".to_string())?;
    let stderr_pipe = child
        .take_stderr()
        .ok_or_else(|| "ACP: không mở được stderr.".to_string())?;
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let stderr = Arc::new(Mutex::new(String::new()));
    let stderr_writer = Arc::clone(&stderr);
    std::thread::spawn(move || {
        let reader = BufReader::new(stderr_pipe);
        for line in reader.lines().map_while(Result::ok) {
            if let Ok(mut tail) = stderr_writer.lock() {
                tail.push_str(&line);
                tail.push('\n');
                if tail.len() > super::STDERR_TAIL_BYTES {
                    let (cut, _) =
                        windagent_agent_api::tool::truncate_bytes(&tail, super::STDERR_TAIL_BYTES);
                    *tail = cut;
                }
            }
        }
    });
    let mut client = Client {
        job,
        child,
        stdin,
        messages: rx,
        stderr,
        next_id: 1,
        session_id: None,
        activity: AcpActivity::default(),
        approval_paused: false,
    };
    let started = Instant::now();
    let outcome = run_client(&mut client, ctx, started).await;
    let _ = client.job.terminate(0);
    for _ in 0..20 {
        if let Ok(Some(_)) = client.child.try_wait() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let stderr_tail = client
        .stderr
        .lock()
        .map(|tail| tail.clone())
        .unwrap_or_default();
    match outcome {
        Ok(result) => Ok(ExternalRunResult {
            stderr_tail,
            duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            ..result
        }),
        Err(error) => Err(if stderr_tail.trim().is_empty() {
            error
        } else {
            format!("{error}\n[stderr]\n{}", stderr_tail.trim())
        }),
    }
}

async fn run_client(
    client: &mut Client,
    ctx: &ExternalContext,
    started: Instant,
) -> Result<ExternalRunResult, String> {
    let deadline = started + EXTERNAL_TIMEOUT;
    let mut sink = ItemSink::new(Arc::clone(&ctx.session), ctx.turn_id.clone());
    let init = client
        .request(
            "initialize",
            json!({
                "protocolVersion": ACP_PROTOCOL_VERSION,
                "clientCapabilities": {
                    "fs": { "readTextFile": true, "writeTextFile": true },
                    "terminal": false,
                },
                "clientInfo": { "name": "WindAgent", "version": env!("CARGO_PKG_VERSION") },
            }),
            ctx,
            &mut sink,
            Instant::now() + PROBE_TIMEOUT,
        )
        .await
        .map_err(|error| error.0)?;
    // Capability negotiation, no strict equality (DES-G5-311): any version
    // the agent negotiated is accepted and the session proceeds on the
    // methods both sides implement.
    let negotiated = negotiate_acp_initialize(&init);
    if let Some(method_id) = negotiated.auth_method_ids.first() {
        client
            .request(
                "authenticate",
                json!({ "methodId": method_id }),
                ctx,
                &mut sink,
                Instant::now() + PROBE_TIMEOUT,
            )
            .await
            .map_err(|error| error.0)?;
    }
    let created = client
        .request(
            "session/new",
            json!({ "cwd": ctx.cwd.to_string_lossy(), "mcpServers": [] }),
            ctx,
            &mut sink,
            deadline,
        )
        .await
        .map_err(|error| error.0)?;
    let session_id = created
        .get("sessionId")
        .and_then(Value::as_str)
        .ok_or_else(|| "ACP: session/new không trả sessionId.".to_string())?
        .to_string();
    client.session_id = Some(session_id.clone());
    if ctx.cancel.is_cancelled() {
        return Err("Đã hủy.".to_string());
    }
    // Mode/model mapping (DES-G5-311): only calls the agent advertised in
    // `session/new`; an agent that rejects one keeps its own default and the
    // prompt still runs.
    let agent_key = ctx.acp.as_ref().map_or_else(String::new, |config| {
        config.id.clone().unwrap_or_else(|| config.name.clone())
    });
    let available_modes: Vec<String> = created
        .get("modes")
        .and_then(|modes| modes.get("availableModes"))
        .and_then(Value::as_array)
        .map(|modes| {
            modes
                .iter()
                .filter_map(|mode| mode.get("id").and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let current_mode = created
        .get("modes")
        .and_then(|modes| modes.get("currentModeId"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let session_mode = ctx.session.mode().unwrap_or_default();
    if let Some(mode_id) = resolve_acp_mode_id(&agent_key, session_mode, &available_modes)
        && current_mode.as_deref() != Some(mode_id.as_str())
    {
        let _ = client
            .request(
                "session/set_mode",
                json!({ "sessionId": session_id, "modeId": mode_id }),
                ctx,
                &mut sink,
                deadline,
            )
            .await;
    }
    if let Some(model) = ctx.acp_options.model.as_deref() {
        let config_options = created
            .get("configOptions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if let Some(choice) = resolve_acp_config_option(&config_options, "model", model) {
            let _ = client
                .request(
                    "session/set_config_option",
                    json!({
                        "sessionId": session_id,
                        "configId": choice.config_id,
                        "value": choice.value,
                    }),
                    ctx,
                    &mut sink,
                    deadline,
                )
                .await;
        }
    }
    let prompt = client
        .request(
            "session/prompt",
            json!({
                "sessionId": session_id,
                "prompt": [{ "type": "text", "text": ctx.task }],
            }),
            ctx,
            &mut sink,
            deadline,
        )
        .await
        .map_err(|error| error.0)?;
    let stop_reason = prompt
        .get("stopReason")
        .and_then(Value::as_str)
        .unwrap_or("end_turn")
        .to_string();
    client.activity.on_stop_reason();
    Ok(ExternalRunResult {
        exit_code: None,
        duration_ms: 0,
        cancelled: ctx.cancel.is_cancelled(),
        timed_out: false,
        final_text: sink.final_text.clone(),
        stderr_tail: String::new(),
        stop_reason: Some(stop_reason),
        acp_activity: Some(client.activity.clone()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use windagent_disk::ProfileRoot;
    use windagent_workspace::registry::WorkspaceRegistry;

    fn test_workspace() -> (tempfile::TempDir, Arc<dyn Workspace>) {
        let dir = tempfile::tempdir().expect("temp dir");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(repo.join("src")).expect("repo dir");
        std::fs::write(repo.join("a.txt"), "hello\n").expect("a.txt");
        std::fs::write(repo.join("src").join("main.rs"), "fn main() {}\n").expect("main.rs");
        let profile = ProfileRoot::new(dir.path().join("profile"));
        let registry = WorkspaceRegistry::new(profile);
        let workspace = registry.open(&repo).expect("open workspace");
        (dir, workspace)
    }

    fn tool_call(kind: &str, locations: Value) -> Value {
        json!({
            "toolCallId": "t1",
            "title": "tool",
            "kind": kind,
            "status": "pending",
            "locations": locations,
        })
    }

    #[test]
    fn negotiate_accepts_protocol_version_newer_than_one() {
        let init = json!({
            "protocolVersion": 2,
            "agentInfo": { "name": "fake", "version": "3.2.1" },
            "agentCapabilities": { "loadSession": true },
            "authMethods": [{ "id": "token-method", "name": "Token" }],
        });
        let negotiated = negotiate_acp_initialize(&init);
        assert_eq!(negotiated.protocol_version, 2);
        assert_eq!(negotiated.reported_version.as_deref(), Some("3.2.1"));
        assert_eq!(negotiated.agent_name.as_deref(), Some("fake"));
        assert_eq!(negotiated.auth_method_ids, vec!["token-method".to_string()]);
        assert!(negotiated.capabilities.contains(&"loadSession".to_string()));
    }

    #[test]
    fn negotiate_collects_nested_capabilities_and_missing_version_is_zero() {
        let init = json!({
            "agentCapabilities": {
                "promptCapabilities": { "image": true, "audio": false },
                "mcpCapabilities": { "http": true },
            },
        });
        let negotiated = negotiate_acp_initialize(&init);
        assert_eq!(negotiated.protocol_version, 0);
        assert_eq!(
            negotiated.capabilities,
            vec![
                "mcpCapabilities.http".to_string(),
                "promptCapabilities.image".to_string(),
            ]
        );
        assert!(negotiated.auth_method_ids.is_empty());
    }

    #[test]
    fn permission_selection_never_picks_allow_always() {
        let only_always = vec![json!({ "optionId": "always", "kind": "allow_always" })];
        assert_eq!(select_permission_option(&only_always, true), None);
        let reject_only = vec![json!({ "optionId": "r", "kind": "reject_once" })];
        assert_eq!(select_permission_option(&reject_only, true), None);
        assert_eq!(
            select_permission_option(&only_always, false),
            None,
            "deny must not fall back to an allow option"
        );
    }

    #[test]
    fn permission_selection_picks_allow_once_even_when_allow_always_is_first() {
        let options = vec![
            json!({ "optionId": "always", "kind": "allow_always" }),
            json!({ "optionId": "once", "kind": "allow_once" }),
        ];
        assert_eq!(
            select_permission_option(&options, true).as_deref(),
            Some("once")
        );
        let rejects = vec![
            json!({ "optionId": "ra", "kind": "reject_always" }),
            json!({ "optionId": "ro", "kind": "reject_once" }),
        ];
        assert_eq!(
            select_permission_option(&rejects, false).as_deref(),
            Some("ro")
        );
    }

    #[test]
    fn permission_classification_blocks_execute_fetch_delete_move_and_unknown_kinds() {
        let (_dir, workspace) = test_workspace();
        let inside = workspace.root().join("a.txt");
        for kind in ["execute", "fetch", "delete", "move", "think", "other", ""] {
            let call = tool_call(kind, json!([{ "path": inside.to_string_lossy() }]));
            assert_eq!(
                classify_acp_permission(&call, &*workspace),
                AcpPermissionClass::NeedsApproval,
                "kind {kind:?} must never auto-allow"
            );
        }
    }

    #[test]
    fn permission_classification_requires_resolved_in_workspace_locations() {
        let (dir, workspace) = test_workspace();
        let inside = workspace.root().join("a.txt");
        for kind in ["read", "edit", "search"] {
            let call = tool_call(kind, json!([{ "path": inside.to_string_lossy() }]));
            assert_eq!(
                classify_acp_permission(&call, &*workspace),
                AcpPermissionClass::AutoAllowable,
                "kind {kind:?} inside the workspace"
            );
        }
        // Agent self-declares `read` but the location is outside.
        let outside = dir.path().join("outside.txt");
        let call = tool_call("read", json!([{ "path": outside.to_string_lossy() }]));
        assert_eq!(
            classify_acp_permission(&call, &*workspace),
            AcpPermissionClass::NeedsApproval
        );
        // Missing or empty locations never auto-allow.
        let missing = json!({ "toolCallId": "t1", "kind": "read" });
        assert_eq!(
            classify_acp_permission(&missing, &*workspace),
            AcpPermissionClass::NeedsApproval
        );
        let empty = tool_call("read", json!([]));
        assert_eq!(
            classify_acp_permission(&empty, &*workspace),
            AcpPermissionClass::NeedsApproval
        );
        // One outside location poisons the whole request.
        let mixed = tool_call(
            "edit",
            json!([
                { "path": inside.to_string_lossy() },
                { "path": outside.to_string_lossy() },
            ]),
        );
        assert_eq!(
            classify_acp_permission(&mixed, &*workspace),
            AcpPermissionClass::NeedsApproval
        );
    }

    #[test]
    fn permission_classification_blocks_junction_escape() {
        let (dir, workspace) = test_workspace();
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&outside).expect("outside dir");
        std::fs::write(outside.join("secret.txt"), "secret").expect("outside file");
        let junction = workspace.root().join("escape-link");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let status = std::process::Command::new("cmd")
                .creation_flags(0x0800_0000)
                .args([
                    "/d",
                    "/s",
                    "/c",
                    "mklink",
                    "/J",
                    &junction.to_string_lossy(),
                    &outside.to_string_lossy(),
                ])
                .status()
                .expect("run mklink");
            assert!(status.success(), "mklink /J must succeed on Windows");
        }
        #[cfg(not(windows))]
        std::os::unix::fs::symlink(&outside, &junction).expect("symlink");
        // The agent declares `read`; the canonical target is outside.
        let through_link = junction.join("secret.txt");
        let call = tool_call("read", json!([{ "path": through_link.to_string_lossy() }]));
        assert_eq!(
            classify_acp_permission(&call, &*workspace),
            AcpPermissionClass::NeedsApproval
        );
    }

    #[test]
    fn mode_mapping_uses_per_agent_tables() {
        let available = || {
            vec![
                "build".to_string(),
                "plan".to_string(),
                "default".to_string(),
                "agent".to_string(),
                "read-only".to_string(),
            ]
        };
        assert_eq!(
            resolve_acp_mode_id("opencode", SessionMode::Normal, &available()).as_deref(),
            Some("build")
        );
        assert_eq!(
            resolve_acp_mode_id("opencode", SessionMode::Plan, &available()).as_deref(),
            Some("plan")
        );
        assert_eq!(
            resolve_acp_mode_id("claude-agent-acp", SessionMode::Normal, &available()).as_deref(),
            Some("default")
        );
        assert_eq!(
            resolve_acp_mode_id("codex-acp", SessionMode::Normal, &available()).as_deref(),
            Some("agent")
        );
        assert_eq!(
            resolve_acp_mode_id("codex-acp", SessionMode::Plan, &available()).as_deref(),
            Some("read-only")
        );
        assert_eq!(
            resolve_acp_mode_id("some-registry-agent", SessionMode::Plan, &available()).as_deref(),
            Some("plan")
        );
        assert_eq!(
            resolve_acp_mode_id("opencode", SessionMode::Normal, &[]),
            None
        );
    }

    #[test]
    fn autonomous_maps_to_the_unrestricted_agent_mode_ids() {
        let available = || {
            vec![
                "build".to_string(),
                "plan".to_string(),
                "default".to_string(),
                "agent".to_string(),
                "read-only".to_string(),
            ]
        };
        for agent in ["opencode", "claude-agent-acp", "codex-acp", "some-agent"] {
            assert_eq!(
                resolve_acp_mode_id(agent, SessionMode::Autonomous, &available()),
                resolve_acp_mode_id(agent, SessionMode::Normal, &available()),
                "{agent}: autonomous must map like normal"
            );
            assert_ne!(
                resolve_acp_mode_id(agent, SessionMode::Autonomous, &available()),
                resolve_acp_mode_id(agent, SessionMode::Plan, &available()),
                "{agent}: autonomous must not map to the read-only plan ids"
            );
        }
    }

    #[test]
    fn config_option_resolution_checks_advertised_values() {
        let options = vec![json!({
            "id": "model",
            "name": "Model",
            "type": "enum",
            "options": [
                { "value": "fake-model-1", "name": "Fake 1" },
                { "value": "fake-model-2", "name": "Fake 2" },
            ],
            "currentValue": "fake-model-2",
        })];
        let choice = resolve_acp_config_option(&options, "model", "fake-model-1")
            .expect("advertised value resolves");
        assert_eq!(choice.config_id, "model");
        assert_eq!(choice.value, "fake-model-1");
        assert!(
            resolve_acp_config_option(&options, "model", "not-a-model").is_none(),
            "unadvertised values keep the agent model"
        );
        assert!(resolve_acp_config_option(&options, "temperature", "1").is_none());
        let free_form = vec![json!({ "id": "model", "name": "Model", "type": "string" })];
        assert!(resolve_acp_config_option(&free_form, "model", "anything").is_some());
    }
    #[test]
    fn permission_mapping_follows_approval_scope_table() {
        let (dir, workspace) = test_workspace();
        let inside = workspace.root().join("tmp.txt");
        let outside = dir.path().join("outside.txt");
        let call = |kind: &str, title: &str, locations: Value, raw: Value| {
            json!({
                "toolCallId": "t1",
                "title": title,
                "kind": kind,
                "status": "pending",
                "locations": locations,
                "rawInput": raw,
            })
        };
        // delete single location inside -> DeleteFile + Delete (coordinator scope).
        let ask = map_acp_permission(
            &windagent_policy::BuiltinPolicy,
            &call(
                "delete",
                "Delete temp",
                json!([{ "path": inside.to_string_lossy() }]),
                json!({ "path": inside.to_string_lossy() }),
            ),
            &*workspace,
            "acp:opencode",
        );
        assert!(matches!(
            ask.action,
            windagent_policy::Action::DeleteFile { .. }
        ));
        assert_eq!(ask.category, PermissionCategory::Delete);
        assert!(ask.hard_deny.is_none());
        // Identity ignores the volatile toolCallId (retry gets a new one).
        let mut retry = call(
            "delete",
            "Delete temp",
            json!([{ "path": inside.to_string_lossy() }]),
            json!({ "path": inside.to_string_lossy() }),
        );
        retry["toolCallId"] = json!("t2");
        let ask_retry = map_acp_permission(
            &windagent_policy::BuiltinPolicy,
            &retry,
            &*workspace,
            "acp:opencode",
        );
        assert_eq!(ask.identity, ask_retry.identity);
        // delete outside the worktree -> DeleteFile (scope human-only).
        let ask = map_acp_permission(
            &windagent_policy::BuiltinPolicy,
            &call(
                "delete",
                "Delete outside",
                json!([{ "path": outside.to_string_lossy() }]),
                json!({}),
            ),
            &*workspace,
            "acp:opencode",
        );
        assert!(matches!(
            ask.action,
            windagent_policy::Action::DeleteFile { .. }
        ));
        assert!(ask.hard_deny.is_none());
        // .git internals are hard-denied (relative or absolute, even when
        // the path does not exist in the worktree).
        for path in [
            ".git/config".to_string(),
            workspace
                .root()
                .join(".git")
                .join("config")
                .to_string_lossy()
                .into_owned(),
        ] {
            let ask = map_acp_permission(
                &windagent_policy::BuiltinPolicy,
                &call(
                    "delete",
                    "Delete git config",
                    json!([{ "path": path }]),
                    json!({}),
                ),
                &*workspace,
                "acp:opencode",
            );
            assert!(ask.hard_deny.is_some(), "{path}");
        }
        // read outside -> ReadFile + OutsideWorkspace (human-only).
        let ask = map_acp_permission(
            &windagent_policy::BuiltinPolicy,
            &call(
                "read",
                "Read outside",
                json!([{ "path": outside.to_string_lossy() }]),
                json!({}),
            ),
            &*workspace,
            "acp:opencode",
        );
        assert!(matches!(
            ask.action,
            windagent_policy::Action::ReadFile { .. }
        ));
        assert_eq!(ask.category, PermissionCategory::OutsideWorkspace);
        assert!(ask.hard_deny.is_none());
        // edit outside the workspace -> hard deny (write outside).
        let ask = map_acp_permission(
            &windagent_policy::BuiltinPolicy,
            &call(
                "edit",
                "Edit outside",
                json!([{ "path": outside.to_string_lossy() }]),
                json!({}),
            ),
            &*workspace,
            "acp:opencode",
        );
        assert!(ask.hard_deny.is_some());
        // execute -> Other + ExternalAgent, never auto-allowed; rawInput is
        // shown in details but does not change the category.
        let ask = map_acp_permission(
            &windagent_policy::BuiltinPolicy,
            &call(
                "execute",
                "Run tests",
                json!([]),
                json!({ "command": "cargo test" }),
            ),
            &*workspace,
            "acp:opencode",
        );
        assert!(matches!(ask.action, windagent_policy::Action::Other));
        assert_eq!(ask.category, PermissionCategory::ExternalAgent);
        assert!(ask.hard_deny.is_none());
        assert!(
            ask.details
                .iter()
                .any(|detail| detail.contains("cargo test")),
            "{:?}",
            ask.details
        );
        // Multi-location delete -> Other + ExternalAgent (human-only).
        let ask = map_acp_permission(
            &windagent_policy::BuiltinPolicy,
            &call(
                "delete",
                "Delete two",
                json!([
                    { "path": inside.to_string_lossy() },
                    { "path": inside.to_string_lossy() },
                ]),
                json!({}),
            ),
            &*workspace,
            "acp:opencode",
        );
        assert!(matches!(ask.action, windagent_policy::Action::Other));
        assert_eq!(ask.category, PermissionCategory::ExternalAgent);
        // move/fetch/switch_mode/think/other/empty -> ExternalAgent.
        for kind in ["move", "fetch", "switch_mode", "think", "other", ""] {
            let ask = map_acp_permission(
                &windagent_policy::BuiltinPolicy,
                &call(kind, "t", json!([]), json!({})),
                &*workspace,
                "acp:opencode",
            );
            assert_eq!(ask.category, PermissionCategory::ExternalAgent, "{kind}");
            assert!(ask.hard_deny.is_none(), "{kind}");
        }
    }

    #[test]
    fn mcp_server_entry_serializes_acp_stdio_shape() {
        let server = crate::AcpMcpServer {
            name: "windagent-orch".to_string(),
            command: std::path::PathBuf::from(r"C:\host.exe"),
            args: vec!["--mcp-orch".to_string()],
            env: vec![(
                "WINDAGENT_ORCH_URL".to_string(),
                "http://127.0.0.1:1".to_string(),
            )],
        };
        let value = server.to_acp_json();
        assert_eq!(value["name"], "windagent-orch");
        assert_eq!(value["command"], r"C:\host.exe");
        assert_eq!(value["args"][0], "--mcp-orch");
        assert_eq!(value["env"][0]["name"], "WINDAGENT_ORCH_URL");
        assert_eq!(value["env"][0]["value"], "http://127.0.0.1:1");
    }
}
