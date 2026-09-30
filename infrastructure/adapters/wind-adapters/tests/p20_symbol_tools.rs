//! P20.1/P20.2/P20.3 acceptance: the intelligence tools answer from the index,
//! the batch read keeps request order, and the P20 gate metrics hold on the
//! fixture corpus (definition accuracy >= 98%, references precision >= 95%).

use std::path::Path;
use std::sync::Arc;

use serde_json::json;
use wind_adapters::intelligence::index::WorkspaceIntelligence;
use wind_adapters::messaging::EventStore;
use wind_adapters::persistence::{
    PrincipalRepository, SessionRepository, TurnRepository, WorkspaceRepository,
};
use wind_adapters::tools::{
    builtin_registry, DispatchOutcome, DispatchRequest, PipelineConfig, ProcessManager, ToolError,
    ToolPipeline,
};
use wind_agent::TurnState;
use wind_fixtures::{DeterministicIds, FakeClock};
use wind_kernel::{
    Clock, IdSource, PrincipalId, SessionId, Timestamp, ToolCallId, TurnId, WorkspaceId,
};
use wind_model::domain::CancelToken;
use wind_platform::database::{OwnerInfo, Storage, StorageOptions, StoragePaths};
use wind_platform::messaging::EventBus;
use wind_security::{
    ApprovalService, CapabilityBroker, PolicyConfig, PolicyEngine, SandboxCapabilities,
    SandboxConfig, SandboxService,
};
use wind_session::domain::rows::{SessionRow, TurnRow};
use wind_session::SessionState;
use wind_tooling::domain::{CanonicalToolCall, SideEffectClass, ToolCallScope};
use wind_workspace::authority::{resolve_context, WorkspaceContextOptions};
use wind_workspace::{PrincipalRow, ResolvedWorkspace, WorkspaceRow};

const ALPHA: &str = r#"//! Alpha module.

pub struct Widget {
    pub name: String,
}

impl Widget {
    pub fn build(&self) -> String {
        helper(&self.name)
    }
}

trait Build {
    fn build(&self) -> String;
}

pub fn helper(name: &str) -> String {
    format!("{name}!")
}

pub const LIMIT: usize = 3;

mod hidden {
    pub fn nested() {}
}

pub struct Gadget;

impl Build for Gadget {}
"#;

const BETA: &str = r#"use crate::alpha::Widget;

pub fn make() -> Widget {
    Widget {
        name: String::new(),
    }
}
"#;

const LIB: &str = "pub mod alpha;\npub mod beta;\n";

const FLOW: &str = r#"use fixture::alpha::helper;

#[test]
fn helper_works() {
    let greeting = helper("x");
    assert_eq!(greeting, "x!");
}
"#;

const MANIFEST: &str = r#"[package]
name = "fixture"
version = "0.1.0"
edition = "2021"
"#;

struct Fixture {
    dir: tempfile::TempDir,
    pipeline: ToolPipeline,
    workspace: wind_workspace::ResolvedWorkspaceContext,
    ids: Arc<DeterministicIds>,
}

fn write(root: &Path, path: &str, content: &str) {
    let path = root.join(path);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, content).unwrap();
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "Cargo.toml", MANIFEST);
    write(dir.path(), "src/lib.rs", LIB);
    write(dir.path(), "src/alpha.rs", ALPHA);
    write(dir.path(), "src/beta.rs", BETA);
    write(dir.path(), "tests/flow.rs", FLOW);

    let paths = StoragePaths::from_workspace(dir.path(), ".wind").unwrap();
    let storage = Arc::new(
        Storage::open(
            paths,
            StorageOptions::default(),
            OwnerInfo::new("p20-symbols"),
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
    seed_session(&storage);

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

    let intelligence = Arc::new(WorkspaceIntelligence::open(dir.path()).expect("open index"));
    intelligence.refresh().expect("refresh index");

    // P20.7: mutations are allowed so preview/apply parity is testable.
    let policy = Arc::new(
        PolicyEngine::new(PolicyConfig {
            default_mutation: wind_security::PolicyOutcome::Allow,
            ..PolicyConfig::default()
        })
        .unwrap(),
    );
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
    let pipeline = ToolPipeline::new(
        Arc::clone(&storage),
        events,
        Arc::clone(&bus),
        Arc::new(builtin_registry().unwrap()),
        policy,
        approval,
        sandbox,
        Arc::new(ProcessManager::new("p20")),
        ids.clone() as Arc<dyn IdSource>,
        clock.clone() as Arc<dyn Clock>,
        None,
        PipelineConfig::default(),
    )
    .with_broker(Arc::new(CapabilityBroker::permissive(dir.path())))
    .with_intelligence(intelligence);
    Fixture {
        dir,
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

impl Fixture {
    /// Dispatch one read-only tool call and return its structured output.
    fn call(&self, tool_name: &str, arguments: serde_json::Value) -> serde_json::Value {
        let call = CanonicalToolCall {
            tool_call_id: ToolCallId::new(format!(
                "tl_{}",
                self.ids.next_id(wind_kernel::IdKind::ToolCall)
            ))
            .unwrap(),
            model_request_id: "mreq_1".to_string(),
            model_response_index: 0,
            tool_name: tool_name.to_string(),
            normalized_arguments: arguments,
            scope: ToolCallScope {
                workspace_id: self.workspace.workspace_id.clone(),
                turn_id: TurnId::new("trn_1").unwrap(),
            },
        };
        let request = DispatchRequest {
            tool_call: call,
            session_id: SessionId::new("ses_1").unwrap(),
            workspace: self.workspace.clone(),
        };
        match self
            .pipeline
            .dispatch(&request, &CancelToken::new())
            .expect("tool dispatch")
        {
            DispatchOutcome::Completed(result) => result.output.data.unwrap_or(json!(null)),
            DispatchOutcome::WaitingApproval { .. } => panic!("read-only tool asked approval"),
        }
    }

    fn call_error(&self, tool_name: &str, arguments: serde_json::Value) -> ToolError {
        let call = CanonicalToolCall {
            tool_call_id: ToolCallId::new(format!(
                "tl_{}",
                self.ids.next_id(wind_kernel::IdKind::ToolCall)
            ))
            .unwrap(),
            model_request_id: "mreq_1".to_string(),
            model_response_index: 0,
            tool_name: tool_name.to_string(),
            normalized_arguments: arguments,
            scope: ToolCallScope {
                workspace_id: self.workspace.workspace_id.clone(),
                turn_id: TurnId::new("trn_1").unwrap(),
            },
        };
        let request = DispatchRequest {
            tool_call: call,
            session_id: SessionId::new("ses_1").unwrap(),
            workspace: self.workspace.clone(),
        };
        self.pipeline
            .dispatch(&request, &CancelToken::new())
            .expect_err("tool must be rejected")
    }
}

/// P20 exit gate: find-definition accuracy >= 98% on the acceptance corpus.
#[test]
fn find_definition_accuracy_is_at_least_98_percent() {
    let fixture = fixture();
    let expected = [
        ("Widget", "src/alpha.rs", "struct"),
        ("Widget::build", "src/alpha.rs", "function"),
        ("helper", "src/alpha.rs", "function"),
        ("help", "src/alpha.rs", "function"),
        ("make", "src/beta.rs", "function"),
        ("helper_works", "tests/flow.rs", "function"),
        ("Build", "src/alpha.rs", "trait"),
        ("Gadget", "src/alpha.rs", "struct"),
        ("LIMIT", "src/alpha.rs", "const"),
        ("hidden::nested", "src/alpha.rs", "function"),
        ("build", "src/alpha.rs", "function"),
        ("nested", "src/alpha.rs", "function"),
    ];
    let mut correct = 0usize;
    for (query, path, kind) in expected {
        let output = fixture.call("find_definition", json!({"name": query}));
        let first = output["definitions"]
            .as_array()
            .and_then(|definitions| definitions.first())
            .cloned()
            .unwrap_or(json!(null));
        if first["path"] == json!(path) && first["kind"] == json!(kind) {
            correct += 1;
        } else {
            panic!("find_definition({query:?}) resolved {first}");
        }
    }
    let accuracy = correct as f64 / expected.len() as f64;
    assert!(
        accuracy >= 0.98,
        "definition accuracy {accuracy:.4} is below the P20 gate"
    );
}

/// P20 exit gate: references precision >= 95% (every returned reference is a
/// genuine mention of the target).
#[test]
fn references_precision_is_at_least_95_percent() {
    let fixture = fixture();
    let output = fixture.call("find_references", json!({"name": "Widget"}));
    let references: Vec<(String, String)> = output["references"]
        .as_array()
        .unwrap()
        .iter()
        .map(|reference| {
            (
                reference["qualified_name"].as_str().unwrap().to_string(),
                reference["path"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    // Ground truth: the impl header, the struct's own field type and beta's
    // return type / struct expression all mention Widget.
    let truth = [("Widget", "src/alpha.rs"), ("make", "src/beta.rs")];
    let genuine = references
        .iter()
        .filter(|reference| truth.contains(&(reference.0.as_str(), reference.1.as_str())))
        .count();
    assert!(!references.is_empty(), "references must be found");
    let precision = genuine as f64 / references.len() as f64;
    assert!(
        precision >= 0.95,
        "references precision {precision:.4} is below the P20 gate: {references:?}"
    );
    for expected in truth {
        assert!(
            references
                .iter()
                .any(|reference| reference.0 == expected.0 && reference.1 == expected.1),
            "missing genuine reference {expected:?}"
        );
    }
}

#[test]
fn read_symbol_returns_source_with_provenance() {
    let fixture = fixture();
    let output = fixture.call(
        "read_symbol",
        json!({"symbol": "Widget", "context_lines": 0}),
    );
    let content = output["content"].as_str().unwrap();
    assert!(content.contains("pub struct Widget"));
    assert!(content.contains("pub name: String,"));
    assert_eq!(output["line_start"], json!(3));
    assert_eq!(output["line_end"], json!(5));
    assert_eq!(output["symbol"]["qualified_name"], json!("Widget"));
    let hash = output["content_hash"].as_str().unwrap();
    assert_eq!(hash.len(), 64, "sha-256 hex");
    assert_eq!(output["truncated"], json!(false));

    let context = fixture.call(
        "read_symbol",
        json!({"symbol": "helper", "context_lines": 1}),
    );
    assert!(
        context["content"]
            .as_str()
            .unwrap()
            .contains("pub fn helper"),
        "context read must still contain the symbol"
    );
    assert!(context["line_start"].as_u64().unwrap() < 26);
}

/// P20.2: batch read order is the request order, deterministically.
#[test]
fn batch_reads_keep_request_order_deterministically() {
    let fixture = fixture();
    let forward = fixture.call(
        "read_files",
        json!({"files": [
            {"path": "src/beta.rs"},
            {"path": "src/alpha.rs"},
            {"path": "tests/flow.rs"}
        ]}),
    );
    let paths: Vec<&str> = forward["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|result| result["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, vec!["src/beta.rs", "src/alpha.rs", "tests/flow.rs"]);

    let backward = fixture.call(
        "read_files",
        json!({"files": [
            {"path": "tests/flow.rs"},
            {"path": "src/alpha.rs", "symbol": "helper"},
            {"path": "src/beta.rs"}
        ]}),
    );
    let paths: Vec<&str> = backward["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|result| result["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, vec!["tests/flow.rs", "src/alpha.rs", "src/beta.rs"]);
    let symbol = &backward["results"][1];
    assert_eq!(symbol["symbol"]["qualified_name"], json!("helper"));
    assert!(symbol["content"]
        .as_str()
        .unwrap()
        .contains("pub fn helper"));
    assert!(symbol["content_hash"].as_str().unwrap().len() == 64);
}

/// P20.2: batch reads are read-only; mutation cannot be smuggled into them.
#[test]
fn batch_reads_are_read_only_and_mutation_batches_are_rejected() {
    let fixture = fixture();
    let definition = fixture
        .pipeline
        .registry()
        .resolve("read_files")
        .unwrap()
        .definition()
        .clone();
    assert_eq!(definition.side_effect_class, SideEffectClass::ReadOnly);
    assert!(!definition.spawns_process);

    for tool in ["write_file", "edit_file"] {
        let definition = fixture
            .pipeline
            .registry()
            .resolve(tool)
            .unwrap()
            .definition()
            .clone();
        let properties = definition.input_schema["properties"].as_object().unwrap();
        assert!(
            !properties.contains_key("files") && !properties.contains_key("edits"),
            "{tool} must not accept a batch"
        );
    }

    let error = fixture.call_error(
        "read_files",
        json!({"files": [{"path": "src/alpha.rs", "mutate": true}]}),
    );
    assert!(
        matches!(error, ToolError::SchemaInvalid { .. }),
        "unknown mutation field must be rejected: {error:?}"
    );
}

#[test]
fn call_graph_tests_and_paths_query_the_index() {
    let fixture = fixture();
    let callers = fixture.call("callers", json!({"name": "helper"}));
    let names: Vec<&str> = callers["callers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|caller| caller["qualified_name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["Widget::build", "helper_works"]);

    let callees = fixture.call("callees", json!({"name": "Widget::build"}));
    let names: Vec<&str> = callees["callees"]
        .as_array()
        .unwrap()
        .iter()
        .map(|callee| callee["qualified_name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["helper"]);

    let tests = fixture.call("find_tests", json!({"name": "helper"}));
    assert_eq!(tests["via"], json!("tested_by"));
    assert_eq!(tests["tests"][0]["qualified_name"], json!("helper_works"));

    let path = fixture.call(
        "dependency_path",
        json!({"from": "src/beta.rs", "to": "src/alpha.rs"}),
    );
    assert_eq!(path["found"], json!(true));

    let tree = fixture.call("repository_tree", json!({"root": ".", "depth": 2}));
    let files: Vec<&str> = tree["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect();
    assert!(files.contains(&"src/alpha.rs"));
    assert!(files.contains(&"tests/flow.rs"));

    let grep = fixture.call("grep_text", json!({"pattern": "pub fn helper"}));
    let matches = grep["matches"].as_array().unwrap();
    assert!(matches
        .iter()
        .any(|entry| entry["path"] == json!("src/alpha.rs")));

    let miss = fixture.call("find_definition", json!({"name": "does_not_exist"}));
    assert_eq!(miss["resolved"], json!(false));
    assert_eq!(miss["definitions"].as_array().unwrap().len(), 0);
}

/// P20.4/P20.5: verification tools are fixed checker commands — their schemas
/// never accept an executable or argument list, so no arbitrary or destructive
/// command can be smuggled through the automatic policy.
#[test]
fn verification_tools_are_fixed_commands_not_a_shell() {
    let fixture = fixture();
    for tool in [
        "diagnostics",
        "format_changed",
        "compile_target",
        "run_targeted_tests",
        "lint_changed",
        "verify_diff",
    ] {
        let definition = fixture
            .pipeline
            .registry()
            .resolve(tool)
            .unwrap()
            .definition()
            .clone();
        assert!(definition.spawns_process, "{tool} must declare its process");
        let properties = definition.input_schema["properties"]
            .as_object()
            .unwrap_or(&serde_json::Map::new())
            .clone();
        for forbidden in ["executable", "args", "command", "shell"] {
            assert!(
                !properties.contains_key(forbidden),
                "{tool} must not accept {forbidden}"
            );
        }
    }
    let format = fixture
        .pipeline
        .registry()
        .resolve("format_changed")
        .unwrap()
        .definition()
        .clone();
    assert_eq!(format.side_effect_class, SideEffectClass::WorkspaceMutation);
    let diagnostics = fixture
        .pipeline
        .registry()
        .resolve("diagnostics")
        .unwrap()
        .definition()
        .clone();
    assert_eq!(diagnostics.side_effect_class, SideEffectClass::Process);
}
#[test]
fn preview_patch_matches_apply_without_writing() {
    let fixture = fixture();
    let alpha = fixture.dir.path().join("src").join("alpha.rs");
    let original = std::fs::read_to_string(&alpha).unwrap();
    let before_hash = wind_workspace::sha256_hex(original.as_bytes());
    let content = original.replace("pub name: String,", "pub label: String,");
    let edits = json!([{
        "path": "src/alpha.rs",
        "content": content,
        "expected_hash": before_hash,
    }]);

    let preview = fixture.call("preview_patch", json!({"edits": edits}));
    assert_eq!(preview["preview"], json!(true));
    assert_eq!(preview["applied"], json!(false));
    assert_eq!(preview["edits"][0]["exists"], json!(true));
    assert_eq!(preview["edits"][0]["before_hash"], json!(before_hash));
    let after_hash = preview["edits"][0]["after_hash"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(after_hash, wind_workspace::sha256_hex(content.as_bytes()));
    assert_eq!(
        std::fs::read_to_string(&alpha).unwrap(),
        original,
        "preview must not write"
    );

    // A stale precondition is rejected before any write, exactly like apply.
    let stale = fixture.call_error(
        "preview_patch",
        json!({"edits": [{
            "path": "src/alpha.rs",
            "find": "pub name",
            "replace": "pub label",
            "expected_hash": "0".repeat(64),
        }]}),
    );
    assert!(
        matches!(stale, ToolError::PreconditionChanged(_)),
        "stale preview must be a precondition conflict: {stale:?}"
    );

    let applied = fixture.call("apply_patch", json!({"edits": edits}));
    assert_eq!(applied["ok"], json!(true));
    assert_eq!(applied["applied"][0]["after_hash"], json!(after_hash));
    assert_eq!(std::fs::read_to_string(&alpha).unwrap(), content);
}
