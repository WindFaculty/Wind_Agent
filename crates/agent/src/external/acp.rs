//! ACP client over stdio (ADR-G3-001): initialize, session/new, session/prompt,
//! handle session/update, answer session/request_permission through the
//! permission broker and serve fs/read_text_file / fs/write_text_file through
//! the Workspace Engine.

use std::io::{BufRead, BufReader, Write};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use windagent_platform::job::{Job, JobLimits};
use windagent_protocol::v3::{PermissionCategory, ToolCallId, ToolKind};

use super::{
    ACP_PROTOCOL_VERSION, EXTERNAL_TIMEOUT, ExternalContext, ExternalError, ExternalRunResult,
    ItemSink, PROBE_TIMEOUT, acp_command, acp_spawn, kind_of, status_of,
};
use crate::session::ApproveOutcome;
use crate::tools::FileActionKind;

struct Client {
    job: Job,
    child: windagent_platform::job::ChildPipes,
    stdin: std::fs::File,
    messages: mpsc::Receiver<String>,
    stderr: Arc<Mutex<String>>,
    next_id: u64,
    session_id: Option<String>,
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
                let decision = self.ask_permission(&params, ctx).await?;
                let options = params
                    .get("options")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let result = match decision {
                    Some(allow) => {
                        let option = options.iter().find(|option| {
                            let kind = option.get("kind").and_then(Value::as_str).unwrap_or("");
                            if allow {
                                matches!(kind, "allow_once" | "allow_always")
                            } else {
                                matches!(kind, "reject_once" | "reject_always")
                            }
                        });
                        match option.and_then(|option| option.get("optionId")) {
                            Some(option_id) => json!({
                                "outcome": { "outcome": "selected", "optionId": option_id }
                            }),
                            None => json!({ "outcome": { "outcome": "cancelled" } }),
                        }
                    }
                    None => json!({ "outcome": { "outcome": "cancelled" } }),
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
                if let Some(text) = content_text(update.get("content")) {
                    sink.reasoning(&text).await?;
                }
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
            }
            _ => {}
        }
        Ok(())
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
                "spawn_agent",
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
            crate::permission::WaitOutcome::Allow => Some(true),
            crate::permission::WaitOutcome::Deny => Some(false),
            crate::permission::WaitOutcome::Cancelled => None,
        })
    }

    async fn read_text(&mut self, params: &Value, ctx: &ExternalContext) -> Result<String, String> {
        let path = params
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| "ACP fs/read_text_file thiếu path.".to_string())?;
        let action = crate::tools::file_action(&ctx.workspace, path, FileActionKind::Read)?;
        if !self.approve(&action, params, ctx).await? {
            return Err("Người dùng từ chối đọc tệp.".to_string());
        }
        let resolved = windagent_workspace::paths::resolve(&ctx.workspace, path, None)
            .map_err(|error| error.to_string())?;
        let read = windagent_workspace::read::read_text(&ctx.workspace, &resolved)
            .map_err(|error| error.to_string())?;
        let windagent_workspace::read::ReadResult::Text(text) = read else {
            return Err("Tệp nhị phân không đọc được qua ACP.".to_string());
        };
        let lines: Vec<&str> = text.text.split('\n').collect();
        let start = params.get("line").and_then(Value::as_u64).unwrap_or(0) as usize;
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
        use windagent_workspace::changeset::{ChangeSetDraft, ChangeSetMeta, Edit};
        let path = params
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| "ACP fs/write_text_file thiếu path.".to_string())?;
        let content = params
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let action = crate::tools::file_action(&ctx.workspace, path, FileActionKind::Write)?;
        if !self.approve(&action, params, ctx).await? {
            return Err("Người dùng từ chối ghi tệp.".to_string());
        }
        let resolved = windagent_workspace::paths::resolve(&ctx.workspace, path, None)
            .map_err(|error| error.to_string())?;
        let draft = ChangeSetDraft::new(Arc::clone(&ctx.workspace)).meta(ChangeSetMeta {
            source: windagent_protocol::v3::ChangeSource::ExternalAgent,
            session_id: Some(ctx.session.id().clone()),
            turn_id: Some(ctx.turn_id.clone()),
            tool_call_id: None,
        });
        let draft = if resolved.absolute.exists() {
            let read = windagent_workspace::read::read_text(&ctx.workspace, &resolved)
                .map_err(|error| error.to_string())?;
            let version = match read {
                windagent_workspace::read::ReadResult::Text(text) => text.version,
                windagent_workspace::read::ReadResult::Binary(binary) => binary.version,
            };
            draft.update(path, &version, Edit::Text(content))
        } else {
            draft.create(path, content)
        }
        .map_err(|error| error.to_string())?;
        let changeset = draft.build().map_err(|error| error.to_string())?;
        ctx.workspace
            .commit(changeset.clone())
            .await
            .map_err(|error| error.to_string())?;
        ctx.session
            .record_changeset(&changeset)
            .await
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    async fn approve(
        &mut self,
        action: &windagent_policy::Action,
        params: &Value,
        ctx: &ExternalContext,
    ) -> Result<bool, String> {
        let outcome = ctx
            .session
            .approve_action(
                "spawn_agent",
                params,
                &ToolCallId::from("acp-fs"),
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
    let spec = acp_command(config, &ctx.cwd).map_err(|error| error.0)?;
    let job = Job::create(JobLimits {
        kill_on_close: true,
        active_process_limit: Some(64),
        job_memory_limit_bytes: Some(4 * 1024 * 1024 * 1024),
        ui_restrictions: true,
    })
    .map_err(|error| error.to_string())?;
    let mut child = acp_spawn(&spec, &job).map_err(|error| error.0)?;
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
                    let (cut, _) = crate::tools::truncate_bytes(&tail, super::STDERR_TAIL_BYTES);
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
    let protocol = init
        .get("protocolVersion")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if protocol != ACP_PROTOCOL_VERSION {
        return Err(format!(
            "ACP protocol version {protocol} chưa được hỗ trợ (hỗ trợ: {ACP_PROTOCOL_VERSION})."
        ));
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
    let _stop_reason = prompt
        .get("stopReason")
        .and_then(Value::as_str)
        .unwrap_or("end_turn")
        .to_string();
    Ok(ExternalRunResult {
        exit_code: None,
        duration_ms: 0,
        cancelled: ctx.cancel.is_cancelled(),
        timed_out: false,
        final_text: sink.final_text.clone(),
        stderr_tail: String::new(),
    })
}
