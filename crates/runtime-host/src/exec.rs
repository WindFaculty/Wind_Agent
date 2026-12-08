use crate::{
    memory::{SessionStore, utc_timestamp_now},
    model::{ModelGateway, ModelRequest},
    tool::{ApprovalManager, ToolExecutor, ToolInvocation},
    win32::CancellationToken,
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::Notify;
use uuid::Uuid;
use windagent_protocol::{
    CancelAck, CancelState, CancelTaskRequest, ErrorCode, RuntimeEvent, StartTaskRequest,
    TaskHandle, TaskSnapshot, TaskState,
};

pub type EventEmitter = Arc<dyn Fn(RuntimeEvent) + Send + Sync>;

struct ActiveTask {
    cancel: CancellationToken,
    done: Arc<Notify>,
}

pub struct ExecutionEngine {
    store: Arc<SessionStore>,
    model: Arc<ModelGateway>,
    tools: Arc<ToolExecutor>,
    approvals: Arc<ApprovalManager>,
    active: Mutex<HashMap<String, ActiveTask>>,
    cancel_grace: Duration,
}

impl ExecutionEngine {
    pub fn new(
        store: Arc<SessionStore>,
        model: Arc<ModelGateway>,
        tools: Arc<ToolExecutor>,
        approvals: Arc<ApprovalManager>,
    ) -> Self {
        Self {
            store,
            model,
            tools,
            approvals,
            active: Mutex::new(HashMap::new()),
            cancel_grace: Duration::from_secs(2),
        }
    }

    pub fn store(&self) -> &Arc<SessionStore> {
        &self.store
    }

    pub fn approvals(&self) -> &Arc<ApprovalManager> {
        &self.approvals
    }

    pub fn start_task(
        self: &Arc<Self>,
        req: StartTaskRequest,
        emit: EventEmitter,
    ) -> Result<TaskHandle, ErrorCode> {
        req.validate()?;
        let (snapshot, created) = self.store.create_or_get_task(
            &req.session_id,
            &req.workspace_id,
            &req.client_request_id,
            &req.goal_prompt,
        )?;
        let handle = TaskHandle {
            task_id: snapshot.task_id.clone(),
            session_id: snapshot.session_id.clone(),
            state: snapshot.state,
        };
        if !created {
            return Ok(handle);
        }

        emit(RuntimeEvent::TaskStateChanged {
            event_id: Uuid::new_v4().to_string(),
            schema_version: 1,
            task_id: snapshot.task_id.clone(),
            session_id: snapshot.session_id.clone(),
            seq_no: snapshot.seq_no,
            prev_state: TaskState::Queued,
            next_state: TaskState::Queued,
            error_code: None,
            timestamp_utc: snapshot.updated_utc.clone(),
        });

        let cancel = CancellationToken::new();
        let done = Arc::new(Notify::new());
        {
            let mut guard = self
                .active
                .lock()
                .map_err(|_| ErrorCode::BridgeUnavailable)?;
            guard.insert(
                snapshot.task_id.clone(),
                ActiveTask {
                    cancel: cancel.clone(),
                    done: Arc::clone(&done),
                },
            );
        }

        let engine = Arc::clone(self);
        let task_id = snapshot.task_id;
        let workspace_id = req.workspace_id;
        let prompt = req.goal_prompt;
        tokio::spawn(async move {
            engine
                .run_task(task_id, workspace_id, prompt, cancel, done, emit)
                .await;
        });

        Ok(handle)
    }

    async fn run_task(
        self: Arc<Self>,
        task_id: String,
        workspace_id: String,
        prompt: String,
        cancel: CancellationToken,
        done: Arc<Notify>,
        emit: EventEmitter,
    ) {
        #[cfg(feature = "g2-test-directives")]
        if let Some(hold_ms) = parse_queued_hold_ms(&prompt) {
            tokio::select! {
                () = cancel.cancelled() => {
                    self.finalize_cancelled(&task_id, None, &emit);
                    self.finish_active(&task_id, &done);
                    return;
                }
                () = tokio::time::sleep(Duration::from_millis(hold_ms)) => {}
            }
        }

        if cancel.is_cancelled() {
            self.finalize_cancelled(&task_id, None, &emit);
            self.finish_active(&task_id, &done);
            return;
        }

        match self
            .store
            .transition_task(&task_id, TaskState::Running, None)
        {
            Ok(evt) => emit(evt),
            Err(_) => {
                if cancel.is_cancelled() {
                    self.finalize_cancelled(&task_id, None, &emit);
                }
                self.finish_active(&task_id, &done);
                return;
            }
        }

        let start_cleanup: Option<Instant>;
        // GAP-05: prompt directives exist only for the crate's own G2 tests and
        // are compiled out of every production (release) build.
        #[cfg(feature = "g2-test-directives")]
        let directive = parse_tool_directive(&prompt);
        #[cfg(not(feature = "g2-test-directives"))]
        let directive: Option<ToolInvocation> = None;
        let outcome = if let Some(invocation) = directive {
            let emit_clone = Arc::clone(&emit);
            let store_clone = Arc::clone(&self.store);
            let tool_res = self
                .tools
                .execute(
                    &task_id,
                    &workspace_id,
                    invocation,
                    cancel.clone(),
                    move |evt| {
                        store_clone.record_event(&evt);
                        emit_clone(evt);
                    },
                )
                .await;
            match tool_res {
                Ok(output) => {
                    let _ = self.store.append_output(&task_id, &output.content);
                    emit(RuntimeEvent::ModelStreamChunk {
                        task_id: task_id.clone(),
                        turn_id: format!("turn-{}", Uuid::new_v4()),
                        chunk_index: 0,
                        delta_text: output.content,
                        usage: None,
                        is_final: true,
                    });
                    Ok(())
                }
                Err(code) => Err(code),
            }
        } else {
            let req = ModelRequest {
                task_id: task_id.clone(),
                turn_id: format!("turn-{}", Uuid::new_v4()),
                provider: "local".to_string(),
                prompt,
            };
            let emit_clone = Arc::clone(&emit);
            let store_clone = Arc::clone(&self.store);
            let tid = task_id.clone();
            self.model
                .execute_prompt(&req, cancel.clone(), move |evt| {
                    if let RuntimeEvent::ModelStreamChunk { ref delta_text, .. } = evt
                        && !delta_text.is_empty()
                    {
                        let _ = store_clone.append_output(&tid, delta_text);
                    }
                    store_clone.record_event(&evt);
                    emit_clone(evt);
                })
                .await
                .map(|_| ())
        };

        if cancel.is_cancelled() {
            start_cleanup = Some(Instant::now());
            let cleanup_failed = matches!(outcome, Err(ErrorCode::CleanupTimeout));
            if cleanup_failed {
                self.finalize_failed_cleanup(&task_id, start_cleanup, &emit);
            } else {
                self.finalize_cancelled(&task_id, start_cleanup, &emit);
            }
            self.finish_active(&task_id, &done);
            return;
        }

        match outcome {
            Ok(()) => {
                if let Ok(evt) = self
                    .store
                    .transition_task(&task_id, TaskState::Completed, None)
                {
                    emit(evt);
                }
            }
            Err(code) => {
                if let Ok(evt) = self
                    .store
                    .transition_task(&task_id, TaskState::Failed, Some(code))
                {
                    emit(evt);
                }
            }
        }

        self.finish_active(&task_id, &done);
    }

    fn finalize_cancelled(&self, task_id: &str, started_at: Option<Instant>, emit: &EventEmitter) {
        let cleanup_ms = started_at
            .map(|t| t.elapsed().as_millis() as u64)
            .unwrap_or(0);
        if let Ok(evt) = self
            .store
            .transition_task(task_id, TaskState::CancelAcknowledged, None)
        {
            emit(evt);
            let ack = RuntimeEvent::TaskCancelAcknowledged {
                event_id: Uuid::new_v4().to_string(),
                task_id: task_id.to_string(),
                cancel_state: CancelState::CancelAcknowledged,
                cleanup_ms,
            };
            self.store.record_event(&ack);
            emit(ack);
        }
        if let Ok(evt) = self
            .store
            .transition_task(task_id, TaskState::Cancelled, None)
        {
            emit(evt);
            let done_evt = RuntimeEvent::TaskCancelAcknowledged {
                event_id: Uuid::new_v4().to_string(),
                task_id: task_id.to_string(),
                cancel_state: CancelState::Cancelled,
                cleanup_ms,
            };
            self.store.record_event(&done_evt);
            emit(done_evt);
        }
    }

    fn finalize_failed_cleanup(
        &self,
        task_id: &str,
        started_at: Option<Instant>,
        emit: &EventEmitter,
    ) {
        let cleanup_ms = started_at
            .map(|t| t.elapsed().as_millis() as u64)
            .unwrap_or(0);
        if let Ok(evt) = self
            .store
            .transition_task(task_id, TaskState::CancelAcknowledged, None)
        {
            emit(evt);
        }
        if let Ok(evt) = self.store.transition_task(
            task_id,
            TaskState::FailedCleanup,
            Some(ErrorCode::CleanupTimeout),
        ) {
            emit(evt);
            let fail_evt = RuntimeEvent::TaskCancelAcknowledged {
                event_id: Uuid::new_v4().to_string(),
                task_id: task_id.to_string(),
                cancel_state: CancelState::FailedCleanup,
                cleanup_ms,
            };
            self.store.record_event(&fail_evt);
            emit(fail_evt);
        }
    }

    fn finish_active(&self, task_id: &str, done: &Notify) {
        if let Ok(mut guard) = self.active.lock() {
            guard.remove(task_id);
        }
        done.notify_waiters();
    }

    pub async fn cancel_task(
        &self,
        req: CancelTaskRequest,
        emit: EventEmitter,
    ) -> Result<CancelAck, ErrorCode> {
        let snapshot = self.store.get_snapshot(&req.task_id)?;
        if snapshot.state.is_terminal() {
            return Ok(CancelAck {
                task_id: req.task_id,
                state: snapshot.state,
                idempotent: true,
            });
        }

        let active_entry = {
            let guard = self
                .active
                .lock()
                .map_err(|_| ErrorCode::BridgeUnavailable)?;
            guard
                .get(&req.task_id)
                .map(|entry| (entry.cancel.clone(), Arc::clone(&entry.done)))
        };

        let mut idempotent = false;
        if matches!(snapshot.state, TaskState::Queued | TaskState::Running) {
            match self
                .store
                .transition_task(&req.task_id, TaskState::CancelRequested, None)
            {
                Ok(evt) => {
                    emit(evt);
                    let cancel_evt = RuntimeEvent::TaskCancelAcknowledged {
                        event_id: Uuid::new_v4().to_string(),
                        task_id: req.task_id.clone(),
                        cancel_state: CancelState::CancelRequested,
                        cleanup_ms: 0,
                    };
                    self.store.record_event(&cancel_evt);
                    emit(cancel_evt);
                }
                Err(_) => {
                    idempotent = true;
                }
            }
        } else {
            idempotent = true;
        }

        if let Some((cancel, done)) = active_entry {
            let notified = done.notified();
            cancel.cancel();
            let _ = tokio::time::timeout(self.cancel_grace, notified).await;
        }

        let latest = self.store.get_snapshot(&req.task_id)?;
        Ok(CancelAck {
            task_id: latest.task_id,
            state: latest.state,
            idempotent,
        })
    }

    pub fn get_task_snapshot(&self, task_id: &str) -> Result<TaskSnapshot, ErrorCode> {
        self.store.get_snapshot(task_id)
    }

    pub fn list_tasks(&self) -> Result<Vec<TaskSnapshot>, ErrorCode> {
        self.store.list_snapshots()
    }

    pub async fn shutdown_all(&self, grace: Duration) {
        let entries: Vec<(String, CancellationToken, Arc<Notify>)> = {
            let Ok(guard) = self.active.lock() else {
                return;
            };
            guard
                .iter()
                .map(|(id, entry)| (id.clone(), entry.cancel.clone(), Arc::clone(&entry.done)))
                .collect()
        };

        for (task_id, cancel, _) in &entries {
            let _ = self
                .store
                .transition_task(task_id, TaskState::CancelRequested, None);
            cancel.cancel();
        }

        let deadline = Instant::now() + grace;
        for (_, _, done) in entries {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let _ = tokio::time::timeout(remaining, done.notified()).await;
        }
        let _ = utc_timestamp_now();
    }
}

#[cfg(feature = "g2-test-directives")]
fn parse_queued_hold_ms(prompt: &str) -> Option<u64> {
    let idx = prompt.find("[simulate:queued:")?;
    let rest = &prompt[idx + "[simulate:queued:".len()..];
    let end = rest.find(']')?;
    let ms = rest[..end].trim().parse::<u64>().ok()?;
    Some(ms.clamp(10, 10_000))
}

#[cfg(feature = "g2-test-directives")]
fn parse_tool_directive(prompt: &str) -> Option<ToolInvocation> {
    let trimmed = prompt.trim();
    if let Some(rest) = trimmed
        .strip_prefix("[tool:read ")
        .and_then(|s| s.strip_suffix(']'))
    {
        return Some(ToolInvocation::FsRead {
            rel_path: rest.trim().to_string(),
        });
    }
    if let Some(rest) = trimmed
        .strip_prefix("[tool:write ")
        .and_then(|s| s.strip_suffix(']'))
    {
        let (path, content) = rest.split_once('|').unwrap_or((rest, ""));
        return Some(ToolInvocation::FsWrite {
            rel_path: path.trim().to_string(),
            content: content.to_string(),
        });
    }
    if let Some(rest) = trimmed
        .strip_prefix("[tool:process ")
        .and_then(|s| s.strip_suffix(']'))
    {
        let mut parts = rest.split('|');
        let program = parts.next().unwrap_or("").trim().to_string();
        let args = parts
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect();
        return Some(ToolInvocation::ProcessRun { program, args });
    }
    if let Some(rest) = trimmed
        .strip_prefix("[tool:custom ")
        .and_then(|s| s.strip_suffix(']'))
    {
        return Some(ToolInvocation::Custom {
            tool_id: rest.trim().to_string(),
        });
    }
    None
}
