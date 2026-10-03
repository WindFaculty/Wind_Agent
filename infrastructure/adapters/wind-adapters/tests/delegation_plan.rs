//! M1 delegation evidence: a proposed sub-agent plan is a value, the depth cap
//! is enforced where the tool is built, and the depth actually carries from one
//! hop to the next.
//!
//! Every case runs through the real pipeline (`ToolPipeline::dispatch`), not
//! through a hand-built `ToolRunContext`, so the arguments are schema-validated,
//! hashed, persisted and receipted on the way in and the verdict is read back
//! out of the result the model would see.

use std::sync::Arc;

use serde_json::{json, Value};
use wind_adapters::messaging::EventStore;
use wind_adapters::persistence::{
    EventRepository, PrincipalRepository, SessionRepository, ToolOperationRepository,
    TurnRepository, WorkspaceRepository,
};
use wind_adapters::tools::concrete::delegate;
use wind_adapters::tools::{
    builtin_tools, DispatchOutcome, DispatchRequest, PipelineConfig, ProcessManager, ToolError,
    ToolPipeline, ToolRegistry,
};
use wind_agent::TurnState;
use wind_fixtures::{DeterministicIds, FakeClock};
use wind_kernel::{Clock, IdSource};
use wind_kernel::{PrincipalId, SessionId, Timestamp, ToolCallId, TurnId, WorkspaceId};
use wind_model::domain::CancelToken;
use wind_platform::database::{OwnerInfo, Storage, StorageOptions, StoragePaths};
use wind_platform::messaging::EventBus;
use wind_security::CapabilityBroker;
use wind_security::{
    ApprovalService, PolicyConfig, PolicyEngine, SandboxCapabilities, SandboxConfig, SandboxService,
};
use wind_session::domain::rows::{SessionRow, TurnRow};
use wind_session::SessionState;
use wind_tooling::domain::{CanonicalToolCall, ExecutionOutcome, ToolCallScope};
use wind_workspace::authority::{resolve_context, WorkspaceContextOptions};
use wind_workspace::ResolvedWorkspace;
use wind_workspace::{PrincipalRow, WorkspaceRow};

struct Fixture {
    _dir: tempfile::TempDir,
    pipeline: ToolPipeline,
    workspace: wind_workspace::ResolvedWorkspaceContext,
    ids: Arc<DeterministicIds>,
}

/// The same harness `tool_pipeline.rs` builds, with one difference that is the
/// point of this file: the delegation tool is registered from
/// `delegate::roster(depth)`, so a test can stand up a registry that belongs to
/// an agent at a given depth.
fn fixture_at_depth(depth: u32) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("file.txt"), "inside-content").unwrap();

    let paths = StoragePaths::from_workspace(dir.path(), ".wind").unwrap();
    let storage = Arc::new(
        Storage::open(
            paths,
            StorageOptions::default(),
            OwnerInfo::new("m1-delegation"),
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
        Arc::clone(&ids) as Arc<dyn IdSource>,
        Arc::clone(&clock) as Arc<dyn Clock>,
    );
    seed_session(&storage);

    let canonical_root = std::fs::canonicalize(dir.path())
        .unwrap()
        .display()
        .to_string();
    let resolved = ResolvedWorkspace {
        workspace_id: WorkspaceId::new("wsp_1").unwrap(),
        principal_id: PrincipalId::new("prn_1").unwrap(),
        canonical_root,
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

    let mut registry = ToolRegistry::new();
    for tool in builtin_tools()
        .into_iter()
        .filter(|tool| tool.definition().tool_id != "delegate")
    {
        registry.register(tool).expect("a builtin id must be free");
    }
    for tool in delegate::roster(depth) {
        registry
            .register(tool)
            .expect("the delegation roster owns no other id");
    }

    let pipeline = ToolPipeline::new(
        Arc::clone(&storage),
        events,
        bus,
        Arc::new(registry),
        Arc::new(PolicyEngine::new(PolicyConfig::default()).unwrap()),
        ApprovalService::new(
            Arc::clone(&storage),
            Arc::clone(&ids) as Arc<dyn IdSource>,
            Arc::clone(&clock) as Arc<dyn Clock>,
            Arc::new(wind_adapters::persistence::SqliteApprovalStore),
        ),
        SandboxService::new(
            SandboxConfig::default(),
            SandboxCapabilities {
                os: "test".to_string(),
                process_tree_job_object: true,
                appcontainer: false,
                network_isolation: false,
                filesystem_isolation: false,
            },
        )
        .unwrap(),
        Arc::new(ProcessManager::new("test")),
        Arc::clone(&ids) as Arc<dyn IdSource>,
        Arc::clone(&clock) as Arc<dyn Clock>,
        None,
        PipelineConfig::default(),
    )
    .with_broker(Arc::new(CapabilityBroker::permissive(dir.path())));

    Fixture {
        _dir: dir,
        pipeline,
        workspace,
        ids,
    }
}

fn seed_session(storage: &Storage) {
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

/// Dispatch one `delegate` call and return the verdict the model would read.
fn propose(fixture: &Fixture, arguments: Value) -> Result<Value, ToolError> {
    let call = CanonicalToolCall {
        tool_call_id: ToolCallId::new(format!(
            "tl_{}",
            fixture.ids.next_id(wind_kernel::IdKind::ToolCall)
        ))
        .unwrap(),
        model_request_id: "mreq_1".to_string(),
        model_response_index: 0,
        tool_name: "delegate".to_string(),
        normalized_arguments: arguments,
        scope: ToolCallScope {
            workspace_id: fixture.workspace.workspace_id.clone(),
            turn_id: TurnId::new("trn_1").unwrap(),
        },
    };
    let outcome = fixture.pipeline.dispatch(
        &DispatchRequest {
            tool_call: call,
            session_id: SessionId::new("ses_1").unwrap(),
            workspace: fixture.workspace.clone(),
        },
        &CancelToken::new(),
    )?;
    let DispatchOutcome::Completed(result) = outcome else {
        panic!("a read-only plan proposal must complete, not wait for approval");
    };
    assert_eq!(
        result.execution_outcome,
        ExecutionOutcome::Succeeded,
        "a rejected plan is a verdict the tool produced, not a tool failure: {}",
        result.output.summary
    );
    Ok(result.output.data.expect("the verdict is inlined"))
}

fn propose_ok(fixture: &Fixture, arguments: Value) -> Value {
    propose(fixture, arguments).expect("the call itself must succeed")
}

fn node(task_id: &str) -> Value {
    json!({"task_id": task_id, "goal": "do the thing"})
}

fn nodes(ids: &[&str]) -> Value {
    Value::Array(ids.iter().map(|id| node(id)).collect())
}

/// A chain of `ids.len()` tasks, each depending on the one before it.
fn chain(ids: &[&str]) -> Value {
    let edges: Vec<Value> = ids
        .windows(2)
        .map(|pair| json!({"from": pair[0], "to": pair[1]}))
        .collect();
    json!({"nodes": nodes(ids), "edges": edges})
}

fn ids(count: usize) -> Vec<String> {
    (0..count).map(|index| format!("tsk_{index}")).collect()
}

fn codes(verdict: &Value) -> Vec<String> {
    verdict["errors"]
        .as_array()
        .expect("every rejection carries findings")
        .iter()
        .map(|finding| finding["error_code"].as_str().unwrap().to_string())
        .collect()
}

// ---------------------------------------------------------------------------
// 1. Every DagError reaches the model as its own code, with the right flag.
// ---------------------------------------------------------------------------

/// One row per `DagError` variant: the plan, the code the model must see, and
/// the status it arrives under. `dag.rs` refuses early on the structural errors,
/// so each plan here is otherwise clean and the first finding is the one under
/// test. The node ceiling is its own status because it is a size verdict rather
/// than a defect.
#[test]
fn every_dag_error_reaches_the_model_as_a_distinct_code() {
    let too_many = json!({"nodes": nodes(&ids(65).iter().map(String::as_str).collect::<Vec<_>>())});
    let cases: Vec<(Value, &str, &str, bool)> = vec![
        (too_many, "PLAN_TOO_MANY_NODES", "REJECTED_TOO_LARGE", true),
        (
            json!({"nodes": [node("tsk_a"), node("tsk_a")]}),
            "DUPLICATE_NODE",
            "REJECTED",
            true,
        ),
        (
            json!({"nodes": [node("tsk_a")], "edges": [{"from": "tsk_a", "to": "tsk_a"}]}),
            "SELF_EDGE",
            "REJECTED",
            true,
        ),
        (
            json!({
                "nodes": [node("tsk_a"), node("tsk_b")],
                "edges": [{"from": "tsk_a", "to": "tsk_b"}, {"from": "tsk_a", "to": "tsk_b"}]
            }),
            "DUPLICATE_EDGE",
            "REJECTED",
            true,
        ),
        (
            json!({"nodes": [node("tsk_a")], "edges": [{"from": "tsk_a", "to": "tsk_ghost"}]}),
            "UNKNOWN_NODE",
            "REJECTED",
            true,
        ),
        (
            json!({"nodes": [node("tsk_b")], "edges": [{"from": "tsk_a", "to": "tsk_b"}]}),
            "MISSING_PRODUCER",
            "REJECTED",
            true,
        ),
        (
            json!({
                "nodes": [node("tsk_a"), node("tsk_b")],
                "edges": [{"from": "tsk_a", "to": "tsk_b"}, {"from": "tsk_b", "to": "tsk_a"}]
            }),
            "CYCLE",
            "REJECTED",
            true,
        ),
        (
            json!({"nodes": [{"task_id": "tsk_a", "goal": "g", "parent": "tsk_ghost"}]}),
            "UNKNOWN_PARENT",
            "REJECTED",
            true,
        ),
        (
            json!({"nodes": [
                {"task_id": "tsk_a", "goal": "g", "parent": "tsk_b"},
                {"task_id": "tsk_b", "goal": "g", "parent": "tsk_a"}
            ]}),
            "PARENT_CYCLE",
            "REJECTED",
            true,
        ),
        (
            chain(&["tsk_a", "tsk_b", "tsk_c", "tsk_d"]),
            "PLAN_DEPTH_OVERFLOW",
            "REJECTED",
            true,
        ),
    ];
    assert_eq!(cases.len(), 10, "a DagError variant is not covered here");

    let mut seen: Vec<String> = Vec::new();
    for (plan, code, status, retryable) in cases {
        // One fixture per case: each row is an independent defect, and a shared
        // tool would let the consecutive-rejection budget of the previous rows
        // flip `retryable` on this one. That budget is pinned by its own test.
        let fixture = fixture_at_depth(delegate::ROOT_DEPTH);
        let verdict = propose_ok(&fixture, plan.clone());
        assert_eq!(verdict["status"], status, "wrong status for {code}");
        assert_eq!(verdict["error_code"], code, "wrong code for {plan}");
        assert_eq!(verdict["errors"][0]["error_code"], code);
        assert_eq!(verdict["errors"][0]["retryable"], retryable, "{code}");
        assert!(
            !verdict["errors"][0]["message"].as_str().unwrap().is_empty(),
            "{code} must reach the model with a reason"
        );
        assert!(
            verdict["errors"][0]["node_refs"].is_array()
                && verdict["errors"][0]["edge_refs"].is_array(),
            "{code} must name the offending items"
        );
        seen.push(code.to_string());
    }
    seen.sort();
    let before = seen.len();
    seen.dedup();
    assert_eq!(
        seen.len(),
        before,
        "two variants reached the model as one code"
    );
}

// ---------------------------------------------------------------------------
// 2. The chain, not the check.
// ---------------------------------------------------------------------------

/// zeroclaw shipped a delegation depth field that was copied instead of
/// incremented, so `depth >= max_depth` never fired and only their
/// check-in-isolation test was green. This drives real hops: each accepted call
/// reports the depth its children run at, and that value builds the next hop's
/// registry.
#[test]
fn a_three_hop_delegate_chain_is_refused_at_the_configured_depth() {
    let mut depth = delegate::ROOT_DEPTH;
    let mut accepted = 0usize;
    let mut attempted = 0usize;
    let refused_at = loop {
        let fixture = fixture_at_depth(depth);
        let verdict = propose_ok(&fixture, json!({"nodes": [node("tsk_hop")]}));
        assert_eq!(
            verdict["status"], "ACCEPTED",
            "hop {attempted} at depth {depth} must be accepted: {verdict}"
        );
        assert_eq!(verdict["host_depth"], depth);
        let child = verdict["child_depth"].as_u64().expect("child_depth") as u32;
        assert_eq!(
            child,
            depth + 1,
            "the depth must be incremented, not copied"
        );
        attempted += 1;
        accepted += 1;
        if !delegate::available_at(child) {
            break child;
        }
        depth = child;
    };
    assert_eq!(accepted, delegate::MAX_DELEGATION_DEPTH as usize);
    assert_eq!(refused_at, delegate::MAX_DELEGATION_DEPTH);

    // The third hop: the agent at the cap is never shown the tool, and a call
    // that reaches the pipeline anyway is refused as an unknown tool.
    let fixture = fixture_at_depth(refused_at);
    let error = propose(&fixture, json!({"nodes": [node("tsk_hop")]})).unwrap_err();
    assert!(
        matches!(error, ToolError::UnknownTool(_)),
        "an over-cap agent must not be able to delegate, got {error:?}"
    );

    // And the budget really carries: the same one-hop chain is legal for the
    // root and illegal for its child, because a child has no level left to spend.
    // A depth that was copied instead of incremented would accept both.
    let one_hop = chain(&["tsk_a", "tsk_b"]);
    assert_eq!(
        propose_ok(&fixture_at_depth(delegate::ROOT_DEPTH), one_hop.clone())["status"],
        "ACCEPTED"
    );
    let child_verdict = propose_ok(&fixture_at_depth(1), one_hop);
    assert_eq!(child_verdict["status"], "REJECTED");
    assert_eq!(child_verdict["error_code"], "PLAN_DEPTH_OVERFLOW");
    assert_eq!(child_verdict["errors"][0]["node_refs"][0], "tsk_b");
    assert!(child_verdict["errors"][0]["message"]
        .as_str()
        .unwrap()
        .contains("the maximum for this agent is 0"));
}

// ---------------------------------------------------------------------------
// 3. The node ceiling is a verdict, not a truncation and not an error.
// ---------------------------------------------------------------------------

#[test]
fn sixty_five_nodes_are_rejected_too_large_naming_the_limit() {
    let fixture = fixture_at_depth(delegate::ROOT_DEPTH);
    let over = ids(delegate::MAX_PLAN_NODES + 1);
    let verdict = propose_ok(
        &fixture,
        json!({"nodes": nodes(&over.iter().map(String::as_str).collect::<Vec<_>>())}),
    );
    assert_eq!(verdict["status"], "REJECTED_TOO_LARGE");
    assert_eq!(verdict["error_code"], "PLAN_TOO_MANY_NODES");
    assert_eq!(verdict["max_nodes"], delegate::MAX_PLAN_NODES);
    let message = verdict["errors"][0]["message"].as_str().unwrap();
    assert!(message.contains("65"), "the count must be named: {message}");
    assert!(message.contains("64"), "the limit must be named: {message}");
    assert_eq!(codes(&verdict), vec!["PLAN_TOO_MANY_NODES".to_string()]);
}

/// The boundary is inclusive: 64 is a legal plan, so the verdict is about the
/// size and not about a quota that rejects early.
#[test]
fn sixty_four_nodes_are_accepted() {
    let fixture = fixture_at_depth(delegate::ROOT_DEPTH);
    let at_limit = ids(delegate::MAX_PLAN_NODES);
    let verdict = propose_ok(
        &fixture,
        json!({"nodes": nodes(&at_limit.iter().map(String::as_str).collect::<Vec<_>>())}),
    );
    assert_eq!(verdict["status"], "ACCEPTED", "{verdict}");
    assert_eq!(verdict["order"].as_array().unwrap().len(), 64);
}

// ---------------------------------------------------------------------------
// 4. A valid fan-out is accepted, with the order and the depths to back it.
// ---------------------------------------------------------------------------

#[test]
fn a_fan_out_of_three_independent_children_is_accepted() {
    let fixture = fixture_at_depth(delegate::ROOT_DEPTH);
    let verdict = propose_ok(
        &fixture,
        json!({"nodes": [node("tsk_read"), node("tsk_patch"), node("tsk_verify")]}),
    );
    assert_eq!(verdict["status"], "ACCEPTED", "{verdict}");
    assert_eq!(verdict["persisted"], false, "M1 does not persist");
    assert!(verdict["plan_id"].as_str().unwrap().starts_with("pln_"));
    let order: Vec<String> = verdict["order"]
        .as_array()
        .unwrap()
        .iter()
        .map(|task| task.as_str().unwrap().to_string())
        .collect();
    assert_eq!(order, vec!["tsk_patch", "tsk_read", "tsk_verify"]);
    for entry in verdict["depths"].as_array().unwrap() {
        assert_eq!(entry["depth"], 0, "independent children share a level");
        assert_eq!(
            entry["absolute_depth"], 1,
            "the first task of a root's plan is a sub-agent one level down"
        );
    }
    assert_eq!(verdict["child_depth"], 1);
    assert_eq!(verdict["host_depth"], 0);
    assert_eq!(verdict["max_depth"], delegate::MAX_DELEGATION_DEPTH - 1);
    assert_eq!(verdict["error_code"], Value::Null);
    assert_eq!(verdict["retryable"], Value::Null);
    assert_eq!(verdict["errors"].as_array().unwrap().len(), 0);
}

// ---------------------------------------------------------------------------
// 5. The optional/required edge rule, asserted through the tool.
// ---------------------------------------------------------------------------

/// The rule the schema description exists to teach: an absent producer is
/// tolerated only when the edge is optional. `dag.rs` states it; this proves the
/// model is told it, by getting both answers out of one call each.
#[test]
fn an_optional_edge_to_an_absent_producer_is_accepted_and_a_required_one_is_not() {
    let fixture = fixture_at_depth(delegate::ROOT_DEPTH);
    let tolerated = propose_ok(
        &fixture,
        json!({
            "nodes": [node("tsk_b")],
            "edges": [{"from": "tsk_a", "to": "tsk_b", "optional": true}]
        }),
    );
    assert_eq!(tolerated["status"], "ACCEPTED", "{tolerated}");
    assert_eq!(tolerated["errors"].as_array().unwrap().len(), 0);

    let refused = propose_ok(
        &fixture,
        json!({
            "nodes": [node("tsk_b")],
            "edges": [{"from": "tsk_a", "to": "tsk_b", "optional": false}]
        }),
    );
    assert_eq!(refused["status"], "REJECTED");
    assert_eq!(refused["error_code"], "MISSING_PRODUCER");
    assert_eq!(
        refused["errors"][0]["edge_refs"][0],
        json!(["tsk_a", "tsk_b"])
    );
    assert!(refused["errors"][0]["message"]
        .as_str()
        .unwrap()
        .contains("optional"));

    // Omitting the flag is the same as requiring it, and the description says so.
    let implied = propose_ok(
        &fixture,
        json!({"nodes": [node("tsk_b")], "edges": [{"from": "tsk_a", "to": "tsk_b"}]}),
    );
    assert_eq!(implied["status"], "REJECTED");
    assert_eq!(implied["error_code"], "MISSING_PRODUCER");
}

// ---------------------------------------------------------------------------
// 6. The consecutive-rejection counter.
// ---------------------------------------------------------------------------

#[test]
fn the_rejection_counter_increments_then_resets_on_acceptance() {
    let fixture = fixture_at_depth(delegate::ROOT_DEPTH);
    let broken = || json!({"nodes": [node("tsk_a"), node("tsk_a")]});
    for attempt in 1..=2 {
        let verdict = propose_ok(&fixture, broken());
        assert_eq!(verdict["consecutive_rejections"], attempt);
        assert_eq!(verdict["errors"][0]["retryable"], true, "attempt {attempt}");
    }
    // The budget is finite: the last allowed rejection still asks for a fix, the
    // one after it does not, so the model stops re-emitting the same plan.
    let spent = propose_ok(&fixture, broken());
    assert_eq!(
        spent["consecutive_rejections"],
        delegate::MAX_CONSECUTIVE_REJECTIONS
    );
    assert_eq!(spent["errors"][0]["retryable"], false);
    assert_eq!(
        spent["error_code"], "DUPLICATE_NODE",
        "the code is still there"
    );
    let exhausted = propose_ok(&fixture, broken());
    assert_eq!(exhausted["errors"][0]["retryable"], false);
    assert_eq!(
        exhausted["consecutive_rejections"],
        delegate::MAX_CONSECUTIVE_REJECTIONS + 1
    );

    let accepted = propose_ok(&fixture, json!({"nodes": [node("tsk_a")]}));
    assert_eq!(accepted["status"], "ACCEPTED");
    assert_eq!(
        accepted["consecutive_rejections"], 0,
        "success resets the count"
    );
}

// ---------------------------------------------------------------------------
// 7. The two-layer guard, at the registry the model reads from.
// ---------------------------------------------------------------------------

#[test]
fn an_over_cap_roster_hides_the_tool_from_the_model_and_from_dispatch() {
    let allowed = fixture_at_depth(delegate::ROOT_DEPTH);
    let published: Vec<String> = allowed
        .pipeline
        .tool_schemas()
        .into_iter()
        .map(|schema| schema.name)
        .filter(|name| name == "delegate")
        .collect();
    assert_eq!(published, vec!["delegate".to_string()]);

    for depth in [
        delegate::MAX_DELEGATION_DEPTH,
        delegate::MAX_DELEGATION_DEPTH + 5,
    ] {
        let fixture = fixture_at_depth(depth);
        assert!(
            !fixture
                .pipeline
                .tool_schemas()
                .iter()
                .any(|schema| schema.name == "delegate"),
            "depth {depth} is over the cap and must publish nothing"
        );
        assert!(!fixture.pipeline.registry().contains("delegate"));
        let error = propose(&fixture, json!({"nodes": [node("tsk_a")]}))
            .expect_err("an unregistered tool cannot be dispatched");
        assert!(matches!(error, ToolError::UnknownTool(_)), "{error:?}");
    }
}

// ---------------------------------------------------------------------------
// The verdict is durable: the ledger records one operation per proposal.
// ---------------------------------------------------------------------------

/// A rejection is a value the model reads, so the operation it belongs to is a
/// SUCCEEDED one with the verdict inlined - not a FAILED operation whose reason
/// is an opaque tool error. This is the difference between a model that can
/// repair its plan and one that retries blindly.
#[test]
fn a_rejected_plan_is_a_succeeded_operation_with_the_verdict_inlined() {
    let fixture = fixture_at_depth(delegate::ROOT_DEPTH);
    propose_ok(&fixture, json!({"nodes": [node("tsk_a"), node("tsk_a")]}));
    let session = SessionId::new("ses_1").unwrap();
    let operations = fixture
        .pipeline
        .storage()
        .read({
            let session = session.clone();
            move |conn| ToolOperationRepository.list_by_session(conn, &session)
        })
        .unwrap();
    assert_eq!(operations.len(), 1);
    let operation_id = operations[0].operation_id.clone();
    let events = fixture
        .pipeline
        .storage()
        .read(move |conn| EventRepository.read_after(conn, &session, 0, 10_000))
        .unwrap();
    assert!(
        events.iter().any(|row| {
            row.kind == "tool.operation.finished" && row.payload.contains(operation_id.as_str())
        }),
        "the rejected plan still reached a terminal ledger event"
    );
}

// ---------------------------------------------------------------------------
// 8. This milestone's own bytes.
// ---------------------------------------------------------------------------

/// A previous agent in this repo corrupted em-dashes into `â€"`, so the source
/// of both files is asserted to be clean UTF-8 with no mis-decoded sequence. The
/// needles are built from code points so this test never contains the mojibake
/// it is hunting for.
#[test]
fn the_delegation_sources_are_clean_utf8() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let files = [
        "src/tools/concrete/delegate.rs",
        "src/tools/concrete/mod.rs",
        "tests/delegation_plan.rs",
    ];
    let em_dash_mojibake: String = ['\u{00e2}', '\u{20ac}', '\u{201d}'].iter().collect();
    let utf8_mojibake: String = ['\u{00c3}', '\u{00a2}'].iter().collect();
    for file in files {
        let path = root.join(file);
        let bytes =
            std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        let text = String::from_utf8(bytes)
            .unwrap_or_else(|error| panic!("{} is not valid UTF-8: {error}", path.display()));
        assert!(
            !text.contains('\u{fffd}'),
            "{} carries a replacement char",
            file
        );
        assert!(
            !text.contains(&em_dash_mojibake),
            "{} carries a mangled em-dash",
            file
        );
        assert!(
            !text.contains(&utf8_mojibake),
            "{} carries mangled UTF-8",
            file
        );
    }
}
