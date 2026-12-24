//! Worker-only orchestration tools (`orch_ask`, `orch_note`, `orch_done`,
//! DOC-AUTO-005 · DES-ORCH-010, TASK-ORCH-008).
//!
//! These tools are never registered in [`windagent_agent_api::tool::ToolRegistry::m1`];
//! the host adds them only to orchestration worker sessions
//! (`register_worker_orch_tools`). The host fills the task/dispatch/run ids
//! from the bound worker session — the model never supplies them — and the
//! tool validates its JSON parameters before calling the host service.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde::Serialize;
use serde_json::{Value, json};
use windagent_policy_api::Action;
use windagent_session_api::ToolKind;

use windagent_agent_api::orchestration::{
    OrchAskOutcome, OrchAskParams, OrchDoneParams, OrchNoteParams, OrchWorkerCaller,
    OrchWorkerDoneOutcome, OrchestrationWorkerService,
};
use windagent_agent_api::tool::{
    DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, params_schema,
};

const MAX_NOTE_CHARS: usize = 500;
const MAX_SUMMARY_CHARS: usize = 4000;

fn invalid(message: impl Into<String>) -> String {
    format!("invalid_params: {}", message.into())
}

fn parse_params<T: serde::de::DeserializeOwned>(args: Value) -> Result<T, String> {
    serde_json::from_value(args).map_err(|error| invalid(format!("tham số không hợp lệ: {error}")))
}

fn json_text<T: Serialize>(value: &T) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".to_string())
}

/// Renders the worker tool result JSON (DES-ORCH-010 table): `orch_ask` and
/// `orch_done` serialize their typed outcomes; `orch_note` returns the small
/// `{ task_id, note }` object instead of the whole task row.
trait RenderOutcome {
    fn render(&self) -> String;
}

impl RenderOutcome for OrchAskOutcome {
    fn render(&self) -> String {
        json_text(self)
    }
}

impl RenderOutcome for windagent_orchestration_api::OrchTask {
    fn render(&self) -> String {
        json_text(&json!({ "task_id": &self.id, "note": &self.note }))
    }
}

impl RenderOutcome for OrchWorkerDoneOutcome {
    fn render(&self) -> String {
        json_text(self)
    }
}

fn require_text(value: &str, field: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        return Err(invalid(format!("{field} không được rỗng")));
    }
    Ok(())
}

fn validate_ask(params: &OrchAskParams) -> Result<(), String> {
    require_text(&params.question, "question")?;
    if let Some(options) = &params.options {
        if options.is_empty() {
            return Err(invalid("options không được rỗng khi có mặt"));
        }
        for option in options {
            require_text(option, "options")?;
        }
    }
    Ok(())
}

fn validate_note(params: &OrchNoteParams) -> Result<(), String> {
    if params.note.chars().count() > MAX_NOTE_CHARS {
        return Err(invalid(format!("note tối đa {MAX_NOTE_CHARS} ký tự")));
    }
    Ok(())
}

fn validate_done(params: &OrchDoneParams) -> Result<(), String> {
    require_text(&params.summary, "summary")?;
    if params.summary.chars().count() > MAX_SUMMARY_CHARS {
        return Err(invalid(format!("summary tối đa {MAX_SUMMARY_CHARS} ký tự")));
    }
    for path in &params.files_modified {
        require_text(path, "files_modified")?;
    }
    Ok(())
}

fn bound_worker_service(ctx: &ToolContext) -> Result<Arc<dyn OrchestrationWorkerService>, String> {
    if !matches!(ctx.session.worker_context(), Ok(Some(_))) {
        return Err(
            "Công cụ worker orch_* chỉ dùng được trong phiên worker của orchestration.".to_string(),
        );
    }
    match ctx.session.worker_orchestration_service() {
        Ok(Some(service)) => Ok(service),
        Ok(None) => Err(
            "Công cụ worker orch_* chưa khả dụng trong phiên này (dịch vụ orchestration chưa bật)."
                .to_string(),
        ),
        Err(error) => Err(format!("internal: {error}")),
    }
}

fn caller(ctx: &ToolContext) -> OrchWorkerCaller {
    OrchWorkerCaller {
        session_id: ctx.session.id().clone(),
        turn_id: ctx.turn_id.clone(),
        tool_call_id: ctx.tool_call_id.clone(),
    }
}

macro_rules! worker_orch_tool {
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
                    let service = match bound_worker_service(ctx) {
                        Ok(service) => service,
                        Err(error) => return ToolOutcome::error(error),
                    };
                    match service.$method(caller(ctx), params).await {
                        Ok(outcome) => {
                            if $name == "orch_ask" {
                                ctx.session.mark_worker_waiting();
                                ctx.session
                                    .request_hook_stop(&ctx.turn_id, "orch_ask".to_string());
                            } else if $name == "orch_done" {
                                ctx.session.mark_worker_done_called();
                                ctx.session
                                    .request_hook_stop(&ctx.turn_id, "orch_done".to_string());
                            }
                            ToolOutcome::ok(outcome.render())
                        }
                        Err(error) => ToolOutcome::error(error),
                    }
                })
            }
        }
    };
}

worker_orch_tool!(
    OrchAsk,
    "orch_ask",
    "Ask the coordinator a question and end your turn; you will be woken with the answer. Optional `options` lists suggested answers (non-empty strings). The question lands in the coordinator's Run mailbox; the host fills the dispatch id.",
    OrchAskParams,
    validate_ask,
    ask
);

worker_orch_tool!(
    OrchNote,
    "orch_note",
    "Record passive progress on your task (up to 500 characters; an empty note clears it). Does not create a message and does not wake the coordinator. Prefix the note with `[status:todo]`, `[status:in-progress]`, `[status:in-review]` or `[status:completed]` to set the task card status; keep the prefix on later notes to keep the status.",
    OrchNoteParams,
    validate_note,
    note
);

worker_orch_tool!(
    OrchDone,
    "orch_done",
    "Report the result of this task exactly once, even on failure, and end your turn. `outcome` is `succeeded` (finished the task, even if findings are bad) or `failed` (could not finish). `summary` is three sentences: what you did, what you found, what is left. If any requirement or given example is knowingly not met, start `summary` with `NOT MET:` and say what is missing. `files_modified` lists real changed files only when known. The host fills the task and dispatch ids.",
    OrchDoneParams,
    validate_done,
    done
);

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Mutex;
    use windagent_toolset::BuiltinTools as _;

    use serde_json::json;
    use tempfile::TempDir;
    use tokio_util::sync::CancellationToken;
    use windagent_disk::ProfileRoot;
    use windagent_orchestration_api::{OrchOutcome, OrchTask, OrchTaskState};
    use windagent_session_api::log::SessionKind;
    use windagent_types::{
        ModelId, ModelRef, OrchMessageId, OrchRunId, OrchTaskId, ProviderId, SafeU64, SessionId,
        ToolCallId, TurnId,
    };
    use windagent_workspace::registry::WorkspaceRegistry;

    use super::*;
    use windagent_agent::session::{Session, SessionParams};
    use windagent_agent_api::orchestration::{
        ORCH_WORKER_TOOL_NAMES, OrchAskOutcome, OrchWorkerDoneOutcome, OrchestrationWorkerContext,
    };

    #[derive(Default)]
    struct FakeWorker {
        calls: Mutex<Vec<(&'static str, OrchWorkerCaller)>>,
    }

    impl FakeWorker {
        fn calls(&self) -> Vec<(&'static str, OrchWorkerCaller)> {
            self.calls.lock().expect("calls").clone()
        }

        fn record(&self, name: &'static str, caller: OrchWorkerCaller) {
            self.calls.lock().expect("calls").push((name, caller));
        }
    }

    fn sample_task() -> OrchTask {
        OrchTask {
            id: OrchTaskId::from("task_1"),
            run_id: OrchRunId::from("run_1"),
            kind: Default::default(),
            parent_id: None,
            title: "t".to_string(),
            spec: "s".to_string(),
            deps: Vec::new(),
            state: OrchTaskState::Dispatched,
            result: None,
            note: Some("ghi chú".to_string()),
            attempt: SafeU64::new(0),
            created_ms: SafeU64::new(1),
            updated_ms: SafeU64::new(1),
        }
    }

    impl OrchestrationWorkerService for FakeWorker {
        fn ask<'a>(
            &'a self,
            caller: OrchWorkerCaller,
            _params: OrchAskParams,
        ) -> BoxFuture<'a, Result<OrchAskOutcome, String>> {
            self.record("ask", caller);
            Box::pin(async move {
                Ok(OrchAskOutcome {
                    message_id: OrchMessageId::from("msg_1"),
                })
            })
        }

        fn note<'a>(
            &'a self,
            caller: OrchWorkerCaller,
            _params: OrchNoteParams,
        ) -> BoxFuture<'a, Result<OrchTask, String>> {
            self.record("note", caller);
            Box::pin(async move { Ok(sample_task()) })
        }

        fn done<'a>(
            &'a self,
            caller: OrchWorkerCaller,
            _params: OrchDoneParams,
        ) -> BoxFuture<'a, Result<OrchWorkerDoneOutcome, String>> {
            self.record("done", caller);
            Box::pin(async move {
                Ok(OrchWorkerDoneOutcome {
                    dispatch_id: windagent_types::OrchDispatchId::from("disp_1"),
                    outcome: OrchOutcome::Succeeded,
                    state: windagent_orchestration_api::OrchDispatchState::Completed,
                    files_modified: vec!["a.txt".to_string()],
                    changeset_id: Some("cs_1".to_string()),
                    summary: "xong".to_string(),
                    message_id: Some(OrchMessageId::from("msg_2")),
                })
            })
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
    ) -> Arc<Session> {
        Session::create(SessionParams {
            services: windagent_agent_testkit::services(),
            workspace,
            model_ref: ModelRef {
                provider_id: ProviderId::from("mock"),
                model_id: ModelId::from("mock-1"),
            },
            title: Some("worker test".to_string()),
            kind: SessionKind::Subagent,
            parent_session_id: Some(SessionId::from("sess_parent")),
            sink: Arc::new(windagent_agent_api::sink::MemorySink::new()),
            workspace_sink: Arc::new(windagent_agent_api::sink::MemoryWorkspaceSink::new()),
            log_path: Some(log_path),
            log_dir: None,
            record_workspace_id: None,
            context_window: Some(128_000),
            max_steps: None,
            summary_model: None,
            mode: None,
            context: None,
        })
        .await
        .expect("create session")
    }

    fn worker_context(depth: u32, max_depth: u32) -> OrchestrationWorkerContext {
        OrchestrationWorkerContext {
            run_id: OrchRunId::from("run_1"),
            task_id: OrchTaskId::from("task_1"),
            task_title: "Task 1".to_string(),
            dispatch_id: windagent_types::OrchDispatchId::from("disp_1"),
            parent_dispatch_id: None,
            depth,
            max_depth,
            agent: "internal".to_string(),
        }
    }

    fn tool_context(
        session: Arc<Session>,
        workspace: Arc<dyn windagent_workspace_api::Workspace>,
    ) -> ToolContext {
        ToolContext {
            session,
            workspace,
            turn_id: TurnId::new("turn-1".to_string()),
            tool_call_id: ToolCallId::from("call-worker-1"),
            cancel: CancellationToken::new(),
            outside_approved: None,
            secret_approved: false,
            network_approved: false,
            bash_job_only_approved: false,
            vm: None,
        }
    }

    fn tools() -> Vec<Arc<dyn Tool>> {
        vec![Arc::new(OrchAsk), Arc::new(OrchNote), Arc::new(OrchDone)]
    }

    fn tool_by_name(name: &str) -> Arc<dyn Tool> {
        tools()
            .into_iter()
            .find(|tool| tool.manifest().name == name)
            .expect("worker tool")
    }

    #[test]
    fn done_description_asks_to_mark_unmet_requirements() {
        assert!(OrchDone.manifest().description.contains("`NOT MET:`"));
    }

    #[test]
    fn worker_tool_names_are_three() {
        assert_eq!(
            ORCH_WORKER_TOOL_NAMES,
            &["orch_ask", "orch_note", "orch_done"]
        );
    }

    #[tokio::test]
    async fn worker_tools_are_hidden_outside_worker_sessions() {
        let (dir, workspace) = test_workspace();
        let session = test_session(workspace.clone(), dir.path().join("plain.jsonl")).await;
        let names: Vec<String> = session
            .tool_specs()
            .expect("specs")
            .into_iter()
            .map(|spec| spec.name)
            .collect();
        for name in ORCH_WORKER_TOOL_NAMES {
            assert!(!names.contains(&name.to_string()), "{name} leaked");
            assert!(session.tool(name).expect("lookup").is_none());
        }
        // Even with a worker service attached, a non-worker session hides them.
        session
            .set_worker_orchestration_service(Arc::new(FakeWorker::default()))
            .expect("attach");
        for name in ORCH_WORKER_TOOL_NAMES {
            assert!(
                session
                    .tool_specs()
                    .expect("specs")
                    .iter()
                    .all(|spec| spec.name != *name),
                "{name} leaked with service but no context"
            );
        }
    }

    #[tokio::test]
    async fn worker_tools_reject_bad_params_before_the_host() {
        let (dir, workspace) = test_workspace();
        let session = test_session(workspace.clone(), dir.path().join("worker.jsonl")).await;
        session
            .set_worker_context(worker_context(1, 2))
            .expect("context");
        let fake = Arc::new(FakeWorker::default());
        session
            .set_worker_orchestration_service(
                Arc::clone(&fake) as Arc<dyn OrchestrationWorkerService>
            )
            .expect("attach");
        let ctx = tool_context(session.clone(), workspace.clone());

        let bad_cases: Vec<(&str, Value)> = vec![
            ("orch_ask", json!({ "question": "" })),
            ("orch_ask", json!({ "question": " ", "options": null })),
            ("orch_ask", json!({ "question": "q", "options": [] })),
            (
                "orch_ask",
                json!({ "question": "q", "options": ["a", " "] }),
            ),
            (
                "orch_ask",
                json!({ "question": "q", "dispatch_id": "disp_1" }),
            ),
            ("orch_note", json!({})),
            ("orch_note", json!({ "note": "x".repeat(501) })),
            ("orch_note", json!({ "note": "", "task_id": "task_1" })),
            ("orch_done", json!({ "outcome": "succeeded" })),
            (
                "orch_done",
                json!({ "outcome": "succeeded", "summary": " " }),
            ),
            ("orch_done", json!({ "outcome": "bogus", "summary": "x" })),
            (
                "orch_done",
                json!({ "outcome": "failed", "summary": "x".repeat(4001) }),
            ),
            (
                "orch_done",
                json!({ "outcome": "succeeded", "summary": "x", "files_modified": ["a", ""] }),
            ),
            (
                "orch_done",
                json!({ "outcome": "succeeded", "summary": "x", "task_id": "task_1" }),
            ),
            (
                "orch_done",
                json!({ "outcome": "succeeded", "summary": "x", "dispatch_id": "disp_1" }),
            ),
            (
                "orch_done",
                json!({ "outcome": "succeeded", "summary": "x", "request_id": "r1" }),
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
            "bad params must not reach the host: {:?}",
            fake.calls()
        );
        // Nothing was marked waiting or done on rejected calls.
        assert!(!session.worker_waiting());
        assert!(!session.worker_done_called());
    }

    #[tokio::test]
    async fn worker_tools_fill_ids_and_set_turn_flags() {
        let (dir, workspace) = test_workspace();
        let session = test_session(workspace.clone(), dir.path().join("worker-ok.jsonl")).await;
        session
            .set_worker_context(worker_context(1, 2))
            .expect("context");
        let fake = Arc::new(FakeWorker::default());
        session
            .set_worker_orchestration_service(
                Arc::clone(&fake) as Arc<dyn OrchestrationWorkerService>
            )
            .expect("attach");
        let ctx = tool_context(session.clone(), workspace.clone());

        let asked = tool_by_name("orch_ask")
            .execute(
                &ctx,
                json!({ "question": "Dùng A?", "options": ["A", "B"] }),
            )
            .await;
        assert!(!asked.is_error, "{}", asked.text);
        assert!(asked.text.contains("msg_1"), "{}", asked.text);
        assert!(session.worker_waiting());

        let noted = tool_by_name("orch_note")
            .execute(&ctx, json!({ "note": "đã đọc xong" }))
            .await;
        assert!(!noted.is_error, "{}", noted.text);
        assert!(
            noted.text.contains("\"task_id\": \"task_1\""),
            "{}",
            noted.text
        );
        assert!(
            noted.text.contains("\"note\": \"ghi chú\""),
            "{}",
            noted.text
        );

        let done = tool_by_name("orch_done")
            .execute(
                &ctx,
                json!({ "outcome": "succeeded", "summary": "Đã làm. Tìm thấy. Còn lại.", "files_modified": ["a.txt"] }),
            )
            .await;
        assert!(!done.is_error, "{}", done.text);
        assert!(done.text.contains("completed"), "{}", done.text);
        assert!(session.worker_done_called());

        let calls = fake.calls();
        assert_eq!(
            calls.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
            vec!["ask", "note", "done"]
        );
        for (_, caller) in calls {
            assert_eq!(caller.session_id, session.id().clone());
            assert_eq!(caller.tool_call_id, ToolCallId::from("call-worker-1"));
            assert_eq!(caller.turn_id, TurnId::new("turn-1".to_string()));
        }
    }

    #[tokio::test]
    async fn worker_session_visibility_respects_worker_context_and_depth() {
        let (dir, workspace) = test_workspace();
        let build_registry = || {
            let mut registry = windagent_agent_api::tool::ToolRegistry::m1();
            registry.register_worker_orch_tools();
            for name in [
                "orch_plan",
                "orch_status",
                "orch_reply",
                "orch_gate",
                "orch_stop",
                "orch_retry",
            ] {
                registry = registry.without(name);
            }
            registry
        };

        for (depth, expect_start) in [(1, true), (2, false)] {
            let session = test_session(
                workspace.clone(),
                dir.path().join(format!("worker-vis-{depth}.jsonl")),
            )
            .await;
            session.set_tools(build_registry()).expect("tools");
            session
                .set_worker_context(worker_context(depth, 2))
                .expect("context");
            session
                .set_worker_orchestration_service(Arc::new(FakeWorker::default()))
                .expect("service");
            let names: Vec<String> = session
                .tool_specs()
                .expect("specs")
                .into_iter()
                .map(|spec| spec.name)
                .collect();
            for name in ["orch_ask", "orch_note", "orch_done"] {
                assert!(
                    names.contains(&name.to_string()),
                    "depth {depth} missing {name}: {names:?}"
                );
                assert!(session.tool(name).expect("lookup").is_some());
            }
            assert_eq!(
                names.contains(&"orch_start".to_string()),
                expect_start,
                "depth {depth}: {names:?}"
            );
            assert_eq!(
                session.tool("orch_start").expect("lookup").is_some(),
                expect_start,
                "depth {depth}"
            );
            for name in [
                "orch_plan",
                "orch_status",
                "orch_reply",
                "orch_gate",
                "orch_stop",
                "orch_retry",
            ] {
                assert!(
                    !names.contains(&name.to_string()),
                    "depth {depth} leaked {name}"
                );
                assert!(session.tool(name).expect("lookup").is_none());
            }
        }
    }

    #[tokio::test]
    async fn worker_tools_fail_without_worker_binding() {
        let (dir, workspace) = test_workspace();
        let session = test_session(workspace.clone(), dir.path().join("no-worker.jsonl")).await;
        let ctx = tool_context(session, workspace);
        let outcome = tool_by_name("orch_ask")
            .execute(&ctx, json!({ "question": "q?" }))
            .await;
        assert!(outcome.is_error);
    }
}
