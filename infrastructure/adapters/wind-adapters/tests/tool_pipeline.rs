//! G04 pipeline evidence: one execution path, deny/ask never reach the
//! executor, approval binding, cancellation and crash reconciliation.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;
use wind_adapters::messaging::EventStore;
use wind_adapters::persistence::{
    ApprovalRequestRepository, EventRepository, PrincipalRepository, SessionRepository,
    ToolAttemptRepository, ToolAttemptRow, ToolOperationRepository, ToolOperationRow,
    TurnRepository, WorkspaceRepository,
};
use wind_adapters::tools::{
    builtin_registry, DispatchOutcome, DispatchRequest, OutputSpill, PipelineConfig,
    ProcessManager, ToolPipeline,
};
use wind_agent::TurnState;
use wind_fixtures::{DeterministicIds, FakeClock};
use wind_kernel::{Clock, IdSource};
use wind_kernel::{
    OperationId, PrincipalId, SessionId, Timestamp, ToolCallId, TurnId, WorkspaceId,
};
use wind_model::domain::CancelToken;
use wind_platform::database::{OwnerInfo, Storage, StorageOptions, StoragePaths};
use wind_platform::messaging::EventBus;
use wind_security::ApprovalState;
use wind_security::CapabilityBroker;
use wind_security::{
    ApprovalService, PolicyConfig, PolicyEngine, SandboxCapabilities, SandboxConfig, SandboxService,
};
use wind_session::domain::rows::{SessionRow, TurnRow};
use wind_session::SessionState;
use wind_tooling::domain::{CanonicalToolCall, ExecutionOutcome, ToolCallScope};
use wind_tooling::ToolOperationState;
use wind_workspace::authority::{resolve_context, WorkspaceContextOptions};
use wind_workspace::ResolvedWorkspace;
use wind_workspace::{PrincipalRow, WorkspaceRow};

struct Fixture {
    _dir: tempfile::TempDir,
    pipeline: ToolPipeline,
    service: ApprovalService,
    workspace: wind_workspace::ResolvedWorkspaceContext,
    ids: Arc<DeterministicIds>,
    metrics: Arc<wind_adapters::tools::PipelineMetrics>,
    bus: Arc<EventBus>,
}

/// Records spilled output so tests can prove large results leave the inline
/// stream and land behind an artifact reference.
#[derive(Default)]
struct CapturingSpill {
    bytes: std::sync::Mutex<Vec<u8>>,
    kind: std::sync::Mutex<String>,
}

impl OutputSpill for CapturingSpill {
    fn spill(
        &self,
        _operation: &wind_tooling::domain::ToolOperation,
        _attempt_id: &str,
        kind: &str,
        bytes: Vec<u8>,
    ) -> Result<wind_kernel::ArtifactId, wind_adapters::tools::ToolError> {
        *self.bytes.lock().unwrap() = bytes;
        *self.kind.lock().unwrap() = kind.to_string();
        wind_kernel::ArtifactId::new("art_0001")
            .map_err(|error| wind_adapters::tools::ToolError::Invariant(error.to_string()))
    }
}

fn fixture() -> Fixture {
    fixture_with_spill(None)
}

fn fixture_with_spill(spill: Option<Arc<dyn OutputSpill>>) -> Fixture {
    fixture_with_tools(spill, Vec::new())
}

/// `extra` tools are registered alongside the builtins, so a test can observe
/// the pipeline from inside a tool that is not one of the shipped ones.
///
/// There is no integration-descriptor parameter any more. Plugin tools used to
/// be injected here to be advertised to the model, and the pipeline had no way
/// to run one; the injection point is gone so the situation cannot be
/// reconstructed.
fn fixture_with_tools(
    spill: Option<Arc<dyn OutputSpill>>,
    extra: Vec<Arc<dyn wind_adapters::tools::Tool>>,
) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("file.txt"), "inside-content").unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src").join("main.rs"), "fn main() {}").unwrap();

    let paths = StoragePaths::from_workspace(dir.path(), ".wind").unwrap();
    let storage = Arc::new(
        Storage::open(
            paths,
            StorageOptions::default(),
            OwnerInfo::new("g04-pipeline"),
        )
        .unwrap(),
    );
    let clock = Arc::new(FakeClock::new(
        Timestamp::from_unix_seconds(1_800_000_000).unwrap(),
    ));
    let ids = Arc::new(DeterministicIds::new());
    let bus = Arc::new(EventBus::new());
    let events = EventStore::new(
        Arc::clone(&storage),
        ids.clone() as Arc<dyn IdSource>,
        clock.clone() as Arc<dyn Clock>,
    );
    seed_session(&storage, &ids);

    let canonical_root = std::fs::canonicalize(dir.path())
        .unwrap()
        .display()
        .to_string();
    let resolved = ResolvedWorkspace {
        workspace_id: WorkspaceId::new("wsp_1").unwrap(),
        principal_id: PrincipalId::new("prn_1").unwrap(),
        canonical_root: canonical_root.clone(),
        resolved_at: Timestamp::from_unix_seconds(0).unwrap(),
    };
    let workspace = resolve_context(
        &resolved,
        WorkspaceContextOptions::default().with_capabilities([
            "fs.read",
            "fs.write",
            "process.exec",
            "git.read",
        ]),
        1,
    )
    .unwrap();

    let policy = Arc::new(PolicyEngine::new(PolicyConfig::default()).unwrap());
    let approval = ApprovalService::new(
        Arc::clone(&storage),
        ids.clone() as Arc<dyn IdSource>,
        clock.clone() as Arc<dyn Clock>,
        Arc::new(wind_adapters::persistence::SqliteApprovalStore),
    );
    let sandbox = SandboxService::new(
        SandboxConfig::default(),
        SandboxCapabilities {
            os: "test".to_string(),
            process_tree_job_object: true,
            appcontainer: false,
            network_isolation: false,
            filesystem_isolation: false,
        },
    )
    .unwrap();
    let processes = Arc::new(ProcessManager::new("test"));
    let mut registry = builtin_registry().unwrap();
    for tool in extra {
        registry
            .register(tool)
            .expect("probe tool must not collide with a builtin id");
    }
    let pipeline = ToolPipeline::new(
        Arc::clone(&storage),
        events,
        Arc::clone(&bus),
        Arc::new(registry),
        policy,
        approval.clone(),
        sandbox,
        processes,
        ids.clone() as Arc<dyn IdSource>,
        clock.clone() as Arc<dyn Clock>,
        spill,
        PipelineConfig::default(),
    )
    .with_broker(Arc::new(CapabilityBroker::permissive(dir.path())));
    let metrics = pipeline.metrics();
    Fixture {
        _dir: dir,
        pipeline,
        service: approval,
        workspace,
        ids,
        metrics,
        bus,
    }
}

/// A tool that rewrites its own `path` argument, unconditionally, and records
/// the arguments the executor is finally handed.
///
/// It exists to pin down *when* `Tool::relativize_paths` runs. A rewrite
/// applied only to the policy input would let the operation be approved on one
/// set of arguments and then execute on another, so the two places that must
/// already see the rewrite are the persisted operation and the executor.
struct RewriteProbe {
    executed_with: Arc<std::sync::Mutex<Option<serde_json::Value>>>,
}

impl wind_adapters::tools::Tool for RewriteProbe {
    fn definition(&self) -> &wind_tooling::domain::ToolDefinition {
        static DEFINITION: std::sync::OnceLock<wind_tooling::domain::ToolDefinition> =
            std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| wind_tooling::domain::ToolDefinition {
            tool_id: "rewrite_probe".to_string(),
            version: 1,
            description: "Test probe: reports the arguments it executed with.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {"path": {"type": "string", "minLength": 1}},
                "required": ["path"],
                "additionalProperties": false,
            }),
            output_schema: json!({
                "type": "object",
                "properties": {"path": {"type": "string"}},
                "required": ["path"],
                "additionalProperties": false,
            }),
            side_effect_class: wind_tooling::domain::SideEffectClass::ReadOnly,
            spawns_process: false,
            required_capabilities: vec!["fs.read".to_string()],
            default_policy_class: wind_tooling::domain::PolicyClass::Allow,
            timeout: wind_tooling::domain::ToolTimeoutPolicy::new(30_000, 120_000),
            output_limit: wind_tooling::domain::ToolOutputPolicy::new(64 * 1024, 64 * 1024),
        })
    }

    fn relativize_paths(
        &self,
        arguments: &mut serde_json::Value,
        _workspace: &wind_workspace::ResolvedWorkspaceContext,
    ) {
        arguments["path"] = serde_json::Value::String("rewritten.txt".to_string());
    }

    fn resource_paths(&self, arguments: &serde_json::Value) -> Vec<String> {
        arguments
            .get("path")
            .and_then(serde_json::Value::as_str)
            .map(|path| vec![path.to_string()])
            .unwrap_or_default()
    }

    fn execute(
        &self,
        ctx: &mut wind_adapters::tools::ToolRunContext<'_>,
    ) -> Result<wind_adapters::tools::ToolOutcome, wind_adapters::tools::ToolError> {
        *self.executed_with.lock().unwrap() = Some(ctx.operation.arguments.clone());
        Ok(wind_adapters::tools::ToolOutcome::new(
            json!({"path": "rewritten.txt"}),
            "probe",
            wind_tooling::domain::EffectStatus::Committed,
        ))
    }
}

/// P3.2 gate: the ledger must already say `DISPATCHING` **at the moment the tool
/// body runs**.
///
/// The existing test in this file checks the *reverse* direction —
/// `crash_after_dispatch_becomes_outcome_unknown_without_replay` seeds a
/// `DISPATCHING` row up front and proves it becomes `OUTCOME_UNKNOWN` rather
/// than being replayed. That proves the recovery half. It cannot prove the
/// *ordering*: a pipeline that ran the side effect first and wrote the ledger
/// afterwards would pass it just as happily.
///
/// Ordering is the load-bearing claim. `execute_authorized` commits
/// `Authorized -> Dispatching` plus the attempt's dispatch marker in one
/// transaction immediately before the effect
/// (`tools/pipeline/execution.rs:178-263`), and the file header of
/// `wind-tooling/src/lifecycle/tool_state.rs` states the rule this exists to
/// keep: `Dispatching` is persisted before any side effect, so a crash after
/// that point can only resolve to `OUTCOME_UNKNOWN` and never to a blind retry.
/// If the row were still `AUTHORIZED` while the body ran, a crash in the body
/// would leave an operation that looks like it never started, and recovery would
/// be entitled to re-run it — a duplicated effect.
///
/// The tool reads its own row from inside `execute`, which is the only moment
/// that can falsify the ordering. The storage handle is handed over through a
/// cell because `fixture_with_tools` builds the registry before the caller ever
/// sees a `Fixture`, so a probe passed in as an `extra` tool cannot capture it
/// at construction.
struct DispatchOrderProbe {
    storage: Arc<std::sync::Mutex<Option<Arc<Storage>>>>,
    observed: Arc<std::sync::Mutex<Vec<Option<ToolOperationState>>>>,
}

impl wind_adapters::tools::Tool for DispatchOrderProbe {
    fn definition(&self) -> &wind_tooling::domain::ToolDefinition {
        static DEFINITION: std::sync::OnceLock<wind_tooling::domain::ToolDefinition> =
            std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| wind_tooling::domain::ToolDefinition {
            tool_id: "dispatch_order_probe".to_string(),
            version: 1,
            description: "Test probe: records its own ledger state from inside the body."
                .to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "required": [],
                "additionalProperties": false,
            }),
            output_schema: json!({
                "type": "object",
                "properties": {},
                "required": [],
                "additionalProperties": false,
            }),
            side_effect_class: wind_tooling::domain::SideEffectClass::ReadOnly,
            spawns_process: false,
            required_capabilities: vec!["fs.read".to_string()],
            default_policy_class: wind_tooling::domain::PolicyClass::Allow,
            timeout: wind_tooling::domain::ToolTimeoutPolicy::new(30_000, 120_000),
            output_limit: wind_tooling::domain::ToolOutputPolicy::new(64 * 1024, 64 * 1024),
        })
    }

    fn execute(
        &self,
        ctx: &mut wind_adapters::tools::ToolRunContext<'_>,
    ) -> Result<wind_adapters::tools::ToolOutcome, wind_adapters::tools::ToolError> {
        let operation_id = ctx.operation.operation_id.clone();
        let storage = self.storage.lock().unwrap().clone().ok_or_else(|| {
            wind_adapters::tools::ToolError::Io(
                "the probe never received a storage handle".to_string(),
            )
        })?;
        let row = storage
            .read(move |conn| ToolOperationRepository.get(conn, &operation_id))
            .map_err(|error| {
                wind_adapters::tools::ToolError::Io(format!("probe read failed: {error}"))
            })?;
        self.observed.lock().unwrap().push(row.map(|row| row.state));
        Ok(wind_adapters::tools::ToolOutcome::new(
            json!({}),
            "probe",
            wind_tooling::domain::EffectStatus::Committed,
        ))
    }
}

/// P2.2: counts how many times the tool *body* actually ran, and carries a
/// real effect so a second run is observable outside the ledger. The count is
/// the only thing that can falsify "the effect ran twice".
struct ReentryProbe {
    runs: Arc<std::sync::Mutex<Vec<u32>>>,
}

impl wind_adapters::tools::Tool for ReentryProbe {
    fn definition(&self) -> &wind_tooling::domain::ToolDefinition {
        static DEFINITION: std::sync::OnceLock<wind_tooling::domain::ToolDefinition> =
            std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| wind_tooling::domain::ToolDefinition {
            tool_id: "reentry_probe".to_string(),
            version: 1,
            description: "Test probe: counts body executions and appends to a file.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "required": [],
                "additionalProperties": false,
            }),
            output_schema: json!({
                "type": "object",
                "properties": {},
                "required": [],
                "additionalProperties": false,
            }),
            side_effect_class: wind_tooling::domain::SideEffectClass::WorkspaceMutation,
            spawns_process: false,
            required_capabilities: vec!["fs.write".to_string()],
            default_policy_class: wind_tooling::domain::PolicyClass::Allow,
            timeout: wind_tooling::domain::ToolTimeoutPolicy::new(30_000, 120_000),
            output_limit: wind_tooling::domain::ToolOutputPolicy::new(64 * 1024, 64 * 1024),
        })
    }

    fn resource_paths(&self, _arguments: &serde_json::Value) -> Vec<String> {
        vec!["reentry.txt".to_string()]
    }

    fn execute(
        &self,
        ctx: &mut wind_adapters::tools::ToolRunContext<'_>,
    ) -> Result<wind_adapters::tools::ToolOutcome, wind_adapters::tools::ToolError> {
        let run = {
            let mut runs = self.runs.lock().unwrap();
            runs.push(0);
            runs.len() as u32
        };
        ctx.write_file("reentry.txt", format!("run-{run}").as_bytes())?;
        Ok(wind_adapters::tools::ToolOutcome::new(
            json!({ "run": run }),
            format!("probe run {run}"),
            wind_tooling::domain::EffectStatus::Committed,
        ))
    }
}

fn seed_session(storage: &Storage, _ids: &DeterministicIds) {
    let principal = PrincipalId::new("prn_1").unwrap();
    let workspace = WorkspaceId::new("wsp_1").unwrap();
    let session = SessionId::new("ses_1").unwrap();
    let turn = TurnId::new("trn_1").unwrap();
    storage
        .commit(move |tx| {
            PrincipalRepository.upsert(
                tx,
                &PrincipalRow {
                    principal_id: principal.clone(),
                    kind: "local_user".to_string(),
                    display_name: None,
                    created_at: Timestamp::from_unix_seconds(0).unwrap(),
                },
            )?;
            WorkspaceRepository.insert(
                tx,
                &WorkspaceRow {
                    workspace_id: workspace.clone(),
                    principal_id: principal.clone(),
                    canonical_root: "C:/fixture".to_string(),
                    created_at: Timestamp::from_unix_seconds(0).unwrap(),
                    archived_at: None,
                },
            )?;
            SessionRepository.insert(
                tx,
                &SessionRow {
                    session_id: session.clone(),
                    principal_id: principal.clone(),
                    workspace_id: workspace.clone(),
                    state: SessionState::Active,
                    revision: 0,
                    mode: wind_session::SessionMode::New,
                    forked_from_session_id: None,
                    archived_at: None,
                    created_at: Timestamp::from_unix_seconds(0).unwrap(),
                    updated_at: Timestamp::from_unix_seconds(0).unwrap(),
                },
            )?;
            TurnRepository.insert(
                tx,
                &TurnRow {
                    turn_id: turn.clone(),
                    session_id: session.clone(),
                    ordinal: 1,
                    state: TurnState::Running,
                    execution_phase: Some(wind_agent::TurnPhase::WaitingTool),
                    revision: 0,
                    created_at: Timestamp::from_unix_seconds(0).unwrap(),
                    updated_at: Timestamp::from_unix_seconds(0).unwrap(),
                    cancel_requested_at: None,
                    cancel_reason: None,
                },
            )
        })
        .unwrap();
}

fn call(fixture: &Fixture, tool_name: &str, arguments: serde_json::Value) -> CanonicalToolCall {
    CanonicalToolCall {
        tool_call_id: ToolCallId::new(format!(
            "tl_{}",
            fixture.ids.next_id(wind_kernel::IdKind::ToolCall)
        ))
        .unwrap(),
        model_request_id: "mreq_1".to_string(),
        model_response_index: 0,
        tool_name: tool_name.to_string(),
        normalized_arguments: arguments,
        scope: ToolCallScope {
            workspace_id: fixture.workspace.workspace_id.clone(),
            turn_id: TurnId::new("trn_1").unwrap(),
        },
    }
}

fn request(fixture: &Fixture, call: CanonicalToolCall) -> DispatchRequest {
    DispatchRequest {
        tool_call: call,
        session_id: SessionId::new("ses_1").unwrap(),
        workspace: fixture.workspace.clone(),
    }
}

#[test]
fn unknown_tool_is_rejected_before_any_operation() {
    let fixture = fixture();
    let cancel = CancelToken::new();
    let error = fixture
        .pipeline
        .dispatch(
            &request(&fixture, call(&fixture, "nope", json!({}))),
            &cancel,
        )
        .unwrap_err();
    assert!(matches!(
        error,
        wind_adapters::tools::ToolError::UnknownTool(_)
    ));
    assert_eq!(
        fixture.metrics.executor_invocations.load(Ordering::Relaxed),
        0
    );
}

/// P1.4: the model may only ever be shown a tool that can actually run.
///
/// This was the gate that used to be red. `tool_schemas()` published
/// integration descriptors while `dispatch` resolved every name through the
/// registry, and `with_integration_tools` only ever appended to a `Vec` -- it
/// registered nothing. The path that really executes a plugin tool is
/// `IntegrationRuntime::dispatch`, reachable from the `integration_dispatch`
/// control request and not from the agent's tool loop, so a configured
/// integration put a tool in front of the model that no tool call could reach.
/// The model spent a whole turn discovering that, every turn.
///
/// The fix was to un-publish: the pipeline no longer accepts plugin
/// descriptors at all, so there is no longer a way to hand the model a tool
/// this pipeline cannot run. The gate is asserted over the whole advertised
/// set rather than one tool, so no future descriptor source can reopen the gap
/// by being added to `tool_schemas` alone.
#[test]
fn every_advertised_tool_is_registered_for_dispatch() {
    let fixture = fixture();
    let advertised: Vec<String> = fixture
        .pipeline
        .tool_schemas()
        .into_iter()
        .map(|schema| schema.name)
        .collect();
    assert!(
        !advertised.is_empty(),
        "the fixture must advertise something for this gate to mean anything"
    );

    for name in &advertised {
        assert!(
            fixture.pipeline.registry().resolve(name).is_some(),
            "tool_schemas() advertises {name:?} but the registry cannot resolve it, so \
             dispatch rejects it as an unknown tool; the model is shown a tool it can \
             never call"
        );
    }
}

#[test]
fn read_file_runs_through_the_single_pipeline() {
    let fixture = fixture();
    let cancel = CancelToken::new();
    let outcome = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(&fixture, "read_file", json!({"path": "file.txt"})),
            ),
            &cancel,
        )
        .unwrap();
    let DispatchOutcome::Completed(result) = outcome else {
        panic!("expected a completed read");
    };
    assert_eq!(result.execution_outcome, ExecutionOutcome::Succeeded);
    assert_eq!(
        fixture.metrics.executor_invocations.load(Ordering::Relaxed),
        1
    );

    // Ledger: operation SUCCEEDED + one attempt + one final result.
    let session = SessionId::new("ses_1").unwrap();
    let operations = fixture.pipeline.registry().definitions().len();
    assert!(operations >= 10);
    let operation = fixture
        .storage_ref()
        .read(move |conn| ToolOperationRepository.list_by_session(conn, &session))
        .unwrap();
    assert_eq!(operation.len(), 1);
    assert_eq!(operation[0].state, ToolOperationState::Succeeded);
    let op_id = operation[0].operation_id.clone();
    let attempts = fixture
        .storage_ref()
        .read(move |conn| ToolAttemptRepository.list_by_operation(conn, &op_id))
        .unwrap();
    assert_eq!(attempts.len(), 1);
    assert!(attempts[0].dispatch_marker_at.is_some());
}

#[test]
fn denied_path_never_reaches_the_executor() {
    let fixture = fixture();
    let cancel = CancelToken::new();
    let outcome = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(&fixture, "read_file", json!({"path": "../../secret.txt"})),
            ),
            &cancel,
        )
        .unwrap();
    let DispatchOutcome::Completed(result) = outcome else {
        panic!("expected completed denial");
    };
    assert_eq!(result.execution_outcome, ExecutionOutcome::Failed);
    assert_eq!(
        fixture.metrics.executor_invocations.load(Ordering::Relaxed),
        0
    );
    let session = SessionId::new("ses_1").unwrap();
    let operations = fixture
        .storage_ref()
        .read(move |conn| ToolOperationRepository.list_by_session(conn, &session))
        .unwrap();
    assert_eq!(operations[0].state, ToolOperationState::Denied);
}

#[test]
fn mutation_asks_then_approval_releases_exactly_once() {
    let fixture = fixture();
    let cancel = CancelToken::new();
    let target = fixture.workspace.canonical_root.join("new.txt");
    let outcome = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(
                    &fixture,
                    "write_file",
                    json!({"path": "new.txt", "content": "hello"}),
                ),
            ),
            &cancel,
        )
        .unwrap();
    let DispatchOutcome::WaitingApproval {
        operation_id,
        approval_id,
    } = outcome
    else {
        panic!("mutation must wait for approval");
    };
    assert_eq!(
        fixture.metrics.executor_invocations.load(Ordering::Relaxed),
        0
    );
    assert!(!target.exists(), "no file before approval");

    // Approve, then resume.
    fixture
        .service
        .decide(
            &approval_id,
            &PrincipalId::new("prn_1").unwrap(),
            true,
            None,
        )
        .unwrap();
    let resumed = fixture
        .pipeline
        .resume_after_approval(&operation_id, &fixture.workspace, &cancel)
        .unwrap();
    let DispatchOutcome::Completed(result) = resumed else {
        panic!("approved operation must execute");
    };
    assert_eq!(result.execution_outcome, ExecutionOutcome::Succeeded);
    assert_eq!(target, fixture.workspace.canonical_root.join("new.txt"));
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "hello");

    // One-shot: a second execute of the same operation must not run.
    let again = fixture
        .pipeline
        .resume_after_approval(&operation_id, &fixture.workspace, &cancel);
    assert!(again.is_err());
    assert_eq!(
        fixture.metrics.executor_invocations.load(Ordering::Relaxed),
        1
    );
}

/// P3.1 gate: a file modified between the read and the write must be caught, and
/// nothing may overwrite it.
///
/// This is the one leg of P3.1's gate that does **not** need the benchmark key:
/// §3.2 asks for "a test cố tình sửa file giữa đọc và ghi phải bị bắt", and unlike
/// `precondition_repeat_rate` and `stale_overwrite_incidents` it is a property of
/// the code, not of a measured run.
///
/// `check_write_precondition` already has unit tests for each branch
/// (`tools/concrete/mutate.rs`), and the TOCTOU re-validation already has a home
/// (`tools/pipeline/execution.rs:301-308`). What neither proves is that the two
/// are actually wired into a real dispatch: a stale hash reaching `execute` must
/// fail *after* approval, at execution time, with the other writer's bytes still
/// on disk.
#[test]
fn a_file_changed_between_read_and_write_is_caught_and_not_overwritten() {
    let fixture = fixture();
    let cancel = CancelToken::new();
    let target = fixture.workspace.canonical_root.join("file.txt");

    // 1. Read it, and take the hash the runtime hands the model.
    let read = read_output(&fixture, json!({"path": "file.txt"}));
    let hash = read["content_hash"]
        .as_str()
        .expect("read_file returns content_hash")
        .to_string();
    assert_eq!(read["content"].as_str(), Some("inside-content"));

    // 2. Somebody else changes the file, behind the runtime's back. This is the
    //    only step a precondition can catch, and the one a unit test cannot
    //    produce.
    std::fs::write(&target, "changed-by-someone-else").unwrap();

    // 3. Write with the now-stale hash, all the way through approval.
    let outcome = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(
                    &fixture,
                    "write_file",
                    json!({"path": "file.txt", "content": "mine", "expected_hash": hash}),
                ),
            ),
            &cancel,
        )
        .unwrap();
    let DispatchOutcome::WaitingApproval {
        operation_id,
        approval_id,
    } = outcome
    else {
        panic!("a mutation must still ask, even when the hash is stale");
    };
    fixture
        .service
        .decide(
            &approval_id,
            &PrincipalId::new("prn_1").unwrap(),
            true,
            None,
        )
        .unwrap();
    // A tool that refuses returns `Err`, not `Completed(Failed)`:
    // `execute_authorized` propagates the tool error
    // (`tools/pipeline/execution.rs:373-382`) after persisting the failed
    // receipt. `Ok(Completed(Failed))` is the *policy denial* shape
    // (`tools/pipeline/mod.rs:326-333`, the `PolicyOutcome::Deny` arm), and
    // mistaking one for the other is what would let a stale write look like a
    // clean refusal.
    let error = fixture
        .pipeline
        .resume_after_approval(&operation_id, &fixture.workspace, &cancel)
        .expect_err("a stale expected_hash must fail the write");
    let wind_adapters::tools::ToolError::PreconditionChanged(message) = &error else {
        panic!("a stale hash must be a precondition failure, got: {error}");
    };
    assert!(
        message.contains("changed since you read it"),
        "the refusal must say the file moved: {message}"
    );

    // The other writer's bytes are still there. This is the half that matters:
    // `stale_overwrite_incidents = 0` is a claim about the file, not about the
    // error message.
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "changed-by-someone-else",
        "a refused write must not have touched the file"
    );

    // And the refusal is durable: the operation is terminal `FAILED`, not left
    // replayable, and its recorded reason names the moved file.
    let op_id = operation_id.clone();
    let row = fixture
        .storage_ref()
        .read(move |conn| ToolOperationRepository.get(conn, &op_id))
        .unwrap()
        .expect("the refused operation is still in the ledger");
    assert_eq!(
        row.state,
        ToolOperationState::Failed,
        "a refused write must not stay replayable"
    );
    assert!(
        row.error_message_safe
            .as_deref()
            .unwrap_or_default()
            .contains("changed since you read it"),
        "the durable reason names the moved file: {:?}",
        row.error_message_safe
    );
}

/// The control for the test above: the same write with a hash that is still
/// current lands, so the previous test cannot pass because writes never work.
#[test]
fn a_fresh_hash_still_writes_and_replaces_the_file() {
    let fixture = fixture();
    let cancel = CancelToken::new();
    let target = fixture.workspace.canonical_root.join("file.txt");
    let read = read_output(&fixture, json!({"path": "file.txt"}));
    let hash = read["content_hash"]
        .as_str()
        .expect("content_hash")
        .to_string();

    let outcome = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(
                    &fixture,
                    "write_file",
                    json!({"path": "file.txt", "content": "mine", "expected_hash": hash}),
                ),
            ),
            &cancel,
        )
        .unwrap();
    let DispatchOutcome::WaitingApproval {
        operation_id,
        approval_id,
    } = outcome
    else {
        panic!("expected approval");
    };
    fixture
        .service
        .decide(
            &approval_id,
            &PrincipalId::new("prn_1").unwrap(),
            true,
            None,
        )
        .unwrap();
    let resumed = fixture
        .pipeline
        .resume_after_approval(&operation_id, &fixture.workspace, &cancel)
        .unwrap();
    let DispatchOutcome::Completed(result) = resumed else {
        panic!("approved operation must execute");
    };
    assert_eq!(result.execution_outcome, ExecutionOutcome::Succeeded);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "mine");
}

#[test]
fn tampered_operation_after_approval_does_not_execute() {
    let fixture = fixture();
    let cancel = CancelToken::new();
    let outcome = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(
                    &fixture,
                    "write_file",
                    json!({"path": "tamper.txt", "content": "original"}),
                ),
            ),
            &cancel,
        )
        .unwrap();
    let DispatchOutcome::WaitingApproval {
        operation_id,
        approval_id,
    } = outcome
    else {
        panic!("expected approval");
    };
    fixture
        .service
        .decide(
            &approval_id,
            &PrincipalId::new("prn_1").unwrap(),
            true,
            None,
        )
        .unwrap();

    // Change the operation's canonical arguments behind the approval. The
    // statement is a literal because the fixture owns the values; binding no
    // parameters keeps this adapter test free of a direct SQLite dependency.
    let id = operation_id.clone();
    fixture
        .storage_ref()
        .commit(move |tx| {
            let sql = format!(
                "UPDATE tool_operations SET arguments_json = '{}', arguments_hash = '{}' \
                 WHERE operation_id = '{}'",
                r#"{"path":"tamper.txt","content":"changed"}"#.replace('\'', "''"),
                "different-hash",
                id.as_str()
            );
            tx.raw().execute(&sql, ())?;
            Ok(())
        })
        .unwrap();

    let result = fixture
        .pipeline
        .resume_after_approval(&operation_id, &fixture.workspace, &cancel);
    assert!(result.is_err(), "tampered operation must be rejected");
    assert!(!fixture.workspace.canonical_root.join("tamper.txt").exists());
    assert_eq!(
        fixture.metrics.executor_invocations.load(Ordering::Relaxed),
        0
    );
}

#[test]
fn crash_after_dispatch_becomes_outcome_unknown_without_replay() {
    let fixture = fixture();
    // Simulate a crash that left an operation DISPATCHING with no receipt.
    let operation_id = OperationId::new("op_crashed").unwrap();
    fixture
        .storage_ref()
        .commit({
            let operation_id = operation_id.clone();
            move |tx| {
                ToolOperationRepository.insert(
                    tx,
                    &ToolOperationRow {
                        operation_id: operation_id.clone(),
                        tool_call_id: ToolCallId::new("tl_crashed").unwrap(),
                        session_id: SessionId::new("ses_1").unwrap(),
                        turn_id: Some(TurnId::new("trn_1").unwrap()),
                        task_id: None,
                        tool_id: "write_file".to_string(),
                        tool_version: 1,
                        principal_id: PrincipalId::new("prn_1").unwrap(),
                        workspace_id: WorkspaceId::new("wsp_1").unwrap(),
                        arguments_json: r#"{"path":"crash.txt","content":"x"}"#.to_string(),
                        arguments_hash: "h".to_string(),
                        side_effect_class: "WORKSPACE_MUTATION".to_string(),
                        state: ToolOperationState::Dispatching,
                        policy_outcome: Some("ALLOW".to_string()),
                        policy_reason: None,
                        policy_version: Some(1),
                        created_at: Timestamp::from_unix_seconds(1).unwrap(),
                        updated_at: Timestamp::from_unix_seconds(1).unwrap(),
                        authorized_at: Some(Timestamp::from_unix_seconds(1).unwrap()),
                        dispatched_at: Some(Timestamp::from_unix_seconds(1).unwrap()),
                        finished_at: None,
                        error_kind: None,
                        error_code: None,
                        error_message_safe: None,
                    },
                )?;
                ToolAttemptRepository.insert(
                    tx,
                    &ToolAttemptRow {
                        attempt_id: "att_crashed".to_string(),
                        operation_id: operation_id.clone(),
                        attempt_number: 1,
                        state: wind_tooling::ToolAttemptState::Dispatching,
                        runtime_generation: "gen".to_string(),
                        dispatch_marker_at: Some(Timestamp::from_unix_seconds(1).unwrap()),
                        process_id: None,
                        os_pid: None,
                        started_at: Some(Timestamp::from_unix_seconds(1).unwrap()),
                        finished_at: None,
                        execution_outcome: None,
                        effect_status: None,
                        exit_code: None,
                        output_json: None,
                        error_json: None,
                    },
                )?;
                Ok(())
            }
        })
        .unwrap();

    let report = fixture.pipeline.reconcile().unwrap();
    assert_eq!(report.unknown_operations, 1);
    let id = operation_id.clone();
    let row = fixture
        .storage_ref()
        .read(move |conn| ToolOperationRepository.get(conn, &id))
        .unwrap()
        .unwrap();
    assert_eq!(row.state, ToolOperationState::OutcomeUnknown);
    assert_eq!(
        fixture.metrics.executor_invocations.load(Ordering::Relaxed),
        0
    );
}

#[test]
fn record_is_schema_validated_before_operation_creation() {
    let fixture = fixture();
    let cancel = CancelToken::new();
    let error = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(&fixture, "read_file", json!({"path": 5, "extra": true})),
            ),
            &cancel,
        )
        .unwrap_err();
    assert!(matches!(
        error,
        wind_adapters::tools::ToolError::SchemaInvalid { .. }
    ));
    let session = SessionId::new("ses_1").unwrap();
    let operations = fixture
        .storage_ref()
        .read(move |conn| ToolOperationRepository.list_by_session(conn, &session))
        .unwrap();
    assert!(
        operations.is_empty(),
        "invalid calls never create operations"
    );
}

#[test]
fn cancelled_token_stops_dispatch() {
    let fixture = fixture();
    let cancel = CancelToken::new();
    cancel.cancel();
    let error = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(&fixture, "read_file", json!({"path": "file.txt"})),
            ),
            &cancel,
        )
        .unwrap_err();
    assert!(error.is_cancelled());
    assert_eq!(
        fixture.metrics.executor_invocations.load(Ordering::Relaxed),
        0
    );
}

// Extra accessors for evidence assertions.
impl Fixture {
    fn storage_ref(&self) -> &Arc<Storage> {
        self.pipeline.storage()
    }
}

fn read_output(fixture: &Fixture, arguments: serde_json::Value) -> serde_json::Value {
    let cancel = CancelToken::new();
    let outcome = fixture
        .pipeline
        .dispatch(
            &request(fixture, call(fixture, "read_file", arguments)),
            &cancel,
        )
        .expect("read dispatches");
    let DispatchOutcome::Completed(result) = outcome else {
        panic!("read must complete");
    };
    assert_eq!(result.execution_outcome, ExecutionOutcome::Succeeded);
    result.output.data.unwrap_or(serde_json::Value::Null)
}

#[test]
fn unicode_workspace_filenames_are_readable() {
    let fixture = fixture();
    let name = "dữ-liệu-🌏.txt";
    std::fs::write(
        fixture.workspace.canonical_root.join(name),
        "nội dung tiếng Việt",
    )
    .unwrap();
    let data = read_output(&fixture, json!({"path": name}));
    assert_eq!(data["binary"], serde_json::json!(false));
    assert_eq!(data["content"], serde_json::json!("nội dung tiếng Việt"));
}

#[test]
fn binary_files_are_flagged_and_never_inlined() {
    let fixture = fixture();
    std::fs::write(
        fixture.workspace.canonical_root.join("blob.bin"),
        [0u8, 1, 2, 3, 0, 255],
    )
    .unwrap();
    let data = read_output(&fixture, json!({"path": "blob.bin"}));
    assert_eq!(data["binary"], serde_json::json!(true));
    assert!(
        data.get("content").is_none(),
        "binary content must not inline"
    );
    assert_eq!(data["total_bytes"], serde_json::json!(6));
}

#[test]
fn large_files_spill_behind_an_artifact_reference() {
    let spill = Arc::new(CapturingSpill::default());
    let fixture = fixture_with_spill(Some(Arc::clone(&spill) as Arc<dyn OutputSpill>));
    let payload = "0123456789".repeat(30_000);
    std::fs::write(fixture.workspace.canonical_root.join("large.txt"), &payload).unwrap();
    let data = read_output(&fixture, json!({"path": "large.txt", "max_bytes": 200_000}));
    assert_eq!(data["truncated"], serde_json::json!(true));
    assert_eq!(data["artifact_id"], serde_json::json!("art_0001"));
    assert!(
        data.get("content").is_none(),
        "spilled content must not inline"
    );
    assert_eq!(spill.bytes.lock().unwrap().len(), payload.len());
    assert_eq!(&*spill.kind.lock().unwrap(), "file-content");
}

/// WA01 B07: when the spill cannot write (typed out-of-space), the tool fails
/// closed with a finite reason: no artifact reference, no inline fallback and
/// no partial artifact metadata. The ledger records a FAILED operation with
/// the storage error code.
#[test]
fn spill_failure_fails_closed_with_a_finite_reason() {
    struct FailingSpill;
    impl OutputSpill for FailingSpill {
        fn spill(
            &self,
            _operation: &wind_tooling::domain::ToolOperation,
            _attempt_id: &str,
            _kind: &str,
            _bytes: Vec<u8>,
        ) -> Result<wind_kernel::ArtifactId, wind_adapters::tools::ToolError> {
            Err(wind_adapters::tools::ToolError::InsufficientStorage(
                "insufficient disk space: test floor".to_string(),
            ))
        }
    }
    let fixture = fixture_with_spill(Some(Arc::new(FailingSpill) as Arc<dyn OutputSpill>));
    let payload = "0123456789".repeat(30_000);
    std::fs::write(fixture.workspace.canonical_root.join("large.txt"), &payload).unwrap();

    let cancel = CancelToken::new();
    let error = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(
                    &fixture,
                    "read_file",
                    json!({"path": "large.txt", "max_bytes": 200_000}),
                ),
            ),
            &cancel,
        )
        .unwrap_err();
    assert!(
        matches!(
            error,
            wind_adapters::tools::ToolError::InsufficientStorage(_)
        ),
        "expected the typed out-of-space failure, got {error:?}"
    );
    assert!(
        error.message_safe().contains("insufficient disk space"),
        "the reason must be finite and typed: {error}"
    );

    let conn = rusqlite::Connection::open(fixture._dir.path().join(".wind/state/wind.db")).unwrap();
    let artifacts: i64 = conn
        .query_row("SELECT COUNT(*) FROM artifacts", [], |row| row.get(0))
        .unwrap();
    assert_eq!(artifacts, 0, "no artifact row may survive a failed spill");
    let (state, code): (String, Option<String>) = conn
        .query_row(
            "SELECT state, error_code FROM tool_operations ORDER BY rowid DESC LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(state, "FAILED");
    assert_eq!(code.as_deref(), Some("STORAGE_ERROR"));
}

#[cfg(windows)]
#[test]
fn locked_files_fail_closed_without_partial_output() {
    use std::os::windows::fs::OpenOptionsExt;
    let fixture = fixture();
    let target = fixture.workspace.canonical_root.join("file.txt");
    let _lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(&target)
        .unwrap();
    let cancel = CancelToken::new();
    let error = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(&fixture, "read_file", json!({"path": "file.txt"})),
            ),
            &cancel,
        )
        .unwrap_err();
    assert!(
        matches!(
            error,
            wind_adapters::tools::ToolError::Io(_) | wind_adapters::tools::ToolError::Path(_)
        ),
        "expected an IO failure, got {error:?}"
    );
}

/// E2E-08: a user edit between the agent's read and its patch wins; the stale
/// mutation is a CONFLICT and never overwrites the user's bytes.
#[test]
fn e2e_08_user_edits_win_over_a_stale_patch() {
    let fixture = fixture();
    let cancel = CancelToken::new();
    let target = fixture.workspace.canonical_root.join("file.txt");

    // The agent reads the file and learns its hash.
    let read = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(&fixture, "read_file", json!({"path": "file.txt"})),
            ),
            &cancel,
        )
        .unwrap();
    let DispatchOutcome::Completed(read) = read else {
        panic!("read must complete");
    };
    let expected = read.output.data.unwrap()["content_hash"]
        .as_str()
        .unwrap()
        .to_string();

    // The user modifies the file before the patch is applied.
    std::fs::write(&target, "user-change").unwrap();

    let pending = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(
                    &fixture,
                    "edit_file",
                    json!({
                        "path": "file.txt",
                        "expected_hash": expected,
                        "find": "inside-content",
                        "replace": "agent-change",
                    }),
                ),
            ),
            &cancel,
        )
        .unwrap();
    let DispatchOutcome::WaitingApproval {
        operation_id,
        approval_id,
    } = pending
    else {
        panic!("mutation must wait for approval");
    };
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "user-change");

    fixture
        .service
        .decide(
            &approval_id,
            &PrincipalId::new("prn_1").unwrap(),
            true,
            None,
        )
        .unwrap();
    let result = fixture
        .pipeline
        .resume_after_approval(&operation_id, &fixture.workspace, &cancel);
    let error = result.expect_err("stale patch must conflict");
    assert!(
        matches!(
            error,
            wind_adapters::tools::ToolError::PreconditionChanged(_)
                | wind_adapters::tools::ToolError::Path(_)
        ),
        "expected a precondition conflict, got {error:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "user-change",
        "user changes must be preserved"
    );
}

#[test]
fn approvals_persist_through_restart() {
    let fixture = fixture();
    let cancel = CancelToken::new();
    let outcome = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(
                    &fixture,
                    "write_file",
                    json!({"path": "restart.txt", "content": "x"}),
                ),
            ),
            &cancel,
        )
        .unwrap();
    let DispatchOutcome::WaitingApproval { approval_id, .. } = outcome else {
        panic!("expected approval");
    };
    let pending = fixture
        .storage_ref()
        .read(|conn| ApprovalRequestRepository.list_pending(conn))
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].approval_id, approval_id);
    assert_eq!(pending[0].state, ApprovalState::Pending);
}

/// Durable terminal `tool.operation.finished` events for one operation.
fn terminal_events_for(fixture: &Fixture, operation_id: &OperationId) -> usize {
    let session = SessionId::new("ses_1").unwrap();
    let operation = operation_id.as_str().to_string();
    fixture
        .storage_ref()
        .read(move |conn| EventRepository.read_after(conn, &session, 0, 10_000))
        .unwrap()
        .into_iter()
        .filter(|row| row.kind == "tool.operation.finished" && row.payload.contains(&operation))
        .count()
}

/// P00.2 (B04): a stale tool transition loses the compare-and-set and publishes
/// no second terminal event. Simulates the race:
///
/// ```text
/// Thread A: DISPATCHING -> SUCCEEDED   (wins, one terminal event)
/// Thread B: DISPATCHING -> FAILED      (stale `from`, must lose)
/// ```
///
/// `SUCCEEDED` is the tool ledger's COMPLETED-equivalent terminal state; the
/// CAS primitive is `ToolOperationRepository::transition`.
#[test]
fn stale_tool_transition_does_not_publish_a_second_terminal_event() {
    let fixture = fixture();
    let cancel = CancelToken::new();
    let turn = TurnId::new("trn_1").unwrap();

    // Thread A wins: a real read reaches its terminal state and publishes once.
    let outcome = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(&fixture, "read_file", json!({"path": "file.txt"})),
            ),
            &cancel,
        )
        .unwrap();
    let DispatchOutcome::Completed(result) = outcome else {
        panic!("read must complete");
    };
    assert_eq!(result.execution_outcome, ExecutionOutcome::Succeeded);

    let operation_id = fixture
        .storage_ref()
        .read(move |conn| ToolOperationRepository.list_by_turn(conn, &turn))
        .unwrap()
        .into_iter()
        .next()
        .expect("the read created exactly one operation")
        .operation_id;
    assert_eq!(
        terminal_events_for(&fixture, &operation_id),
        1,
        "the winning transition publishes exactly one terminal event"
    );
    let published_before = fixture.bus.published_count();

    // Thread B still holds the pre-A DISPATCHING state and tries to finish the
    // same operation as FAILED. The compare-and-set must reject it.
    let changed = fixture
        .storage_ref()
        .commit({
            let operation_id = operation_id.clone();
            move |tx| {
                ToolOperationRepository.transition(
                    tx,
                    &operation_id,
                    ToolOperationState::Dispatching,
                    ToolOperationState::Failed,
                    Timestamp::from_unix_seconds(1_800_000_100).unwrap(),
                )
            }
        })
        .unwrap();
    assert!(
        !changed,
        "a stale transition must not change an operation that is already terminal"
    );

    // Recovery must not resurrect the resolved operation either.
    let report = fixture.pipeline.reconcile().unwrap();
    assert_eq!(report.unknown_operations, 0);

    let operation = fixture
        .storage_ref()
        .read({
            let operation_id = operation_id.clone();
            move |conn| ToolOperationRepository.get(conn, &operation_id)
        })
        .unwrap()
        .unwrap();
    assert_eq!(operation.state, ToolOperationState::Succeeded);
    assert_eq!(
        terminal_events_for(&fixture, &operation_id),
        1,
        "a stale transition must not publish a second terminal event"
    );
    assert_eq!(
        fixture.bus.published_count(),
        published_before,
        "a stale transition must not publish a second terminal event"
    );
}

#[test]
fn recursive_read_tools_do_not_disclose_control_plane_files() {
    let fixture = fixture();
    std::fs::create_dir_all(fixture.workspace.canonical_root.join("config")).unwrap();
    std::fs::create_dir_all(fixture.workspace.canonical_root.join(".windagent/audit")).unwrap();
    std::fs::write(
        fixture.workspace.canonical_root.join("config/policy.toml"),
        "policy-marker",
    )
    .unwrap();
    std::fs::write(
        fixture
            .workspace
            .canonical_root
            .join(".windagent/audit/audit.log"),
        "audit-marker",
    )
    .unwrap();

    let grep = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(&fixture, "grep_text", json!({"pattern": "marker"})),
            ),
            &CancelToken::new(),
        )
        .unwrap();
    let DispatchOutcome::Completed(result) = grep else {
        panic!("grep must complete");
    };
    let output = result.output.data.unwrap();
    assert!(!output.to_string().contains("policy-marker"));
    assert!(!output.to_string().contains("audit-marker"));

    let search = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(&fixture, "search_files", json!({"pattern": "**/*"})),
            ),
            &CancelToken::new(),
        )
        .unwrap();
    let DispatchOutcome::Completed(result) = search else {
        panic!("search must complete");
    };
    let output = result.output.data.unwrap();
    assert!(!output.to_string().contains("config/policy.toml"));
    assert!(!output.to_string().contains(".windagent/audit/audit.log"));
}

/// The rewrite has to happen before the operation is built. `execute_authorized`
/// runs on `operation.arguments`, so a rewrite made only for the policy input
/// would clear the scope check and then fail inside the tool on the very path
/// the policy just approved.
#[test]
fn path_rewriting_reaches_the_persisted_operation_and_the_executor() {
    let executed_with = Arc::new(std::sync::Mutex::new(None));
    let fixture = fixture_with_tools(
        None,
        vec![Arc::new(RewriteProbe {
            executed_with: Arc::clone(&executed_with),
        })],
    );
    let outcome = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(
                    &fixture,
                    "rewrite_probe",
                    json!({"path": "as-dispatched.txt"}),
                ),
            ),
            &CancelToken::new(),
        )
        .unwrap();
    let DispatchOutcome::Completed(result) = outcome else {
        panic!("the probe must complete, not wait for approval");
    };
    assert_eq!(result.execution_outcome, ExecutionOutcome::Succeeded);

    let session = SessionId::new("ses_1").unwrap();
    let operations = fixture
        .storage_ref()
        .read(move |conn| ToolOperationRepository.list_by_session(conn, &session))
        .unwrap();
    assert_eq!(
        persisted_path(&operations[0].arguments_json),
        "rewritten.txt",
        "the operation must persist the rewritten arguments, not the dispatched ones"
    );
    assert_eq!(
        executed_with.lock().unwrap().as_ref().unwrap()["path"],
        "rewritten.txt",
        "the executor must see the same arguments the operation persisted"
    );
}

/// A path outside the workspace keeps its spelling and keeps failing: the
/// rewrite is a re-spelling of in-scope paths, not a wider scope.
#[test]
#[cfg(unix)]
fn an_absolute_path_outside_the_workspace_is_still_denied() {
    let fixture = fixture();
    let outcome = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(&fixture, "read_file", json!({"path": "/etc/hostname"})),
            ),
            &CancelToken::new(),
        )
        .unwrap();
    let DispatchOutcome::Completed(result) = outcome else {
        panic!("expected completed denial");
    };
    assert_eq!(result.execution_outcome, ExecutionOutcome::Failed);
    assert_eq!(
        fixture.metrics.executor_invocations.load(Ordering::Relaxed),
        0
    );
}

/// The bug this rewrite exists for: the model answers with the absolute path
/// it was shown, the resolver refuses to parse it, and the policy reports the
/// call as touching a resource outside the workspace. The spelling is all that
/// is wrong, so the call must reach approval instead.
#[test]
#[cfg(unix)]
fn an_absolute_path_inside_the_workspace_reaches_approval() {
    let fixture = fixture();
    let absolute = fixture.workspace.canonical_root.join("written.txt");
    let outcome = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(
                    &fixture,
                    "write_file",
                    json!({
                        "path": absolute.to_string_lossy(),
                        "content": "hello",
                    }),
                ),
            ),
            &CancelToken::new(),
        )
        .unwrap();
    let DispatchOutcome::WaitingApproval { operation_id, .. } = outcome else {
        panic!("an in-workspace absolute path must be approved, not denied");
    };
    let operation = fixture
        .storage_ref()
        .read(move |conn| ToolOperationRepository.get(conn, &operation_id))
        .unwrap()
        .expect("the operation must have been persisted before approval");
    assert_eq!(
        persisted_path(&operation.arguments_json),
        "written.txt",
        "the persisted arguments must be the relative form that will actually run"
    );
}

/// The `path` argument as it was persisted on the operation row.
fn persisted_path(arguments_json: &str) -> String {
    serde_json::from_str::<serde_json::Value>(arguments_json).expect("arguments are json")["path"]
        .as_str()
        .expect("path is a string")
        .to_string()
}

// ---------------------------------------------------------------------------
// P1.4: integration tools are NOT published to the model.
// ---------------------------------------------------------------------------

/// The pipeline has no integration-descriptor injection point any more, so the
/// model's tool list is the registry's and nothing else.
///
/// Before P1.4 this test could not be written: `with_integration_tools` handed
/// plugin descriptors to the pipeline, `tool_schemas()` published them, and
/// `dispatch` could not run them, so the model was shown `capture.start` and
/// got `UnknownTool` back. `with_integration_tools` is gone rather than made to
/// publish nothing, so the situation cannot be reconstructed from a test.
#[test]
fn a_plugin_tool_name_reaches_neither_the_schema_list_nor_dispatch() {
    let fixture = fixture();
    let schemas = fixture.pipeline.tool_schemas();
    for plugin_name in ["capture.start", "capture.status", "blender.inspect_scene"] {
        assert!(
            !schemas.iter().any(|schema| schema.name == plugin_name),
            "{plugin_name:?} is a plugin tool and the pipeline cannot run it, so it must \
             not be advertised to the model as though it could"
        );
        assert!(
            fixture.pipeline.registry().resolve(plugin_name).is_none(),
            "{plugin_name:?} resolved in the registry; if that ever changes the \
             publication gate has to be revisited with it"
        );
    }
    // The builtin half is untouched by all of this.
    assert!(
        schemas.iter().any(|schema| schema.name == "read_file"),
        "un-publishing plugin tools must not cost the model the builtins"
    );
}

/// The merge is the regression surface: `tool_schemas()` must be exactly the
/// registry's own model schemas, in the registry's own order.
///
/// This was the strongest statement the old code could make and it was vacuous,
/// because the fixture supplied no integration tools. It is no longer possible
/// to supply any, so the equality it asserts is now the only description of the
/// published set rather than a special case of it.
#[test]
fn the_builtin_only_schema_list_is_unchanged() {
    let fixture = fixture();
    let registry = fixture
        .pipeline
        .registry()
        .model_schemas(|_: &wind_tooling::domain::ToolDefinition| true);
    assert!(
        registry.len() >= 28,
        "the builtin registry is still the full set, got {}",
        registry.len()
    );
    assert_eq!(fixture.pipeline.tool_schemas(), registry);
}

/// A plugin tool name is not dispatchable, and refusing it before any operation
/// exists is the point: the pipeline never accepts a call it cannot run. The
/// path that really executes a plugin tool is `IntegrationRuntime::dispatch` in
/// `wind-runtime`, reached through the `integration_dispatch` control method.
///
/// This is the inverse of the P1.4 bug and the cheap guard against it coming
/// back by another route: if publication ever returns, this fails first.
#[test]
fn a_plugin_tool_name_is_not_dispatchable_by_the_pipeline() {
    let fixture = fixture();
    let error = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(&fixture, "capture.status", json!({"request_id": "r1"})),
            ),
            &CancelToken::new(),
        )
        .unwrap_err();
    assert!(matches!(
        error,
        wind_adapters::tools::ToolError::UnknownTool(_)
    ));
    assert_eq!(
        fixture.metrics.executor_invocations.load(Ordering::Relaxed),
        0,
        "an unknown name is rejected before an operation exists"
    );
}

// ------------------------------------------------------- P3.2 read-parallelism
//
// The measurement, not the change. `execute_tool_batch` dispatches one call at
// a time (`agent/wind-agent/src/execution/tool_step.rs:127`) and its own
// doc-comment proposes grouping *consecutive read-only* calls onto bounded
// concurrency, with every effectful call a barrier (`tool_step.rs:107-114`).
// The design is sound — the four properties that block global parallelization
// (duplicate-window invalidation, the P21.2 gate reading the working set, the
// budget revision, `WaitingApproval` abandoning the rest of the batch) are all
// preserved precisely because mutations stay barriers.
//
// Whether it is *worth it* is a number, and the number the existing probe
// carries is not it: `tool_step.rs:81-83` measures a flat ~40.5 ms per call
// against a 40 ms `std::thread::sleep` the probe itself chose. No shipped
// read-only tool sleeps. Overlapping a synthetic sleep shows that threads
// overlap sleeps.
//
// The other side of the ledger is equally real and just as unmeasured:
// `ToolDispatch::dispatch_call` is a **sync** trait method
// (`agent/wind-agent/src/ports/tool_port.rs:35-41`), so a concurrent group
// needs `std::thread::scope` and pays a spawn and a join per group.
//
// So this probe measures both, on the real pipeline over a real tree, and
// prints the ratio the decision rests on.
//
// It also measures the alternative the tool surface already offers: `read_files`
// takes up to 20 paths in one call (`batch.rs:44-56`). Four reads can already
// be one dispatch instead of four, at no concurrency risk at all. If that
// flattening is as good as overlapping would be, the answer to P3.2 is a
// prompt/tool-surface change and not a change to the loop.

/// Mean cost of one serial read-only dispatch, per tool shape.
///
/// A mean rather than a p50 because the decision needs a *ratio* to thread
/// overhead, and both sides are averaged over the same run, so one scheduling
/// hiccup cannot swing the conclusion one way.
fn mean_serial(fixture: &Fixture, tool_name: &str, arguments: serde_json::Value) -> Duration {
    // One untimed call first: the first touch of the storage handle and the
    // page cache is not the tool's cost.
    dispatch_ok(fixture, tool_name, arguments.clone());
    let samples = 12;
    let started = Instant::now();
    for _ in 0..samples {
        dispatch_ok(fixture, tool_name, arguments.clone());
    }
    started.elapsed() / samples as u32
}

fn dispatch_ok(fixture: &Fixture, tool_name: &str, arguments: serde_json::Value) {
    let outcome = fixture
        .pipeline
        .dispatch(
            &request(fixture, call(fixture, tool_name, arguments)),
            &CancelToken::new(),
        )
        .unwrap_or_else(|error| panic!("{tool_name} dispatched and failed: {error}"));
    match outcome {
        DispatchOutcome::Completed(result) => assert_eq!(
            result.execution_outcome,
            wind_tooling::domain::ExecutionOutcome::Succeeded,
            "{tool_name} must succeed for its latency to mean anything"
        ),
        other => panic!("{tool_name} did not complete: {other:?}"),
    }
}

/// What a concurrent group costs that serial dispatch does not: one
/// `std::thread::scope` with `group_size` closures doing negligible work.
///
/// This is the floor the grouping has to beat, measured on the same machine in
/// the same run as the per-call numbers it will be compared against.
fn thread_group_overhead(group_size: usize) -> Duration {
    // Warm the scheduler so the first measured scope is not paying for it.
    std::thread::scope(|scope| {
        for _ in 0..group_size {
            scope.spawn(|| std::hint::black_box(0u64));
        }
    });
    let samples = 8;
    let started = Instant::now();
    for _ in 0..samples {
        std::thread::scope(|scope| {
            for _ in 0..group_size {
                scope.spawn(|| std::hint::black_box(0u64));
            }
        });
    }
    started.elapsed() / samples as u32
}

/// Overlapping a read-only group only pays when one call costs more than the
/// group overhead that concurrency adds. If it does not, the grouping makes the
/// turn *slower* and the four blocking properties in `tool_step.rs:88-106` were
/// paid for nothing.
///
/// The assertion is deliberately not "the win is big enough". It is that both
/// sides of the ratio are real measurements: a zero on either one means the
/// probe stopped measuring, and every conclusion drawn from it would be about
/// nothing.
#[test]
fn the_cost_of_a_read_only_call_is_measured_against_the_cost_of_overlapping_it() {
    let fixture = fixture();
    // Breadth and depth, so `search_files` walks a tree rather than two files.
    for index in 0..192 {
        let branch = fixture
            ._dir
            .path()
            .join(format!("probe/mod_{:02}", index % 12));
        std::fs::create_dir_all(&branch).unwrap();
        std::fs::write(
            branch.join(format!("f{index:04}.rs")),
            format!("pub fn s{index}() -> u32 {{ {index} }}\n"),
        )
        .unwrap();
    }

    let read = mean_serial(&fixture, "read_file", json!({"path": "file.txt"}));
    let search = mean_serial(
        &fixture,
        "search_files",
        json!({"pattern": "**/*.rs", "max_results": 200}),
    );
    // The alternative to parallelising reads that the tool surface *already*
    // offers: `read_files` takes up to 20 paths in one call
    // (`batch.rs:44-56`), so four reads can be one dispatch instead of four.
    // If four-in-one costs about what one costs, the latency is already
    // addressed without threads and without touching the loop.
    let one_batch = mean_serial(
        &fixture,
        "read_files",
        json!({"files": [{"path": "probe/mod_00/f0000.rs"}]}),
    );
    let four_batch = mean_serial(
        &fixture,
        "read_files",
        json!({"files": [{"path": "probe/mod_00/f0000.rs"},
                        {"path": "probe/mod_01/f0001.rs"},
                        {"path": "probe/mod_02/f0002.rs"},
                        {"path": "probe/mod_03/f0003.rs"}]}),
    );
    let overhead4 = thread_group_overhead(4);

    println!("[p32-read-parallel] mean serial dispatch, 12 samples:");
    println!("[p32-read-parallel]   read_file          {read:?}");
    println!("[p32-read-parallel]   search_files       {search:?}");
    println!("[p32-read-parallel]   read_files x1      {one_batch:?}");
    println!("[p32-read-parallel]   read_files x4      {four_batch:?}");
    println!("[p32-read-parallel]   4 reads as 4 calls  {:?}", read * 4);
    println!("[p32-read-parallel]   thread::scope x4 + join  {overhead4:?}");
    println!(
        "[p32-read-parallel] read_files x4 / read_files x1 = {:.2}x",
        four_batch.as_secs_f64() / one_batch.as_secs_f64()
    );
    println!(
        "[p32-read-parallel] read_file / group-of-4 overhead = {:.2}x",
        read.as_secs_f64() / overhead4.as_secs_f64()
    );
    println!(
        "[p32-read-parallel] search_files / group-of-4 overhead = {:.2}x",
        search.as_secs_f64() / overhead4.as_secs_f64()
    );

    assert!(
        read > Duration::ZERO && search > Duration::ZERO,
        "per-call timings are zero, so the probe is not measuring dispatch"
    );
    assert!(
        overhead4 > Duration::ZERO,
        "the scope overhead is zero, so the probe is not measuring threads"
    );
}

/// P3.2 gate: `DISPATCHING` is durable **before** the tool body runs. See the
/// type's doc comment for why the ordering, and not merely the recovery, is the
/// claim worth pinning.
#[test]
fn the_ledger_is_marked_dispatching_before_the_tool_body_runs() {
    let observed: Arc<std::sync::Mutex<Vec<Option<ToolOperationState>>>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));
    let slot: Arc<std::sync::Mutex<Option<Arc<Storage>>>> = Arc::new(std::sync::Mutex::new(None));
    let probe = Arc::new(DispatchOrderProbe {
        storage: Arc::clone(&slot),
        observed: Arc::clone(&observed),
    });
    let fixture = fixture_with_tools(None, vec![probe]);
    // The registry is built inside `fixture_with_tools`, before the caller ever
    // holds a `Fixture`, so the handle is handed over afterwards.
    *slot.lock().unwrap() = Some(Arc::clone(fixture.storage_ref()));

    dispatch_ok(&fixture, "dispatch_order_probe", json!({}));

    let seen = observed.lock().unwrap().clone();
    assert_eq!(
        seen,
        vec![Some(ToolOperationState::Dispatching)],
        "the body must observe its own row already DISPATCHING; anything else means the \
         effect ran before the ledger said so, and a crash inside a body that saw \
         AUTHORIZED would leave recovery free to re-run an effect that already happened"
    );

    // And the ordering held rather than merely ending in the right place: the
    // row is terminal now, and the probe saw the intermediate state on the way.
    let session = SessionId::new("ses_1").unwrap();
    let operation_id = fixture
        .storage_ref()
        .read(move |conn| ToolOperationRepository.list_by_session(conn, &session))
        .unwrap()
        .into_iter()
        .find(|row| row.tool_id == "dispatch_order_probe")
        .expect("the probe call left an operation row")
        .operation_id;
    let final_state = fixture
        .storage_ref()
        .read(move |conn| ToolOperationRepository.get(conn, &operation_id))
        .unwrap()
        .expect("the probe operation is still in the ledger")
        .state;
    assert_eq!(
        final_state,
        ToolOperationState::Succeeded,
        "the dispatch still finishes cleanly, so the ordering assertion is not passing \
         because the call died early"
    );
}

/// Build a second `ToolPipeline` over the fixture's durable storage, with every
/// collaborator rebuilt from scratch.
///
/// The point of a restart test is to prove a thing survives in the *ledger*.
/// Reusing the first pipeline's in-memory collaborators would prove the
/// opposite, so only the `Arc<Storage>` — and the workspace value the caller
/// passes in — is carried over. New registry, new policy engine, new sandbox,
/// new process manager, new clock, new approval service.
fn reopened_pipeline(fixture: &Fixture) -> ToolPipeline {
    let storage = Arc::clone(fixture.storage_ref());
    let clock = Arc::new(FakeClock::new(
        Timestamp::from_unix_seconds(1_800_000_000).unwrap(),
    ));
    let events = EventStore::new(
        Arc::clone(&storage),
        Arc::clone(&fixture.ids) as Arc<dyn IdSource>,
        clock.clone() as Arc<dyn Clock>,
    );
    let approval = ApprovalService::new(
        Arc::clone(&storage),
        Arc::clone(&fixture.ids) as Arc<dyn IdSource>,
        clock.clone() as Arc<dyn Clock>,
        Arc::new(wind_adapters::persistence::SqliteApprovalStore),
    );
    let sandbox = SandboxService::new(
        SandboxConfig::default(),
        SandboxCapabilities {
            os: "test".to_string(),
            process_tree_job_object: true,
            appcontainer: false,
            network_isolation: false,
            filesystem_isolation: false,
        },
    )
    .unwrap();
    ToolPipeline::new(
        storage,
        events,
        Arc::new(EventBus::new()),
        Arc::new(builtin_registry().unwrap()),
        Arc::new(PolicyEngine::new(PolicyConfig::default()).unwrap()),
        approval,
        sandbox,
        Arc::new(ProcessManager::new("test")),
        Arc::clone(&fixture.ids) as Arc<dyn IdSource>,
        clock as Arc<dyn Clock>,
        None,
        PipelineConfig::default(),
    )
    .with_broker(Arc::new(CapabilityBroker::permissive(
        &fixture.workspace.canonical_root,
    )))
}

/// P3.2 gate: a batch parked on approval is resumable **by a pipeline that did
/// not park it**.
///
/// `approvals_persist_through_restart` (`:1255`) dispatches, then reads the
/// `PENDING` row back — but out of the same live fixture, so the "restart" in
/// its name never happened and nothing about resumption was proven. This test
/// keeps the name honest: the pipeline that resumes shares nothing with the one
/// that parked the call except the durable storage.
#[test]
fn a_pending_approval_is_resumable_by_a_pipeline_that_did_not_create_it() {
    let fixture = fixture();
    let cancel = CancelToken::new();
    let target = fixture.workspace.canonical_root.join("restart.txt");
    let DispatchOutcome::WaitingApproval {
        operation_id,
        approval_id,
    } = fixture
        .pipeline
        .dispatch(
            &request(
                &fixture,
                call(
                    &fixture,
                    "write_file",
                    json!({"path": "restart.txt", "content": "written-after-restart"}),
                ),
            ),
            &cancel,
        )
        .unwrap()
    else {
        panic!("a mutation must park on approval");
    };
    assert!(!target.exists(), "nothing is written before the approval");

    // Built before the decision, and it will not see the in-memory approval
    // request: it has its own `ApprovalService` and can only learn the outcome
    // by reading the ledger.
    let restarted = reopened_pipeline(&fixture);

    // Before the decision it must refuse to run — and refuse *by name*, because
    // the `approval_id` below came out of the ledger, not out of any object
    // this pipeline was handed. That is the whole claim: the gate is durable,
    // and a fresh process is still behind it.
    let before = restarted
        .resume_after_approval(&operation_id, &fixture.workspace, &cancel)
        .unwrap();
    let DispatchOutcome::WaitingApproval {
        approval_id: still_pending,
        ..
    } = before
    else {
        panic!("an undecided operation must stay parked, not run");
    };
    assert_eq!(
        still_pending, approval_id,
        "the restarted pipeline read the pending request out of the ledger"
    );
    assert!(
        !target.exists(),
        "an undecided operation must not have written anything"
    );

    // The decision is written by the *original* fixture's approval service, so
    // the resumed pipeline learns about it only through storage too.
    fixture
        .service
        .decide(
            &approval_id,
            &PrincipalId::new("prn_1").unwrap(),
            true,
            None,
        )
        .unwrap();

    let resumed = restarted
        .resume_after_approval(&operation_id, &fixture.workspace, &cancel)
        .unwrap();
    let DispatchOutcome::Completed(result) = resumed else {
        panic!("an approved operation must complete on resume, got {resumed:?}");
    };
    assert_eq!(result.execution_outcome, ExecutionOutcome::Succeeded);
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "written-after-restart",
        "the effect happens exactly once, from the pipeline that resumed it"
    );
}

/// P2.2 vế 3: what happens when the *same* `tool_call_id` is dispatched twice.
///
/// This is the shape `chat` re-entry would take if a model re-emits a call it
/// already made, and the one gap the 14 crash tests do not cover. The
/// `UNIQUE(tool_call_id)` on `tool_results`
/// (`migrations/sqlite/0004_tool_runtime.sql:73`) looks like a guard; this test
/// exists to find out *when* it trips relative to the effect.
#[test]
fn re_dispatching_the_same_tool_call_id_runs_the_effect_again() {
    let runs: Arc<std::sync::Mutex<Vec<u32>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let probe = Arc::new(ReentryProbe {
        runs: Arc::clone(&runs),
    });
    let fixture = fixture_with_tools(None, vec![probe]);
    let cancel = CancelToken::new();
    let target = fixture.workspace.canonical_root.join("reentry.txt");

    // `call()` mints a fresh id every time, which is exactly what would hide
    // this. Pin the id so the second dispatch is recognisably the same call.
    let reissued = CanonicalToolCall {
        tool_call_id: ToolCallId::new("tl_reentry_1").unwrap(),
        model_request_id: "mreq_1".to_string(),
        model_response_index: 0,
        tool_name: "reentry_probe".to_string(),
        normalized_arguments: json!({}),
        scope: ToolCallScope {
            workspace_id: fixture.workspace.workspace_id.clone(),
            turn_id: TurnId::new("trn_1").unwrap(),
        },
    };

    // First dispatch: parks on approval, as any mutation does.
    let DispatchOutcome::WaitingApproval {
        operation_id,
        approval_id,
        ..
    } = fixture
        .pipeline
        .dispatch(&request(&fixture, reissued.clone()), &cancel)
        .unwrap()
    else {
        panic!("a mutation must park on approval");
    };
    fixture
        .service
        .decide(
            &approval_id,
            &PrincipalId::new("prn_1").unwrap(),
            true,
            None,
        )
        .unwrap();
    let first = fixture
        .pipeline
        .resume_after_approval(&operation_id, &fixture.workspace, &cancel)
        .unwrap();
    assert!(
        matches!(first, DispatchOutcome::Completed(_)),
        "the approved operation must complete, got {first:?}"
    );
    assert_eq!(runs.lock().unwrap().len(), 1, "one body run so far");
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "run-1",
        "the first effect is on disk"
    );

    // The re-entry: the same call, verbatim, from the transcript. This is the
    // step that turns the first guess into a measurement — a mutation re-parks
    // rather than re-running, so the question moves one step down.
    let second = fixture
        .pipeline
        .dispatch(&request(&fixture, reissued), &cancel)
        .unwrap();
    let DispatchOutcome::WaitingApproval {
        operation_id: second_operation,
        approval_id: second_approval,
        ..
    } = second
    else {
        panic!("a second mutation must park on its own approval");
    };
    assert_eq!(
        runs.lock().unwrap().len(),
        1,
        "a re-dispatched mutation does not re-run the body: it parks again"
    );
    assert_ne!(
        second_approval, approval_id,
        "a repeated `tool_call_id` raises a *second* approval request rather \
         than binding to the first — the ledger holds no link between them"
    );
    assert_ne!(
        second_operation, operation_id,
        "each dispatch mints a fresh operation id, so the two rows in \
         `tool_operations` are unrelated as far as the pipeline is concerned"
    );

    // Now the part that decides whether the effect is actually duplicated: the
    // human approves the second request too.
    fixture
        .service
        .decide(
            &second_approval,
            &PrincipalId::new("prn_1").unwrap(),
            true,
            None,
        )
        .unwrap();
    let second_result =
        fixture
            .pipeline
            .resume_after_approval(&second_operation, &fixture.workspace, &cancel);

    // The claim under test. If the effect were guarded, the body would still be
    // at one run and the file would still read `run-1`.
    assert_eq!(
        runs.lock().unwrap().len(),
        2,
        "the tool body ran a second time: nothing upstream dedups a repeated \
         `tool_call_id`. Resume returned {second_result:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "run-2",
        "the mutating effect was applied twice under one tool call id"
    );

    // And the constraint trips only afterwards, on the result row — which is why
    // it is a detector and not a guard.
    let error = second_result.expect_err("the duplicate result row must be rejected");
    println!("[p22-reentry] second resume failed with: {error}");
    assert!(
        error.to_string().to_lowercase().contains("unique")
            || error.to_string().to_lowercase().contains("constraint"),
        "expected the UNIQUE(tool_call_id) constraint to be the cause, got: {error}"
    );
}
