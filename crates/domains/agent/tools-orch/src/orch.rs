//! Coordinator tools for `SessionMode::Orchestrate` (DOC-AUTO-005 ·
//! DES-ORCH-010/011, TASK-ORCH-007).
//!
//! The tools only validate their JSON parameters and delegate to the host's
//! [`OrchestrationService`]; the host owns the Run/Task/Dispatch/Gate store.
//! They are visible and executable only in an Orchestrate session with a
//! bound service, and bad parameters are rejected here before reaching the
//! host (U07).

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde::Serialize;
use serde_json::Value;
use windagent_policy_api::Action;
use windagent_session_api::{SessionMode, ToolKind};

use windagent_agent_api::orchestration::{
    OrchCaller, OrchGateAction, OrchGateParams, OrchPlanParams, OrchReplyParams, OrchRetryParams,
    OrchStartParams, OrchStatusParams, OrchStopParams, OrchestrationService,
};
use windagent_agent_api::tool::{
    DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, params_schema,
};

const MAX_AGENT_NAME_CHARS: usize = 200;

fn invalid(message: impl Into<String>) -> String {
    format!("invalid_params: {}", message.into())
}

fn parse_params<T: serde::de::DeserializeOwned>(args: Value) -> Result<T, String> {
    serde_json::from_value(args).map_err(|error| invalid(format!("tham số không hợp lệ: {error}")))
}

fn json_text<T: Serialize>(value: &T) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".to_string())
}

fn require_text(value: &str, field: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        return Err(invalid(format!("{field} không được rỗng")));
    }
    Ok(())
}

fn require_prefix(value: &str, prefix: &str, field: &str) -> Result<(), String> {
    if value.trim().is_empty() || !value.starts_with(prefix) {
        return Err(invalid(format!("{field} phải bắt đầu bằng `{prefix}`")));
    }
    Ok(())
}

fn validate_run_id(run_id: Option<&str>) -> Result<(), String> {
    if let Some(run_id) = run_id {
        require_prefix(run_id, "run_", "run_id")?;
    }
    Ok(())
}

fn validate_plan(params: &OrchPlanParams) -> Result<(), String> {
    validate_run_id(params.run_id.as_deref())?;
    if let Some(objective) = &params.objective {
        require_text(objective, "objective")?;
    }
    if params.tasks.is_empty() {
        return Err(invalid("tasks không được rỗng"));
    }
    let mut keys = std::collections::HashSet::new();
    for task in &params.tasks {
        if task.key.is_empty()
            || !task
                .key
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        {
            return Err(invalid(format!("key task không hợp lệ: {:?}", task.key)));
        }
        if !keys.insert(task.key.as_str()) {
            return Err(invalid(format!("key task bị trùng: {}", task.key)));
        }
        require_text(&task.title, "title")?;
        require_text(&task.spec, "spec")?;
        for dep in &task.deps {
            require_text(dep, "deps")?;
        }
        if let Some(parent) = &task.parent_key {
            require_text(parent, "parent_key")?;
        }
    }
    Ok(())
}

fn validate_agent(agent: &str) -> Result<(), String> {
    let trimmed = agent.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_AGENT_NAME_CHARS {
        return Err(invalid("agent không hợp lệ"));
    }
    if trimmed == "internal" || trimmed == "codex" || trimmed == "claude_code" {
        return Ok(());
    }
    if let Some(name) = trimmed.strip_prefix("acp:")
        && !name.trim().is_empty()
    {
        return Ok(());
    }
    Err(invalid(format!(
        "agent không hỗ trợ: {trimmed}; dùng internal, codex, claude_code hoặc acp:<name>"
    )))
}

fn validate_model_ref(model_ref: Option<&str>) -> Result<(), String> {
    if let Some(reference) = model_ref {
        let Some((provider, model)) = reference.split_once('/') else {
            return Err(invalid("model_ref phải có dạng provider/model"));
        };
        if provider.trim().is_empty()
            || model.trim().is_empty()
            || reference.contains(char::is_whitespace)
        {
            return Err(invalid("model_ref phải có dạng provider/model"));
        }
    }
    Ok(())
}

fn validate_start(params: &OrchStartParams) -> Result<(), String> {
    require_prefix(&params.task_id, "task_", "task_id")?;
    validate_agent(&params.agent)?;
    validate_model_ref(params.model_ref.as_deref())?;
    if let Some(effort) = &params.effort {
        require_text(effort, "effort")?;
    }
    if let Some(worktree_id) = &params.worktree_id {
        require_text(worktree_id, "worktree_id")?;
    }
    Ok(())
}

fn validate_status(params: &OrchStatusParams) -> Result<(), String> {
    validate_run_id(params.run_id.as_deref())
}

fn validate_reply(params: &OrchReplyParams) -> Result<(), String> {
    require_prefix(&params.message_id, "msg_", "message_id")?;
    require_text(&params.body, "body")
}

fn validate_gate(params: &OrchGateParams) -> Result<(), String> {
    match params.action {
        OrchGateAction::Open => {
            let task_id = params
                .task_id
                .as_deref()
                .ok_or_else(|| invalid("action=open cần task_id"))?;
            require_prefix(task_id, "task_", "task_id")?;
            let question = params
                .question
                .as_deref()
                .ok_or_else(|| invalid("action=open cần question"))?;
            require_text(question, "question")?;
            if let Some(options) = &params.options {
                if options.is_empty() {
                    return Err(invalid("options không được rỗng khi có mặt"));
                }
                for option in options {
                    require_text(option, "options")?;
                }
            }
            if params.gate_id.is_some() || params.resolution.is_some() {
                return Err(invalid("action=open không nhận gate_id/resolution"));
            }
            Ok(())
        }
        OrchGateAction::Resolve => {
            let gate_id = params
                .gate_id
                .as_deref()
                .ok_or_else(|| invalid("action=resolve cần gate_id"))?;
            require_prefix(gate_id, "gate_", "gate_id")?;
            let resolution = params
                .resolution
                .as_deref()
                .ok_or_else(|| invalid("action=resolve cần resolution"))?;
            require_text(resolution, "resolution")?;
            if params.task_id.is_some() || params.question.is_some() || params.options.is_some() {
                return Err(invalid(
                    "action=resolve không nhận task_id/question/options",
                ));
            }
            Ok(())
        }
    }
}

fn validate_stop(params: &OrchStopParams) -> Result<(), String> {
    require_prefix(&params.dispatch_id, "disp_", "dispatch_id")
}

fn validate_retry(params: &OrchRetryParams) -> Result<(), String> {
    require_prefix(&params.dispatch_id, "disp_", "dispatch_id")
}

fn bound_service(
    ctx: &ToolContext,
    allow_worker: bool,
) -> Result<Arc<dyn OrchestrationService>, String> {
    if allow_worker && let Ok(Some(worker)) = ctx.session.worker_context() {
        if !worker.can_start_helpers() {
            return Err(
                "invalid_params: worker đã ở độ sâu tối đa nên không thể mở thêm worker phụ."
                    .to_string(),
            );
        }
        return match ctx.session.orchestration_service() {
            Ok(Some(service)) => Ok(service),
            Ok(None) => Err("Công cụ orch_start chưa khả dụng trong phiên worker này.".to_string()),
            Err(error) => Err(format!("internal: {error}")),
        };
    }
    let mode = ctx
        .session
        .mode()
        .map_err(|error| format!("internal: {error}"))?;
    if mode != SessionMode::Orchestrate {
        return Err("Chỉ phiên ở chế độ Điều phối mới dùng được công cụ orch_*.".to_string());
    }
    match ctx.session.orchestration_service() {
        Ok(Some(service)) => Ok(service),
        Ok(None) => Err(
            "Công cụ orch_* chưa khả dụng trong phiên này (orchestration chưa bật).".to_string(),
        ),
        Err(error) => Err(format!("internal: {error}")),
    }
}

fn caller(ctx: &ToolContext) -> OrchCaller {
    OrchCaller {
        session_id: ctx.session.id().clone(),
        tool_call_id: ctx.tool_call_id.clone(),
    }
}

macro_rules! orch_tool {
    ($tool:ident, $name:literal, $description:literal, $params:ty, $validate:ident, $method:ident) => {
        pub struct $tool;

        impl Tool for $tool {
            fn manifest(&self) -> &ToolManifest {
                static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
                MANIFEST.get_or_init(|| ToolManifest {
                    name: $name.to_string(),
                    description: $description.to_string(),
                    parameters: params_schema::<$params>(),
                    kind: ToolKind::Other,
                    default_policy: DefaultPolicy::Auto,
                })
            }

            fn actions(&self, args: &Value, _ctx: &ToolContext) -> Result<Vec<Action>, String> {
                let params: $params = parse_params(args.clone())?;
                $validate(&params)?;
                Ok(vec![Action::Other])
            }

            fn execute<'a>(
                &'a self,
                ctx: &'a ToolContext,
                args: Value,
            ) -> BoxFuture<'a, ToolOutcome> {
                Box::pin(async move {
                    let params: $params = match parse_params(args) {
                        Ok(params) => params,
                        Err(error) => return ToolOutcome::error(error),
                    };
                    if let Err(error) = $validate(&params) {
                        return ToolOutcome::error(error);
                    }
                    let service = match bound_service(ctx, $name == "orch_start") {
                        Ok(service) => service,
                        Err(error) => return ToolOutcome::error(error),
                    };
                    match service.$method(caller(ctx), params).await {
                        Ok(outcome) => ToolOutcome::ok(json_text(&outcome)),
                        Err(error) => ToolOutcome::error(error),
                    }
                })
            }
        }
    };
}

orch_tool!(
    OrchPlan,
    "orch_plan",
    "Create the session's Run (first call, requires `objective`) or add a batch of tasks to the current Run. Each task has a unique lowercase `key`, `title`, `spec`, optional `deps` (batch keys or existing task ids) and optional `parent_key` (grouping only). The DAG is validated (unknown deps and cycles reject the whole batch); tasks without unmet dependencies start `ready`, the rest `pending`. Returns `run_id`, `created_run` and the created tasks with ids, keys, states and resolved dependency ids.",
    OrchPlanParams,
    validate_plan,
    plan
);

/// `orch_start`: external agents (`codex`, `claude_code`, `acp:<name>`) go
/// through the coordinator session's existing ExternalAgent policy (same as
/// `spawn_agent`: first use per session asks the user / auto-mode judge);
/// `internal` stays `Action::Other`.
pub struct OrchStart;

impl Tool for OrchStart {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "orch_start".to_string(),
            description: "Start a `ready` task by creating a pending dispatch for one worker. `agent` is `internal`, `codex`, `claude_code` or `acp:<name>`; external agents run through an ACP session in a worktree (isolation must be `worktree`, the agent must be configured and probed, and the first external use per session asks the user). `model_ref` is optional `provider/model` (for external agents the model id is passed to the agent's model option when advertised); `isolation` is `shared` or `worktree`. `kind` (`code`, `web`, `docs`, `desktop`, `media`; internal only) gives the worker a narrower tool set and output budget for that job. Returns immediately with the dispatch id; the worker runs asynchronously and reports back by mail. The task moves `ready` -> `dispatched`.".to_string(),
            parameters: params_schema::<OrchStartParams>(),
            kind: ToolKind::Other,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(&self, args: &Value, ctx: &ToolContext) -> Result<Vec<Action>, String> {
        let params: OrchStartParams = parse_params(args.clone())?;
        validate_start(&params)?;
        let agent = params.agent.trim();
        if agent == "internal" {
            Ok(vec![Action::Other])
        } else {
            let first_use_in_session = ctx.session.claim_external_agent(agent);
            Ok(vec![Action::SpawnAgent {
                kind: windagent_policy_api::AgentKind::External(agent.to_string()),
                first_use_in_session,
            }])
        }
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: OrchStartParams = match parse_params(args) {
                Ok(params) => params,
                Err(error) => return ToolOutcome::error(error),
            };
            if let Err(error) = validate_start(&params) {
                return ToolOutcome::error(error);
            }
            let agent = params.agent.trim().to_string();
            if agent != "internal" {
                // The first-use question already ran in actions(); later calls
                // in this session must not ask again even if the run fails.
                ctx.session.mark_external_agent_used(&agent);
            }
            let service = match bound_service(ctx, true) {
                Ok(service) => service,
                Err(error) => return ToolOutcome::error(error),
            };
            match service.start(caller(ctx), params).await {
                Ok(outcome) => ToolOutcome::ok(json_text(&outcome)),
                Err(error) => ToolOutcome::error(error),
            }
        })
    }
}

orch_tool!(
    OrchStatus,
    "orch_status",
    "Read the current Run (or `run_id`): run summary, tasks, ready task ids, dispatches with worker state, decision gates and unread mail. Read-only; never wakes anyone. Use it on each wake to check ready tasks before starting more work.",
    OrchStatusParams,
    validate_status,
    status
);

orch_tool!(
    OrchReply,
    "orch_reply",
    "Answer a worker's `question` (or decide an `approval`) once, with a non-empty `body`. For an approval message you must pass `decision` (\"allow\" or \"deny\"); `body` is only the reason and is never parsed. `decision` must be omitted for question messages. Coordinator allow decisions run through the G7 safety judge; hard policy denials and human-only actions cannot be approved by the coordinator. The first answer wins; a second answer to the same thread is rejected with `answer_conflict`. The answer is queued in the worker's dispatch mailbox.",
    OrchReplyParams,
    validate_reply,
    reply
);

orch_tool!(
    OrchGate,
    "orch_gate",
    "Open or resolve a decision gate. `action: \"open\"` needs `task_id` and `question` (optional non-empty `options`); it blocks the task (`pending`/`ready` -> `blocked`). `action: \"resolve\"` needs `gate_id` and `resolution` (must be one of the options when options exist); the first resolution is kept, a different one is rejected with `answer_conflict`, and the task returns to `ready` once no pending gate remains.",
    OrchGateParams,
    validate_gate,
    gate
);

orch_tool!(
    OrchStop,
    "orch_stop",
    "Stop the worker of `dispatch_id` (and its sub-workers). A queued dispatch is settled immediately (`stopped`/`failed`, task back to `ready`); a running worker moves to `stopping` until the host confirms the stop. Stopping an already settled dispatch is a no-op.",
    OrchStopParams,
    validate_stop,
    stop
);

orch_tool!(
    OrchRetry,
    "orch_retry",
    "Retry a `failed` dispatch (its task is `ready`): creates a new dispatch with `retry_of` pointing at the old one, increments the task attempt count and reuses the old worker settings (optionally changing `isolation`). Workers in `start_unknown`/`stop_unknown` must be fenced with `orch/worker.abandon` first.",
    OrchRetryParams,
    validate_retry,
    retry
);

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Mutex;

    use serde_json::json;
    use tempfile::TempDir;
    use tokio_util::sync::CancellationToken;
    use windagent_disk::ProfileRoot;
    use windagent_orchestration_api::{
        OrchDispatch, OrchDispatchState, OrchGate, OrchGateState, OrchIsolation, OrchMessage,
        OrchMessageKind, OrchOutcome, OrchTaskState, OrchWorker, OrchWorkerState,
    };
    use windagent_session_api::log::SessionKind;
    use windagent_types::{
        ModelId, ModelRef, OrchDispatchId, OrchGateId, OrchMessageId, OrchRunId, OrchTaskId,
        ProviderId, ToolCallId, TurnId,
    };
    use windagent_workspace::registry::WorkspaceRegistry;

    use super::*;
    use windagent_agent::session::{Session, SessionParams};
    use windagent_agent_api::orchestration::{
        ORCH_COORDINATOR_TOOL_NAMES, OrchPlanOutcome, OrchPlanTaskOutcome, OrchStartOutcome,
    };

    #[derive(Default)]
    struct FakeOrch {
        calls: Mutex<Vec<(&'static str, OrchCaller)>>,
    }

    impl FakeOrch {
        fn calls(&self) -> Vec<(&'static str, OrchCaller)> {
            self.calls.lock().expect("calls").clone()
        }

        fn record(&self, name: &'static str, caller: OrchCaller) {
            self.calls.lock().expect("calls").push((name, caller));
        }
    }

    fn sample_dispatch() -> OrchDispatch {
        OrchDispatch {
            id: OrchDispatchId::from("disp_1"),
            run_id: OrchRunId::from("run_1"),
            task_id: OrchTaskId::from("task_1"),
            retry_of: None,
            state: OrchDispatchState::Pending,
            worker: OrchWorker {
                agent: "internal".to_string(),
                model_ref: None,
                effort: None,
                kind: None,
                isolation: OrchIsolation::Shared,
                worktree_id: None,
                session_id: None,
                state: OrchWorkerState::Starting,
                last_error: None,
            },
            depth: windagent_types::SafeU64::new(0),
            outcome: None::<OrchOutcome>,
            summary: None,
            files_modified: Vec::new(),
            changeset_id: None,
            created_ms: windagent_types::SafeU64::new(1),
            updated_ms: windagent_types::SafeU64::new(1),
        }
    }

    impl OrchestrationService for FakeOrch {
        fn plan<'a>(
            &'a self,
            caller: OrchCaller,
            _params: OrchPlanParams,
        ) -> BoxFuture<'a, Result<OrchPlanOutcome, String>> {
            self.record("plan", caller);
            Box::pin(async move {
                Ok(OrchPlanOutcome {
                    run_id: OrchRunId::from("run_1"),
                    created_run: true,
                    tasks: vec![OrchPlanTaskOutcome {
                        id: OrchTaskId::from("task_1"),
                        key: "a".to_string(),
                        state: OrchTaskState::Ready,
                        deps: Vec::new(),
                    }],
                })
            })
        }

        fn start<'a>(
            &'a self,
            caller: OrchCaller,
            _params: OrchStartParams,
        ) -> BoxFuture<'a, Result<OrchStartOutcome, String>> {
            self.record("start", caller);
            Box::pin(async move {
                Ok(OrchStartOutcome {
                    dispatch_id: OrchDispatchId::from("disp_1"),
                    task_id: OrchTaskId::from("task_1"),
                    state: OrchDispatchState::Pending,
                })
            })
        }

        fn status<'a>(
            &'a self,
            caller: OrchCaller,
            _params: OrchStatusParams,
        ) -> BoxFuture<'a, Result<Value, String>> {
            self.record("status", caller);
            Box::pin(async move { Ok(json!({ "ready_tasks": ["task_1"] })) })
        }

        fn reply<'a>(
            &'a self,
            caller: OrchCaller,
            _params: OrchReplyParams,
        ) -> BoxFuture<'a, Result<OrchMessage, String>> {
            self.record("reply", caller);
            Box::pin(async move {
                Ok(OrchMessage {
                    id: OrchMessageId::from("msg_2"),
                    run_id: OrchRunId::from("run_1"),
                    dispatch_id: Some(OrchDispatchId::from("disp_1")),
                    kind: OrchMessageKind::Answer,
                    r#from: "coordinator".to_string(),
                    to: "dispatch:disp_1".to_string(),
                    subject: "Re: question".to_string(),
                    body: "ok".to_string(),
                    thread_id: Some("msg_1".to_string()),
                    created_ms: windagent_types::SafeU64::new(2),
                    delivered_ms: None,
                    acknowledged_ms: None,
                })
            })
        }

        fn gate<'a>(
            &'a self,
            caller: OrchCaller,
            _params: OrchGateParams,
        ) -> BoxFuture<'a, Result<OrchGate, String>> {
            self.record("gate", caller);
            Box::pin(async move {
                Ok(OrchGate {
                    id: OrchGateId::from("gate_1"),
                    run_id: OrchRunId::from("run_1"),
                    task_id: OrchTaskId::from("task_1"),
                    question: "q".to_string(),
                    options: Vec::new(),
                    state: OrchGateState::Pending,
                    resolution: None,
                    created_ms: windagent_types::SafeU64::new(1),
                    resolved_ms: None,
                })
            })
        }

        fn stop<'a>(
            &'a self,
            caller: OrchCaller,
            _params: OrchStopParams,
        ) -> BoxFuture<'a, Result<OrchDispatch, String>> {
            self.record("stop", caller);
            Box::pin(async move { Ok(sample_dispatch()) })
        }

        fn retry<'a>(
            &'a self,
            caller: OrchCaller,
            _params: OrchRetryParams,
        ) -> BoxFuture<'a, Result<OrchDispatch, String>> {
            self.record("retry", caller);
            Box::pin(async move { Ok(sample_dispatch()) })
        }
    }

    fn test_workspace() -> (TempDir, Arc<dyn windagent_workspace_api::Workspace>) {
        let dir = tempfile::tempdir().expect("temp dir");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let profile = ProfileRoot::new(dir.path().join("profile"));
        let registry = WorkspaceRegistry::new(profile);
        let workspace = registry.open(&repo).expect("open workspace");
        (dir, workspace)
    }

    async fn test_session(
        workspace: Arc<dyn windagent_workspace_api::Workspace>,
        log_path: PathBuf,
        mode: Option<SessionMode>,
    ) -> Arc<Session> {
        Session::create(SessionParams {
            services: windagent_agent_testkit::services(),
            workspace,
            model_ref: ModelRef {
                provider_id: ProviderId::from("mock"),
                model_id: ModelId::from("mock-1"),
            },
            title: Some("orch test".to_string()),
            kind: SessionKind::Main,
            parent_session_id: None,
            sink: Arc::new(windagent_agent_api::sink::MemorySink::new()),
            workspace_sink: Arc::new(windagent_agent_api::sink::MemoryWorkspaceSink::new()),
            log_path: Some(log_path),
            log_dir: None,
            record_workspace_id: None,
            context_window: Some(128_000),
            max_steps: None,
            summary_model: None,
            mode,
            context: None,
        })
        .await
        .expect("create session")
    }

    fn tool_context(
        session: Arc<Session>,
        workspace: Arc<dyn windagent_workspace_api::Workspace>,
    ) -> ToolContext {
        ToolContext {
            session,
            workspace,
            turn_id: TurnId::new("turn-1".to_string()),
            tool_call_id: ToolCallId::from("call-orch-1"),
            cancel: CancellationToken::new(),
            outside_approved: None,
            secret_approved: false,
            network_approved: false,
            bash_job_only_approved: false,
            vm: None,
        }
    }

    fn registry_tools() -> Vec<Arc<dyn Tool>> {
        vec![
            Arc::new(OrchPlan),
            Arc::new(OrchStart),
            Arc::new(OrchStatus),
            Arc::new(OrchReply),
            Arc::new(OrchGate),
            Arc::new(OrchStop),
            Arc::new(OrchRetry),
        ]
    }

    fn tool_by_name(name: &str) -> Arc<dyn Tool> {
        registry_tools()
            .into_iter()
            .find(|tool| tool.manifest().name == name)
            .expect("orch tool")
    }

    #[tokio::test]
    async fn orch_tools_visible_only_in_orchestrate_mode_with_a_bound_service() {
        let (dir, workspace) = test_workspace();
        let fake: Arc<dyn OrchestrationService> = Arc::new(FakeOrch::default());

        for mode in [
            SessionMode::Normal,
            SessionMode::Plan,
            SessionMode::Spec,
            SessionMode::Autonomous,
        ] {
            let session = test_session(
                Arc::clone(&workspace),
                dir.path().join(format!("session-{mode:?}.jsonl")),
                Some(mode),
            )
            .await;
            session
                .set_orchestration_service(Arc::clone(&fake))
                .expect("attach service");
            let names: Vec<String> = session
                .tool_specs()
                .expect("specs")
                .into_iter()
                .map(|spec| spec.name)
                .collect();
            for orch_tool in ORCH_COORDINATOR_TOOL_NAMES {
                assert!(
                    !names.contains(&orch_tool.to_string()),
                    "{mode:?} must not see {orch_tool}"
                );
                assert!(
                    session.tool(orch_tool).expect("tool lookup").is_none(),
                    "{mode:?} must not resolve {orch_tool}"
                );
            }
        }

        // Orchestrate without a bound service still hides the tools.
        let bare = test_session(
            Arc::clone(&workspace),
            dir.path().join("session-bare.jsonl"),
            Some(SessionMode::Orchestrate),
        )
        .await;
        let names: Vec<String> = bare
            .tool_specs()
            .expect("specs")
            .into_iter()
            .map(|spec| spec.name)
            .collect();
        for orch_tool in ORCH_COORDINATOR_TOOL_NAMES {
            assert!(
                !names.contains(&orch_tool.to_string()),
                "{orch_tool} hidden without service"
            );
        }

        // Orchestrate with the service exposes all seven coordinator tools.
        let session = test_session(
            Arc::clone(&workspace),
            dir.path().join("session-orchestrate.jsonl"),
            Some(SessionMode::Orchestrate),
        )
        .await;
        session
            .set_orchestration_service(Arc::clone(&fake))
            .expect("attach service");
        let names: Vec<String> = session
            .tool_specs()
            .expect("specs")
            .into_iter()
            .map(|spec| spec.name)
            .collect();
        for orch_tool in ORCH_COORDINATOR_TOOL_NAMES {
            assert!(
                names.contains(&orch_tool.to_string()),
                "missing {orch_tool}"
            );
            assert!(
                session.tool(orch_tool).expect("tool lookup").is_some(),
                "{orch_tool} must resolve in Orchestrate mode"
            );
        }
    }

    #[tokio::test]
    async fn orch_tools_reject_bad_params_before_the_host() {
        let (dir, workspace) = test_workspace();
        let session = test_session(
            Arc::clone(&workspace),
            dir.path().join("session-bad.jsonl"),
            Some(SessionMode::Orchestrate),
        )
        .await;
        let fake = Arc::new(FakeOrch::default());
        session
            .set_orchestration_service(Arc::clone(&fake) as Arc<dyn OrchestrationService>)
            .expect("attach service");
        let ctx = tool_context(Arc::clone(&session), Arc::clone(&workspace));

        let bad_cases: Vec<(&str, Value)> = vec![
            ("orch_plan", json!({ "tasks": [] })),
            (
                "orch_plan",
                json!({ "objective": "x", "tasks": [{ "key": "a", "title": "t", "spec": "s" }, { "key": "a", "title": "t", "spec": "s" }] }),
            ),
            (
                "orch_plan",
                json!({ "objective": "x", "tasks": [{ "key": "Bad Key", "title": "t", "spec": "s" }] }),
            ),
            (
                "orch_plan",
                json!({ "objective": "x", "tasks": [{ "key": "a", "title": " ", "spec": "s" }] }),
            ),
            (
                "orch_plan",
                json!({ "objective": "x", "tasks": [{ "key": "a", "title": "t", "spec": "s", "deps": [""] }] }),
            ),
            (
                "orch_plan",
                json!({ "objective": " ", "tasks": [{ "key": "a", "title": "t", "spec": "s" }] }),
            ),
            (
                "orch_plan",
                json!({ "run_id": "bad", "tasks": [{ "key": "a", "title": "t", "spec": "s" }] }),
            ),
            (
                "orch_plan",
                json!({ "objective": "x", "tasks": [{ "key": "a", "title": "t", "spec": "s", "extra": 1 }] }),
            ),
            (
                "orch_start",
                json!({ "task_id": "bad", "agent": "internal", "isolation": "shared" }),
            ),
            (
                "orch_start",
                json!({ "task_id": "task_1", "agent": "gpt", "isolation": "shared" }),
            ),
            (
                "orch_start",
                json!({ "task_id": "task_1", "agent": "acp:", "isolation": "shared" }),
            ),
            (
                "orch_start",
                json!({ "task_id": "task_1", "agent": "internal", "model_ref": "noprefix", "isolation": "shared" }),
            ),
            (
                "orch_start",
                json!({ "task_id": "task_1", "agent": "internal", "isolation": "bogus" }),
            ),
            (
                "orch_start",
                json!({ "task_id": "task_1", "agent": "internal", "isolation": "shared", "effort": "" }),
            ),
            ("orch_status", json!({ "run_id": "nope" })),
            ("orch_reply", json!({ "message_id": "bad", "body": "x" })),
            ("orch_reply", json!({ "message_id": "msg_1", "body": " " })),
            ("orch_gate", json!({ "action": "open" })),
            (
                "orch_gate",
                json!({ "action": "open", "task_id": "task_1", "question": " " }),
            ),
            (
                "orch_gate",
                json!({ "action": "open", "task_id": "task_1", "question": "q", "options": [] }),
            ),
            (
                "orch_gate",
                json!({ "action": "open", "task_id": "task_1", "question": "q", "gate_id": "gate_1" }),
            ),
            (
                "orch_gate",
                json!({ "action": "resolve", "gate_id": "bad", "resolution": "yes" }),
            ),
            (
                "orch_gate",
                json!({ "action": "resolve", "gate_id": "gate_1", "resolution": " " }),
            ),
            (
                "orch_gate",
                json!({ "action": "resolve", "gate_id": "gate_1", "resolution": "yes", "task_id": "task_1" }),
            ),
            ("orch_gate", json!({ "action": "bogus" })),
            ("orch_stop", json!({ "dispatch_id": "bad" })),
            ("orch_retry", json!({ "dispatch_id": "bad" })),
            (
                "orch_retry",
                json!({ "dispatch_id": "disp_1", "isolation": "bogus" }),
            ),
        ];

        for (name, args) in bad_cases {
            let tool = tool_by_name(name);
            let action_error = tool
                .actions(&args, &ctx)
                .expect_err(&format!("{name} actions must reject {args}"));
            assert!(
                action_error.starts_with("invalid_params:"),
                "{name}: {action_error}"
            );
            let outcome = tool.execute(&ctx, args.clone()).await;
            assert!(outcome.is_error, "{name} execute must reject {args}");
            assert!(
                outcome.text.starts_with("invalid_params:"),
                "{name}: {}",
                outcome.text
            );
        }
        assert!(
            fake.calls().is_empty(),
            "bad parameters must never reach the host: {:?}",
            fake.calls()
        );
    }

    #[tokio::test]
    async fn orch_tools_forward_valid_params_with_the_tool_call_id_as_request_id() {
        let (dir, workspace) = test_workspace();
        let session = test_session(
            Arc::clone(&workspace),
            dir.path().join("session-ok.jsonl"),
            Some(SessionMode::Orchestrate),
        )
        .await;
        let fake = Arc::new(FakeOrch::default());
        session
            .set_orchestration_service(Arc::clone(&fake) as Arc<dyn OrchestrationService>)
            .expect("attach service");
        let ctx = tool_context(Arc::clone(&session), Arc::clone(&workspace));

        let cases: Vec<(&str, Value, &str)> = vec![
            (
                "orch_plan",
                json!({ "objective": "ship", "tasks": [{ "key": "a", "title": "t", "spec": "s" }] }),
                "run_1",
            ),
            (
                "orch_start",
                json!({ "task_id": "task_1", "agent": "internal", "isolation": "shared" }),
                "disp_1",
            ),
            ("orch_status", json!({}), "ready_tasks"),
            (
                "orch_reply",
                json!({ "message_id": "msg_1", "body": "ok" }),
                "msg_2",
            ),
            (
                "orch_gate",
                json!({ "action": "open", "task_id": "task_1", "question": "q" }),
                "gate_1",
            ),
            ("orch_stop", json!({ "dispatch_id": "disp_1" }), "disp_1"),
            (
                "orch_retry",
                json!({ "dispatch_id": "disp_1", "isolation": "worktree" }),
                "disp_1",
            ),
        ];
        for (name, args, expected) in cases {
            let outcome = tool_by_name(name).execute(&ctx, args).await;
            assert!(!outcome.is_error, "{name}: {}", outcome.text);
            assert!(outcome.text.contains(expected), "{name}: {}", outcome.text);
        }
        let calls = fake.calls();
        assert_eq!(
            calls.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
            vec!["plan", "start", "status", "reply", "gate", "stop", "retry"]
        );
        for (_, caller) in calls {
            assert_eq!(caller.session_id, session.id().clone());
            assert_eq!(caller.tool_call_id, ToolCallId::from("call-orch-1"));
        }
    }

    #[tokio::test]
    async fn orch_tools_refuse_to_run_outside_orchestrate_mode() {
        let (dir, workspace) = test_workspace();
        let session = test_session(
            Arc::clone(&workspace),
            dir.path().join("session-normal.jsonl"),
            Some(SessionMode::Normal),
        )
        .await;
        let fake = Arc::new(FakeOrch::default());
        session
            .set_orchestration_service(Arc::clone(&fake) as Arc<dyn OrchestrationService>)
            .expect("attach service");
        let ctx = tool_context(Arc::clone(&session), Arc::clone(&workspace));
        let outcome = OrchPlan
            .execute(
                &ctx,
                json!({ "objective": "x", "tasks": [{ "key": "a", "title": "t", "spec": "s" }] }),
            )
            .await;
        assert!(outcome.is_error);
        assert!(fake.calls().is_empty());
    }
    #[tokio::test]
    async fn orch_start_external_agents_use_spawn_agent_policy_and_internal_stays_other() {
        let (dir, workspace) = test_workspace();
        let session = test_session(
            Arc::clone(&workspace),
            dir.path().join("session-start-actions.jsonl"),
            Some(SessionMode::Orchestrate),
        )
        .await;
        let ctx = tool_context(Arc::clone(&session), Arc::clone(&workspace));
        let external = json!({
            "task_id": "task_1",
            "agent": "acp:opencode",
            "isolation": "worktree"
        });
        let first = OrchStart.actions(&external, &ctx).expect("actions");
        assert!(
            matches!(
                &first[0],
                Action::SpawnAgent {
                    kind: windagent_policy::AgentKind::External(name),
                    first_use_in_session: true,
                } if name == "acp:opencode"
            ),
            "{first:?}"
        );
        // Second call in the same session does not ask again.
        let second = OrchStart.actions(&external, &ctx).expect("actions");
        assert!(
            matches!(
                &second[0],
                Action::SpawnAgent {
                    first_use_in_session: false,
                    ..
                }
            ),
            "{second:?}"
        );
        // Releasing the claim (policy deny) makes the next call ask again.
        session.release_external_agent("acp:opencode");
        let third = OrchStart.actions(&external, &ctx).expect("actions");
        assert!(
            matches!(
                &third[0],
                Action::SpawnAgent {
                    first_use_in_session: true,
                    ..
                }
            ),
            "{third:?}"
        );
        // codex / claude_code are external too; internal stays Action::Other.
        for agent in ["codex", "claude_code", "acp:agy"] {
            let actions = OrchStart
                .actions(
                    &json!({ "task_id": "task_1", "agent": agent, "isolation": "worktree" }),
                    &ctx,
                )
                .expect("actions");
            assert!(
                matches!(
                    &actions[0],
                    Action::SpawnAgent {
                        kind: windagent_policy::AgentKind::External(_),
                        ..
                    }
                ),
                "{agent}: {actions:?}"
            );
        }
        let internal = OrchStart
            .actions(
                &json!({ "task_id": "task_1", "agent": "internal", "isolation": "shared" }),
                &ctx,
            )
            .expect("actions");
        assert!(matches!(internal[0], Action::Other), "{internal:?}");
    }
}
