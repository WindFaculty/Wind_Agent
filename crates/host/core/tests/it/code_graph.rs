//! The code graph of a session on a real host.

use std::sync::Arc;

use std::time::{Duration, Instant};
use tokio::sync::mpsc;

use windagent_agent_api::code_graph::{CodeGraphReply, CodeGraphRequest};
use windagent_code::host::{CodeHost, WorkspaceRef};
use windagent_code::session_graph::SessionGraph;
use windagent_code_api::{CodegraphSearchParams, GraphState};
use windagent_host_sessions::ports::code::*;
use windagent_host_sessions::sessions::Sessions;
use windagent_platform::supervisor::ProcessSupervisor;
use windagent_types::{Profile, SafeU64};
use windagent_workspace::Workspace;

use windagent_host_base::base::paths::HostPaths;
use windagent_host_core::state::HostState;

fn session_graph(state: &Arc<HostState>, workspace: &Arc<Workspace>) -> Arc<SessionGraph> {
    let sessions: Arc<Sessions> = Arc::clone(state);
    let host = HostCodeBridge::for_sessions(Arc::clone(&sessions), Some(Arc::clone(workspace)));
    SessionGraph::new(
        host,
        workspace.id().clone(),
        state.codegraph.clone(),
        Arc::clone(&state.supervisor),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn query_fresh_reports_the_graph_it_used() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().join("ws");
    std::fs::create_dir_all(&root).expect("root");
    std::fs::write(root.join("lib.rs"), "pub fn alpha() {}\n").expect("write");
    let paths = HostPaths::from_root(Profile::Dev, &temp.path().join("profile")).expect("paths");
    let state = HostState::new(paths).expect("state");
    let workspace = state.registry.open(&root).expect("open");
    workspace.start_watcher().expect("watcher");
    let graph = session_graph(&state, &workspace);
    let index = graph.index_for_test().await.expect("index");
    let request = || {
        CodeGraphRequest::Search(CodegraphSearchParams {
            workspace_id: workspace.id().clone(),
            query: "alpha".into(),
            limit: Some(SafeU64::new(5)),
        })
    };
    let (answer, fresh) = graph
        .query_fresh(request(), Vec::new())
        .await
        .expect("query");
    assert_eq!(fresh, Some(true));
    assert!(matches!(answer.reply, CodeGraphReply::Search(_)));

    workspace.stop_watcher();
    tokio::time::sleep(Duration::from_millis(300)).await;
    tokio::time::sleep(Duration::from_millis(2_100)).await;
    index.sync().await;
    std::fs::write(root.join("lib.rs"), "pub fn beta() {}\n").expect("edit");
    let (_, fresh) = graph
        .query_fresh(request(), vec!["lib.rs".into()])
        .await
        .expect("query");
    assert_eq!(fresh, Some(false));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_normal_edited_file_is_not_remembered_as_unlisted() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().join("ws");
    std::fs::create_dir_all(&root).expect("root");
    std::fs::write(root.join("lib.rs"), "v1\n").expect("write");
    let paths = HostPaths::from_root(Profile::Dev, &temp.path().join("profile")).expect("paths");
    let state = HostState::new(paths).expect("state");
    let workspace = state.registry.open(&root).expect("open");
    workspace.start_watcher().expect("watcher");
    let graph = session_graph(&state, &workspace);
    let index = graph.index_for_test().await.expect("index");
    let started = Instant::now();
    loop {
        let view = index.sync().await;
        if view.snapshot > 0 {
            assert_eq!(view.state, GraphState::Ready, "{:?}", view.message);
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(10), "never ready");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    workspace.stop_watcher();
    tokio::time::sleep(Duration::from_millis(300)).await;
    // Let the stat interval pass, then take a stat refresh so the next
    // stat is two seconds away.
    tokio::time::sleep(Duration::from_millis(2_100)).await;
    let before = index.sync().await;
    assert_eq!(before.state, GraphState::Ready);
    std::fs::write(root.join("lib.rs"), "v2\n").expect("edit");

    let fresh = graph.ensure_fresh(vec!["lib.rs".into()]).await;

    assert!(!fresh, "no stat refresh can happen within the wait");
    assert!(
        !graph.unlisted_contains_for_test("lib.rs"),
        "a pending edit must stay fresh-checked on later queries"
    );
}

struct TestOwner {
    workspace: Arc<Workspace>,
    host: Arc<HostCodeBridge>,
    supervisor: Arc<ProcessSupervisor>,
}

impl windagent_code::codegraph::GraphOwner for TestOwner {
    fn workspace(&self) -> WorkspaceRef {
        workspace_ref(&*self.workspace)
    }

    fn host(&self) -> Arc<dyn CodeHost> {
        Arc::clone(&self.host) as Arc<dyn CodeHost>
    }

    fn supervisor(&self) -> Arc<ProcessSupervisor> {
        Arc::clone(&self.supervisor)
    }
}

async fn ready_view(
    index: &Arc<windagent_code::codegraph::WorkspaceIndex>,
) -> windagent_code::codegraph::View {
    let started = Instant::now();
    loop {
        let view = index.sync().await;
        if view.snapshot > 0 && view.state == GraphState::Ready {
            return view;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "graph never ready"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn hash_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn reopening_the_same_workspace_installs_a_new_index_and_sees_edits() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().join("ws");
    std::fs::create_dir_all(&root).expect("root");
    std::fs::write(root.join("lib.rs"), "pub fn alpha() {}\n").expect("write");
    let profile = windagent_disk::ProfileRoot::new(temp.path().join("profile"));
    let audit = Arc::new(windagent_audit::AuditLog::open(profile.clone()).expect("audit"));
    let registry = Arc::new(
        windagent_workspace::registry::WorkspaceRegistry::with_audit(profile, Arc::clone(&audit)),
    );
    let supervisor = Arc::new(ProcessSupervisor::with_audit(Arc::clone(&audit)));
    let service = windagent_code::codegraph::CodegraphService::default();

    let first = registry.open(&root).expect("open first");
    let (tx, _status) = mpsc::unbounded_channel();
    let host = HostCodeBridge::for_lsp(Arc::clone(&registry), Arc::clone(&audit), tx);
    let owner = Arc::new(TestOwner {
        workspace: Arc::clone(&first),
        host,
        supervisor: Arc::clone(&supervisor),
    });
    let first_index = service.index(&owner);
    let before = ready_view(&first_index).await;
    assert!(before.graph.files.iter().any(|file| file.path == "lib.rs"));

    registry.close(first.id()).expect("close first");
    std::fs::write(root.join("lib.rs"), "pub fn beta() {}\n").expect("edit");
    let second = registry.open(&root).expect("open second");
    let (tx, _status) = mpsc::unbounded_channel();
    let host = HostCodeBridge::for_lsp(Arc::clone(&registry), Arc::clone(&audit), tx);
    let owner = Arc::new(TestOwner {
        workspace: Arc::clone(&second),
        host,
        supervisor,
    });
    let second_index = service.index(&owner);
    assert!(
        !Arc::ptr_eq(&first_index, &second_index),
        "a reopened workspace must get a fresh index"
    );
    let after = ready_view(&second_index).await;
    let file = after
        .graph
        .files
        .iter()
        .find(|file| file.path == "lib.rs")
        .expect("lib.rs indexed");
    assert_eq!(
        file.content_hash,
        hash_hex(b"pub fn beta() {}\n"),
        "the fresh index must see the new file contents"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn dropping_sessions_releases_the_host_bridge() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().join("ws");
    std::fs::create_dir_all(&root).expect("root");
    std::fs::write(root.join("lib.rs"), "pub fn alpha() {}\n").expect("write");
    let paths = HostPaths::from_root(Profile::Dev, &temp.path().join("profile")).expect("paths");
    let state = HostState::new(paths).expect("state");
    let source: Arc<Sessions> = Arc::clone(&state);
    // A standalone Sessions over the boot components (boot itself keeps its own
    // Sessions through background tasks, so this isolates the bridge's hold).
    let sessions = Arc::new(Sessions {
        models: Arc::clone(&source.models),
        registry: Arc::clone(&source.registry),
        registry_records: Default::default(),
        workspaces: Default::default(),
        sessions: Default::default(),
        subagent_lock: tokio::sync::Mutex::new(()),
        browser: Arc::clone(&source.browser),
        lsp: Arc::clone(&source.lsp),
        codegraph: source.codegraph.clone(),
        checkpoints: Arc::clone(&source.checkpoints),
        git: Arc::clone(&source.git),
        extension: Arc::clone(&source.extension),
        supervisor: Arc::clone(&source.supervisor),
        hooks: Default::default(),
        startup: Default::default(),
    });
    let weak = Arc::downgrade(&sessions);
    let workspace = source.registry.open(&root).expect("open");
    let host = HostCodeBridge::for_sessions(Arc::clone(&sessions), Some(Arc::clone(&workspace)));
    let graph = SessionGraph::new(
        host,
        workspace.id().clone(),
        sessions.codegraph.clone(),
        Arc::clone(&sessions.supervisor),
    );
    let index = graph.index_for_test().await.expect("index");
    workspace.stop_watcher();

    drop(graph);
    drop(workspace);
    drop(source);
    drop(sessions);
    drop(state);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        weak.upgrade().is_none(),
        "the opened code graph index must not keep its host Sessions alive"
    );
    assert!(index.workspace().opening != 0);
}
