use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::json;
use tokio_util::sync::CancellationToken;
use windagent_agent::session::{Session, SessionParams};
use windagent_agent_api::sink::{MemorySink, MemoryWorkspaceSink};
use windagent_agent_api::tool::{ToolContext, ToolOutcome};
use windagent_disk::ProfileRoot;
use windagent_platform::job::is_process_alive;
use windagent_session_api::log::SessionKind;
use windagent_types::{ModelRef, SafeU64, ToolCallId, TurnId};

use super::*;
use crate::code::{CodeFiles, CodeUpdates};
use serde_json::Value;
use std::sync::RwLock;
use windagent_audit::AuditLog;
use windagent_code::lsp::{LspManager, TestLaunch, language_name_for_test, node_on_path_for_test};
use windagent_code::service::CodeCore;
use windagent_code_api::{LspLanguage, LspServerState, LspSettings, LspStatusNotification};
use windagent_platform::supervisor::ProcessSupervisor;
use windagent_workspace::WorkspaceRegistry;
use windagent_workspace::registry::Workspace;

struct Fixture {
    manager: Arc<Code>,
    servers: Arc<LspManager>,
    supervisor: Arc<ProcessSupervisor>,
    workspace: Arc<Workspace>,
    registry: Arc<WorkspaceRegistry>,
    status: mpsc::UnboundedReceiver<LspStatusNotification>,
    _temp: tempfile::TempDir,
}

impl Fixture {
    fn new(fake: bool) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        fs::create_dir(&repo).unwrap();
        let profile = ProfileRoot::new(temp.path().join("profile"));
        let audit = Arc::new(AuditLog::open(profile.clone()).unwrap());
        let registry = Arc::new(WorkspaceRegistry::with_audit(profile, audit.clone()));
        let workspace = registry.open(&repo).unwrap();
        let (tx, status) = mpsc::unbounded_channel();
        let supervisor = Arc::new(ProcessSupervisor::with_audit(audit.clone()));
        let settings = LspSettings {
            idle_stop_s: SafeU64::new(if fake { 1 } else { 300 }),
            ..LspSettings::default()
        };
        let files = CodeFiles::for_test(
            Arc::clone(&registry),
            audit,
            CodeUpdates {
                lsp: tx,
                graph: mpsc::unbounded_channel().0,
            },
        );
        let core = CodeCore::new(
            Arc::clone(&files) as _,
            Arc::clone(&supervisor),
            settings.clone(),
        );
        let servers = Arc::clone(core.servers());
        let manager = Code::new(core, files, Arc::new(RwLock::new(settings)), None);
        if fake {
            let node = node_on_path_for_test().expect("Node on PATH for network-free fake LSP");
            let script = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../services/code/core/src/lsp/fake_server.cjs");
            assert!(servers.set_test_launch(TestLaunch {
                program: node,
                args: vec![script.to_string_lossy().into_owned()],
                path: script,
            }));
        }
        Self {
            manager,
            servers,
            supervisor,
            workspace,
            registry,
            status,
            _temp: temp,
        }
    }

    fn file(&self, path: &str, text: &str) -> PathBuf {
        let path = self.workspace.display_root().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }

    async fn session(&self) -> Arc<Session> {
        let session = Session::create(SessionParams {
            services: crate::sessions::services(),
            workspace: self.workspace.clone(),
            model_ref: ModelRef {
                provider_id: "mock".into(),
                model_id: "mock".into(),
            },
            title: Some("LSP fixture".into()),
            kind: SessionKind::Main,
            parent_session_id: None,
            sink: Arc::new(MemorySink::new()),
            workspace_sink: Arc::new(MemoryWorkspaceSink::new()),
            log_path: None,
            log_dir: None,
            record_workspace_id: None,
            context_window: None,
            max_steps: None,
            summary_model: None,
            mode: None,
            context: None,
        })
        .await
        .unwrap();
        session.set_lsp_service(self.manager.clone());
        session
    }

    async fn wait_for(&mut self, state: LspServerState) -> LspStatusNotification {
        tokio::time::timeout(Duration::from_secs(4), async {
            loop {
                let status = self.status.recv().await.expect("status stream");
                if status.state == state {
                    assert_eq!(status.workspace_id, *self.workspace.id());
                    break status;
                }
            }
        })
        .await
        .expect("expected LSP status")
    }
}

async fn tool(session: &Arc<Session>, name: &str, args: Value) -> ToolOutcome {
    let ctx = ToolContext {
        session: session.clone(),
        workspace: session.workspace().clone(),
        turn_id: TurnId::from("fixture-turn"),
        tool_call_id: ToolCallId::from("fixture-tool"),
        cancel: CancellationToken::new(),
        outside_approved: None,
        secret_approved: false,
        network_approved: false,
        bash_job_only_approved: false,
        vm: None,
    };
    session
        .tool(name)
        .unwrap()
        .expect("registered tool")
        .execute(&ctx, args)
        .await
}

async fn hover(session: &Arc<Session>, path: &str) -> ToolOutcome {
    tool(
        session,
        "lsp",
        json!({"action": "hover", "path": path, "line": 1, "character": 1}),
    )
    .await
}

fn hover_pid(outcome: &ToolOutcome) -> u32 {
    assert!(!outcome.is_error, "{}", outcome.text);
    outcome
        .text
        .split_whitespace()
        .nth(2)
        .unwrap()
        .parse()
        .unwrap()
}

async fn dead(pid: u32) {
    tokio::time::timeout(Duration::from_secs(4), async {
        while is_process_alive(pid) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("language server process exited");
}

#[tokio::test]
async fn fake_lsp_round_trips_and_sessions_share_one_server_until_idle() {
    let mut fixture = Fixture::new(true);
    fixture.file("a.ts", "foo\n");
    let first = fixture.session().await;
    let second = fixture.session().await;
    let (a, b) = tokio::join!(hover(&first, "a.ts"), hover(&second, "a.ts"));
    let pid = hover_pid(&a);
    assert_eq!(pid, hover_pid(&b));
    // DES-G5-208: LSP results are workspace data, not wrapped in <untrusted>.
    assert_eq!(a.untrusted_source, None);
    assert_eq!(a.text.len(), 4096);
    assert_eq!(fixture.supervisor.active_count(), 1);
    let ready = fixture.wait_for(LspServerState::Ready).await;
    assert_eq!(ready.version.as_deref(), Some("fixture"));

    for action in [
        "definition",
        "references",
        "implementation",
        "symbols",
        "diagnostics",
    ] {
        let out = tool(
            &first,
            "lsp",
            json!({"action": action, "path": "a.ts", "line": 1, "character": 1}),
        )
        .await;
        assert!(!out.is_error, "{action}: {}", out.text);
        if action == "references" {
            assert_eq!(out.text.lines().count(), 100);
        }
        assert!(out.text.contains("a.ts:1:1"), "{action}: {}", out.text);
        if action == "diagnostics" {
            assert!(out.text.contains("existing error"));
        }
    }
    let out = tool(
        &first,
        "lsp",
        json!({"action": "symbols", "path": "a.ts", "query": "searched"}),
    )
    .await;
    assert!(out.text.contains("searched"));
    fixture.wait_for(LspServerState::Stopped).await;
    dead(pid).await;
    assert_eq!(fixture.supervisor.active_count(), 0);
    assert!(fixture.workspace.root().join("lsp-closed.txt").is_file());
}

#[tokio::test]
async fn fake_rust_crash_restarts_once_then_waits_for_explicit_retry() {
    let mut fixture = Fixture::new(true);
    fixture.file("a.rs", "foo\n");
    let session = fixture.session().await;
    let first = hover_pid(&hover(&session, "a.rs").await);
    fixture.file("a.rs", "crash\n");
    assert!(hover(&session, "a.rs").await.is_error);
    assert_eq!(
        fixture.wait_for(LspServerState::Failed).await.language,
        LspLanguage::Rust
    );
    dead(first).await;
    fixture.file("a.rs", "foo\n");
    let second = hover_pid(&hover(&session, "a.rs").await);
    assert_ne!(first, second);

    fixture.file("a.rs", "crash\n");
    assert!(hover(&session, "a.rs").await.is_error);
    fixture.wait_for(LspServerState::Failed).await;
    dead(second).await;
    fixture.file("a.rs", "foo\n");
    let blocked = hover(&session, "a.rs").await;
    assert!(blocked.is_error && blocked.text.contains("twice in 60 seconds"));
    assert_eq!(fixture.supervisor.active_count(), 0);

    fixture.manager.install(LspLanguage::Rust).await.unwrap();
    let restarted = hover_pid(&hover(&session, "a.rs").await);
    fixture
        .manager
        .close_workspace(fixture.workspace.id())
        .await;
    dead(restarted).await;
}

#[tokio::test]
async fn lsp_rename_refuses_outside_and_denied_targets_then_commits_inside_as_one_changeset() {
    let fixture = Fixture::new(true);
    let a = fixture.file("a.ts", "foo\n");
    let b = fixture.file("b.ts", "foo\n");
    let protected = fixture.file(".git/config.ts", "foo\n");
    let outside = fixture._temp.path().join("outside.ts");
    fs::write(&outside, "foo\n").unwrap();
    let session = fixture.session().await;
    let args = |name| json!({"path": "a.ts", "line": 1, "character": 1, "new_name": name});
    for name in ["outside", "protected"] {
        let outcome = tool(&session, "lsp_rename", args(name)).await;
        assert!(outcome.is_error, "{name}: {}", outcome.text);
        assert!(
            outcome.text.contains("Rename refused"),
            "{name}: {}",
            outcome.text
        );
        for path in [&a, &b, &protected, &outside] {
            assert_eq!(fs::read_to_string(path).unwrap(), "foo\n");
        }
        assert!(fixture.workspace.changesets().is_empty());
    }
    let outcome = tool(&session, "lsp_rename", args("bar")).await;
    assert!(!outcome.is_error, "{}", outcome.text);
    let changesets = fixture.workspace.changesets();
    assert_eq!(changesets.len(), 1);
    assert_eq!(changesets[0].changeset.ops.len(), 2);
    assert_eq!(fs::read_to_string(a).unwrap(), "bar\n");
    assert_eq!(fs::read_to_string(b).unwrap(), "bar\n");
    fixture.manager.shutdown().await;
}

#[tokio::test]
async fn edit_attaches_only_new_errors_and_times_out_without_failing_the_edit() {
    let fixture = Fixture::new(true);
    let path = fixture.file("a.ts", "foo\n");
    let session = fixture.session().await;
    let baseline = tool(
        &session,
        "lsp",
        json!({"action": "diagnostics", "path": "a.ts"}),
    )
    .await;
    assert!(!baseline.is_error, "{}", baseline.text);
    let baseline = tool(&session, "read_file", json!({"path": "a.ts"})).await;
    assert!(!baseline.is_error);
    let start = Instant::now();
    let outcome = tool(
        &session,
        "edit",
        json!({
            "path": "a.ts", "old_string": "foo", "new_string": "new-error",
        }),
    )
    .await;
    let elapsed = start.elapsed();
    assert!(!outcome.is_error, "{}", outcome.text);
    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
    for value in ["new error one", "new error two", "new error three"] {
        assert!(outcome.text.contains(value), "{}", outcome.text);
    }
    for value in ["existing error", "new error four", "warning"] {
        assert!(!outcome.text.contains(value), "{}", outcome.text);
    }
    let start = Instant::now();
    let outcome = tool(
        &session,
        "edit",
        json!({
            "path": "a.ts", "old_string": "new-error", "new_string": "slow",
        }),
    )
    .await;
    let timeout = start.elapsed();
    assert!(!outcome.is_error, "{}", outcome.text);
    assert!(!outcome.text.contains("New LSP errors"));
    assert!(
        timeout >= Duration::from_millis(1800) && timeout < Duration::from_secs(5),
        "{timeout:?}"
    );
    assert_eq!(fs::read_to_string(path).unwrap(), "slow\n");
    println!(
        "[F8 fake] new errors in {:.1} ms; delayed server bounded at {:.1} ms",
        elapsed.as_secs_f64() * 1000.0,
        timeout.as_secs_f64() * 1000.0
    );
    fixture.manager.shutdown().await;
}

#[tokio::test]
async fn real_lsp_diagnostics_timing_when_locally_available() {
    for (language, path, good, broken, marker, configuration) in [
        (
            LspLanguage::Typescript,
            "main.ts",
            "const fixture: number = 1;\n",
            "const fixture: number = 'wrong';\n",
            "tsconfig.json",
            r#"{"compilerOptions":{"strict":true},"typeAcquisition":{"enable":false}}"#,
        ),
        (
            LspLanguage::Python,
            "main.py",
            "fixture: int = 1\n",
            "fixture: int = 'wrong'\n",
            "pyrightconfig.json",
            r#"{"typeCheckingMode":"basic","include":["main.py"]}"#,
        ),
    ] {
        let fixture = Fixture::new(false);
        let Some(launch_path) = fixture
            .servers
            .discover_test_path(Some(&workspace_ref(&*fixture.workspace)), language)
            .await
            .unwrap_or(None)
        else {
            println!(
                "[NFR-M3A-003] SKIPPED {}: no local language server on PATH or in the test profile; P3 external installations are outside this worktree",
                language_name_for_test(language)
            );
            continue;
        };
        let mut measurements = Vec::new();
        for _ in 0..5 {
            let fixture = Fixture::new(false);
            fixture.file(marker, configuration);
            fixture.file(path, good);
            let session = fixture.session().await;
            let baseline = tool(
                &session,
                "lsp",
                json!({"action": "diagnostics", "path": path}),
            )
            .await;
            assert!(!baseline.is_error, "{}", baseline.text);
            let baseline = tool(&session, "read_file", json!({"path": path})).await;
            assert!(!baseline.is_error);
            let start = Instant::now();
            let outcome = tool(
                &session,
                "edit",
                json!({
                    "path": path, "old_string": good.trim_end(), "new_string": broken.trim_end(),
                }),
            )
            .await;
            let elapsed = start.elapsed();
            fixture.manager.shutdown().await;
            assert!(
                !outcome.is_error && outcome.text.contains("New LSP errors"),
                "{}",
                outcome.text
            );
            assert!(elapsed <= Duration::from_secs(5), "{elapsed:?}");
            measurements.push(elapsed.as_secs_f64() * 1000.0);
        }
        let mut sorted = measurements.clone();
        sorted.sort_by(f64::total_cmp);
        println!(
            "[NFR-M3A-003] {} ({}) ms: {measurements:.1?}; min={:.1} median={:.1} max={:.1}",
            language_name_for_test(language),
            launch_path.display(),
            sorted[0],
            sorted[2],
            sorted[4]
        );
    }
}

#[tokio::test]
async fn closed_workspace_is_rejected_by_language_server() {
    let fixture = Fixture::new(true);
    fixture.file("a.ts", "foo\n");
    let session = fixture.session().await;
    fixture.registry.close(fixture.workspace.id()).unwrap();
    let outcome = hover(&session, "a.ts").await;
    assert!(outcome.is_error, "{}", outcome.text);
    assert!(
        outcome.text.contains("Workspace is closed"),
        "{}",
        outcome.text
    );
}
