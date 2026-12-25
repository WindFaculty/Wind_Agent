//! The index service against real files and a real watcher. The analysis steps
//! are stand-ins, so these check which contents reach the graph, not what the
//! graph says about them.

#![cfg(windows)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use windagent_code_api::{GraphLanguage, GraphState};
use windagent_codegraph::facts::FileFacts;
use windagent_codegraph::graph::Graph;
use windagent_codegraph::project::{ManifestFacts, read_manifest};
use windagent_codegraph::semantic::SemanticIndex;
use windagent_disk::ProfileRoot;
use windagent_runtime_host::code::{CodeFiles, CodeUpdates, workspace_ref};
use windagent_runtime_host::codegraph::{Change, Limits, Pipeline, View, WorkspaceIndex};
use windagent_workspace::{ChangeSetDraft, Edit, Workspace, WorkspaceRegistry, read_text, resolve};

const SETTLE: Duration = Duration::from_secs(5);

fn open_index(
    registry: &Arc<WorkspaceRegistry>,
    workspace: &Workspace,
    cache: PathBuf,
    pipeline: Pipeline,
    limits: Limits,
    changes: tokio::sync::mpsc::UnboundedSender<Change>,
) -> Arc<WorkspaceIndex> {
    let profile = registry.profile().clone();
    let audit = Arc::new(windagent_audit::AuditLog::open(profile).expect("audit"));
    let updates = CodeUpdates {
        lsp: unbounded_channel().0,
        graph: unbounded_channel().0,
    };
    let files = CodeFiles::for_test(Arc::clone(registry), audit, updates);
    let workspace = workspace_ref(workspace);
    WorkspaceIndex::open(files, workspace, cache, pipeline, limits, changes)
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn extract(path: &str, language: GraphLanguage, text: &str) -> FileFacts {
    assert!(!text.contains("make the extractor panic"));
    FileFacts {
        path: path.to_string(),
        language,
        content_hash: digest(text.as_bytes()),
        lines: text.lines().count() as u32,
        partial: false,
        symbols: Vec::new(),
        calls: Vec::new(),
        imports: Vec::new(),
        fields: Vec::new(),
        channels: Vec::new(),
    }
}

fn build(files: Vec<Arc<FileFacts>>, _: &[Arc<ManifestFacts>], _: Option<&SemanticIndex>) -> Graph {
    Graph {
        files,
        ..Graph::default()
    }
}

const STAND_IN: Pipeline = Pipeline {
    extract,
    read_manifest,
    build,
};

struct Fixture {
    dir: tempfile::TempDir,
    registry: Arc<WorkspaceRegistry>,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let registry = Arc::new(WorkspaceRegistry::new(ProfileRoot::new(
            dir.path().join("profile"),
        )));
        Self { dir, registry }
    }

    fn workspace(&self, name: &str) -> Arc<Workspace> {
        let root = self.dir.path().join(name);
        std::fs::create_dir_all(&root).expect("root");
        self.registry.open(&root).expect("open workspace")
    }

    fn open(&self, workspace: &Arc<Workspace>) -> (Arc<WorkspaceIndex>, UnboundedReceiver<Change>) {
        let (changes, published) = unbounded_channel();
        let cache = self.dir.path().join("cache");
        let index = open_index(
            &self.registry,
            workspace,
            cache,
            STAND_IN,
            Limits::default(),
            changes,
        );
        (index, published)
    }
}

fn write(workspace: &Workspace, path: &str, text: &str) {
    let file = workspace.root().join(path);
    std::fs::create_dir_all(file.parent().expect("parent")).expect("parent dir");
    std::fs::write(file, text).expect("write");
}

fn contents(view: &View) -> BTreeMap<String, String> {
    view.graph
        .files
        .iter()
        .map(|file| (file.path.clone(), file.content_hash.clone()))
        .collect()
}

/// What a clean scan should find: every `.rs` file below the root.
fn on_disk(root: &Path) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let mut folders = vec![PathBuf::from(root)];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).expect("read dir") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let relative = path.strip_prefix(root).expect("below root");
                let relative = relative.to_string_lossy().replace('\\', "/");
                found.insert(relative, digest(&std::fs::read(&path).expect("read")));
            }
        }
    }
    found
}

async fn ready(index: &WorkspaceIndex) -> View {
    let view = index.sync().await;
    assert_eq!(view.state, GraphState::Ready, "{:?}", view.message);
    view
}

async fn wait_for_disk(index: &WorkspaceIndex, root: &Path, context: &str) {
    let started = Instant::now();
    loop {
        let view = index.sync().await;
        let expected = on_disk(root);
        if contents(&view) == expected {
            return;
        }
        assert!(
            started.elapsed() < SETTLE,
            "{context}: graph {:?}\ndisk {expected:?}",
            contents(&view)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

struct Random(u64);

impl Random {
    fn below(&mut self, bound: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (self.0 >> 33) as usize % bound
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn random_edit_sequences_end_like_a_clean_scan() {
    const FOLDERS: [&str; 3] = ["a", "b", "c/deep"];
    let fixture = Fixture::new();
    let workspace = fixture.workspace("ws");
    let root = workspace.root().to_path_buf();
    let (index, _changes) = fixture.open(&workspace);
    ready(&index).await;
    let mut random = Random(0x5eed);
    let mut history: Vec<(PathBuf, Vec<u8>)> = Vec::new();

    for sequence in 0..100 {
        for _ in 0..1 + random.below(4) {
            let existing: Vec<PathBuf> = on_disk(&root).keys().map(|p| root.join(p)).collect();
            let name = format!("{}/f{}.rs", FOLDERS[random.below(3)], random.below(8));
            let pick =
                (!existing.is_empty()).then(|| &existing[random.below(existing.len().max(1))]);
            match (random.below(6), pick) {
                (1, Some(file)) => {
                    history.push((file.clone(), std::fs::read(file).expect("read")));
                    std::fs::write(file, format!("// edit {sequence}\n")).expect("edit");
                }
                (2, Some(file)) => {
                    let to = root.join(&name);
                    std::fs::create_dir_all(to.parent().expect("parent")).expect("dir");
                    std::fs::rename(file, to).expect("rename");
                }
                (3, Some(file)) => {
                    history.push((file.clone(), std::fs::read(file).expect("read")));
                    std::fs::remove_file(file).expect("delete");
                }
                (4, _) if !history.is_empty() => {
                    let (file, bytes) = history.remove(random.below(history.len()));
                    std::fs::create_dir_all(file.parent().expect("parent")).expect("dir");
                    std::fs::write(file, bytes).expect("undo");
                }
                (5, _) => {
                    // A whole folder moves away or comes back.
                    let (from, to) = (root.join("a"), root.join("moved"));
                    if from.is_dir() && !to.exists() {
                        std::fs::rename(from, to).expect("rename folder");
                    } else if to.is_dir() && !from.exists() {
                        std::fs::rename(to, from).expect("rename folder back");
                    }
                }
                _ => write(&workspace, &name, &format!("// new {sequence}\n")),
            }
        }
        wait_for_disk(&index, &root, &format!("sequence {sequence}")).await;
    }

    let (clean, _changes) = fixture.open(&workspace);
    assert_eq!(
        contents(&ready(&index).await),
        contents(&ready(&clean).await)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_query_right_after_a_commit_sees_it() {
    let fixture = Fixture::new();
    let workspace = fixture.workspace("ws");
    write(&workspace, "lib.rs", "v1\n");
    let (index, _changes) = fixture.open(&workspace);
    ready(&index).await;

    for version in 2..8 {
        let text = format!("v{version}\n");
        let resolved = resolve(&workspace, "lib.rs", None).expect("resolve");
        let base = match read_text(&workspace, &resolved).expect("read") {
            windagent_workspace::ReadResult::Text(read) => read.version,
            other => panic!("not text: {other:?}"),
        };
        let changeset = ChangeSetDraft::new(Arc::clone(&workspace))
            .update("lib.rs", &base, Edit::Text(text.clone()))
            .expect("edit")
            .build()
            .expect("build");
        workspace.commit(changeset).await.expect("commit");

        let view = ready(&index).await;
        assert_eq!(contents(&view)["lib.rs"], digest(text.as_bytes()));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn build_output_ignored_files_and_rewrites_publish_nothing() {
    let fixture = Fixture::new();
    let workspace = fixture.workspace("ws");
    write(&workspace, ".gitignore", "generated.rs\n");
    write(&workspace, "lib.rs", "v1\n");
    write(&workspace, "generated.rs", "ignored\n");
    let (index, mut changes) = fixture.open(&workspace);
    let before = ready(&index).await;
    assert_eq!(contents(&before).keys().collect::<Vec<_>>(), ["lib.rs"]);
    while changes.try_recv().is_ok() {}

    for n in 0..500 {
        write(&workspace, &format!("target/debug/out{n}.rs"), "x\n");
        write(&workspace, &format!("node_modules/p/m{n}.js"), "x\n");
    }
    write(&workspace, "lib.rs", "v1\n");
    write(&workspace, "generated.rs", "still ignored\n");
    tokio::time::sleep(Duration::from_secs(2)).await;

    assert_eq!(ready(&index).await.snapshot, before.snapshot);
    assert!(changes.try_recv().is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_published_change_names_the_files() {
    let fixture = Fixture::new();
    let workspace = fixture.workspace("ws");
    write(&workspace, "a.rs", "1\n");
    write(&workspace, "b.rs", "1\n");
    let (index, mut changes) = fixture.open(&workspace);
    ready(&index).await;
    let first = changes.recv().await.expect("first scan");
    assert!(first.changed_files.is_empty());

    write(&workspace, "b.rs", "2\n");
    let next = tokio::time::timeout(SETTLE, changes.recv())
        .await
        .expect("published without a query")
        .expect("open");
    assert_eq!(next.changed_files, ["b.rs"]);
    assert_eq!(next.snapshot, first.snapshot + 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn files_that_cannot_be_indexed_are_listed_as_skipped() {
    let fixture = Fixture::new();
    let workspace = fixture.workspace("ws");
    write(&workspace, "ok.rs", "fine\n");
    write(&workspace, "bad.rs", "make the extractor panic\n");
    write(&workspace, "big.rs", &"x".repeat(1_600_000));
    std::fs::write(workspace.root().join("latin1.rs"), [0xff, 0xfe, 0x41]).expect("write");
    let (index, _changes) = fixture.open(&workspace);

    let view = ready(&index).await;

    assert_eq!(contents(&view).keys().collect::<Vec<_>>(), ["ok.rs"]);
    let skipped: Vec<_> = view.skipped.iter().map(|s| s.path.as_str()).collect();
    assert_eq!(skipped, ["bad.rs", "big.rs", "latin1.rs"]);
    assert_eq!(view.skipped_total, 3);
}

fn junction(link: &Path, target: &Path) {
    let output = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .expect("run mklink");
    assert!(output.status.success(), "{output:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn files_behind_a_junction_out_of_the_workspace_are_never_read() {
    let fixture = Fixture::new();
    let outside = fixture.dir.path().join("outside");
    std::fs::create_dir_all(&outside).expect("outside");
    std::fs::write(outside.join("private.rs"), "make the extractor panic\n").expect("write");
    let workspace = fixture.workspace("ws");
    write(&workspace, "ok.rs", "fine\n");
    junction(&workspace.root().join("before"), &outside);
    let (index, _changes) = fixture.open(&workspace);

    let first = ready(&index).await;
    assert_eq!(contents(&first).keys().collect::<Vec<_>>(), ["ok.rs"]);
    // Reading it would panic the extractor and list it as skipped.
    assert_eq!(first.skipped_total, 0, "{:?}", first.skipped);

    junction(&workspace.root().join("after"), &outside);
    std::fs::write(outside.join("private.rs"), "make the extractor panic 2\n").expect("write");
    write(&workspace, "later.rs", "fine too\n");
    let started = Instant::now();
    let second = loop {
        let view = ready(&index).await;
        if contents(&view).contains_key("later.rs") {
            break view;
        }
        assert!(started.elapsed() < SETTLE, "{:?}", contents(&view));
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(
        contents(&second).keys().collect::<Vec<_>>(),
        ["later.rs", "ok.rs"]
    );
    assert_eq!(second.skipped_total, 0, "{:?}", second.skipped);
}

#[tokio::test(flavor = "multi_thread")]
async fn reopening_and_a_second_workspace_stay_accurate() {
    let fixture = Fixture::new();
    let first = fixture.workspace("one");
    let second = fixture.workspace("two");
    write(&first, "one.rs", "1\n");
    write(&second, "two.rs", "2\n");
    let (index, _changes) = fixture.open(&first);
    let (other, _other_changes) = fixture.open(&second);
    assert_eq!(
        contents(&ready(&index).await).keys().collect::<Vec<_>>(),
        ["one.rs"]
    );
    assert_eq!(
        contents(&ready(&other).await).keys().collect::<Vec<_>>(),
        ["two.rs"]
    );

    drop(index);
    write(&first, "one.rs", "changed while closed\n");
    let (reopened, _changes) = fixture.open(&first);

    assert_eq!(contents(&ready(&reopened).await), on_disk(first.root()));
}

fn failing_build(
    _: Vec<Arc<FileFacts>>,
    _: &[Arc<ManifestFacts>],
    _: Option<&SemanticIndex>,
) -> Graph {
    panic!("a repository the resolver cannot handle");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_build_stays_visible() {
    let fixture = Fixture::new();
    let workspace = fixture.workspace("ws");
    write(&workspace, "a.rs", "x\n");
    let (changes, _published) = unbounded_channel();
    let pipeline = Pipeline {
        build: failing_build,
        ..STAND_IN
    };
    let cache = fixture.dir.path().join("cache");
    let limits = Limits::default();
    let index = open_index(
        &fixture.registry,
        &workspace,
        cache,
        pipeline,
        limits,
        changes,
    );
    assert_eq!(index.sync().await.state, GraphState::Failed);

    // Long enough for the next query to look at the files again.
    tokio::time::sleep(Duration::from_millis(2300)).await;

    assert_eq!(index.sync().await.state, GraphState::Failed);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repository_over_the_limit_says_what_it_left_out() {
    let fixture = Fixture::new();
    let workspace = fixture.workspace("ws");
    for path in ["a.rs", "b.rs", "deep/c.rs", "deep/er/d.rs"] {
        write(&workspace, path, "x\n");
    }
    let (changes, _published) = unbounded_channel();
    let limits = Limits {
        files: 2,
        bytes: 1024,
    };
    let cache = fixture.dir.path().join("cache");
    let index = open_index(
        &fixture.registry,
        &workspace,
        cache,
        STAND_IN,
        limits,
        changes,
    );

    let view = ready(&index).await;

    assert_eq!(contents(&view).keys().collect::<Vec<_>>(), ["a.rs", "b.rs"]);
    assert_eq!(view.skipped_total, 2);
    let message = view.message.expect("message");
    assert!(
        message.contains("2 files are not in the graph"),
        "{message}"
    );
}

fn slow_build(
    files: Vec<Arc<FileFacts>>,
    manifests: &[Arc<ManifestFacts>],
    semantic: Option<&SemanticIndex>,
) -> Graph {
    std::thread::sleep(Duration::from_millis(2500));
    build(files, manifests, semantic)
}

static SLOW_BUILDS: AtomicUsize = AtomicUsize::new(0);

fn counted_slow_build(
    files: Vec<Arc<FileFacts>>,
    manifests: &[Arc<ManifestFacts>],
    semantic: Option<&SemanticIndex>,
) -> Graph {
    SLOW_BUILDS.fetch_add(1, Ordering::SeqCst);
    slow_build(files, manifests, semantic)
}

#[tokio::test(flavor = "multi_thread")]
async fn slow_rebuilds_are_spaced_and_do_not_block_queries() {
    let fixture = Fixture::new();
    let workspace = fixture.workspace("ws");
    write(&workspace, "a.rs", "0\n");
    let (changes, _published) = unbounded_channel();
    let pipeline = Pipeline {
        build: counted_slow_build,
        ..STAND_IN
    };
    let cache = fixture.dir.path().join("cache");
    let limits = Limits::default();
    let index = open_index(
        &fixture.registry,
        &workspace,
        cache,
        pipeline,
        limits,
        changes,
    );
    while index.sync().await.snapshot == 0 {}

    let started = Instant::now();
    let mut slowest = Duration::ZERO;
    let mut last = String::new();
    for n in 1.. {
        if started.elapsed() > Duration::from_secs(12) {
            break;
        }
        last = format!("{n}\n");
        write(&workspace, "a.rs", &last);
        tokio::time::sleep(Duration::from_millis(300)).await;
        let asked = Instant::now();
        let view = index.sync().await;
        slowest = slowest.max(asked.elapsed());
        assert_eq!(
            view.state,
            GraphState::Indexing,
            "a stale graph must say so"
        );
    }

    assert!(
        slowest < Duration::from_millis(500),
        "a query took {slowest:?}"
    );
    // 2.5 s building and 2.5 s apart: at most three in 12 s, plus the first.
    let builds = SLOW_BUILDS.load(Ordering::SeqCst);
    assert!(builds <= 4, "{builds} builds");
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let view = index.view();
        if view.state == GraphState::Ready && contents(&view)["a.rs"] == digest(last.as_bytes()) {
            break;
        }
        assert!(Instant::now() < deadline, "the last save never arrived");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_query_during_the_first_scan_says_so_and_a_change_follows() {
    let fixture = Fixture::new();
    let workspace = fixture.workspace("ws");
    write(&workspace, "a.rs", "x\n");
    let (changes, mut published) = unbounded_channel();
    let pipeline = Pipeline {
        build: slow_build,
        ..STAND_IN
    };
    let cache = fixture.dir.path().join("cache");
    let limits = Limits::default();
    let index = open_index(
        &fixture.registry,
        &workspace,
        cache,
        pipeline,
        limits,
        changes,
    );

    let early = index.sync().await;

    // Snapshot 0 is how a caller tells "not built yet" from "no files".
    assert_eq!(early.snapshot, 0);
    assert_eq!(early.state, GraphState::Indexing);
    let change = tokio::time::timeout(SETTLE, published.recv())
        .await
        .expect("announced")
        .expect("open");
    assert_eq!(change.snapshot, 1);
    assert_eq!(index.sync().await.graph.files.len(), 1);
}

static MANIFESTS_SEEN: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

fn record_manifests(
    files: Vec<Arc<FileFacts>>,
    manifests: &[Arc<ManifestFacts>],
    semantic: Option<&SemanticIndex>,
) -> Graph {
    *MANIFESTS_SEEN.lock().expect("lock") = manifests
        .iter()
        .map(|m| (m.path.clone(), m.content_hash.clone()))
        .collect();
    build(files, manifests, semantic)
}

#[tokio::test(flavor = "multi_thread")]
async fn manifests_reach_the_resolver_and_their_changes_rebuild() {
    let fixture = Fixture::new();
    let workspace = fixture.workspace("ws");
    write(&workspace, "src/lib.rs", "x\n");
    let cargo = |name: &str| format!("[package]\nname = \"{name}\"\n");
    write(&workspace, "Cargo.toml", &cargo("one"));
    write(&workspace, "web/package.json", "{\"name\": \"web\"}\n");
    write(
        &workspace,
        "node_modules/p/package.json",
        "{\"name\": \"p\"}\n",
    );
    let (changes, mut published) = unbounded_channel();
    let pipeline = Pipeline {
        build: record_manifests,
        ..STAND_IN
    };
    let cache = fixture.dir.path().join("cache");
    let limits = Limits::default();
    let index = open_index(
        &fixture.registry,
        &workspace,
        cache,
        pipeline,
        limits,
        changes,
    );
    let view = ready(&index).await;
    published.recv().await.expect("first scan");
    let seen = || MANIFESTS_SEEN.lock().expect("lock").clone();
    let paths: Vec<String> = seen().into_iter().map(|(path, _)| path).collect();
    assert_eq!(paths, ["Cargo.toml", "web/package.json"]);
    assert_eq!(view.graph.files.len(), 1, "a manifest is not a source file");

    write(&workspace, "Cargo.toml", &cargo("two"));
    let change = tokio::time::timeout(SETTLE, published.recv())
        .await
        .expect("rebuilt")
        .expect("open");

    assert_eq!(change.changed_files, ["Cargo.toml"]);
    assert_eq!(seen()[0].1, digest(cargo("two").as_bytes()));
}

/// Costs on a real checkout, read only:
/// `WINDAGENT_CG_REPO=<path> cargo test --release -p windagent-runtime-host
/// --test it codegraph_index:: -- --ignored --nocapture`
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs WINDAGENT_CG_REPO"]
async fn measure_reconciliation_on_a_real_repository() {
    let repository = std::env::var("WINDAGENT_CG_REPO").expect("WINDAGENT_CG_REPO");
    let fixture = Fixture::new();
    let workspace = fixture.registry.open(&repository).expect("open");

    let started = Instant::now();
    let (index, _changes) = fixture.open(&workspace);
    let view = loop {
        let view = index.sync().await;
        if view.snapshot > 0 {
            break view;
        }
    };
    println!(
        "first scan: {} files, {:?}",
        view.graph.files.len(),
        started.elapsed()
    );

    let mut walks = Vec::new();
    let mut stats = Vec::new();
    for _ in 0..20 {
        let started = Instant::now();
        let listed = windagent_workspace::search::walk_files(&workspace, false).expect("walk");
        walks.push(started.elapsed());
        let started = Instant::now();
        for file in &view.graph.files {
            let _ = std::fs::symlink_metadata(workspace.root().join(&file.path));
        }
        stats.push(started.elapsed());
        assert!(!listed.is_empty());
    }
    for (name, mut times) in [("walk", walks), ("stat of known files", stats)] {
        times.sort();
        println!("{name}: median {:?}, p95 {:?}", times[10], times[18]);
    }
}

/// Every indexed source file below the root, by relative path.
fn sources(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut folders = vec![PathBuf::from(root)];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).expect("read dir") {
            let path = entry.expect("entry").path();
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if name.starts_with('.') || ["target", "node_modules", "dist"].contains(&&*name) {
                continue;
            }
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|e| e == "rs" || e == "ts") {
                let relative = path.strip_prefix(root).expect("below root");
                found.push(relative.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    found.sort();
    found
}

fn shape(view: &View) -> (BTreeMap<String, String>, String) {
    (contents(view), format!("{:?}", view.graph.edges))
}

/// The same sequences with the real analysis, on a throwaway copy:
/// `WINDAGENT_CG_COPY=<git clone> cargo test --release ... -- --ignored`
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs WINDAGENT_CG_COPY, a throwaway checkout that gets edited"]
async fn real_analysis_matches_a_clean_scan_after_edit_sequences() {
    let copy = std::env::var("WINDAGENT_CG_COPY").expect("WINDAGENT_CG_COPY");
    let fixture = Fixture::new();
    let workspace = fixture.registry.open(&copy).expect("open");
    let root = workspace.root().to_path_buf();
    let open = |name: &str| {
        let (changes, published) = unbounded_channel();
        let cache = fixture.dir.path().join(name);
        let pipeline = Pipeline::default();
        let index = open_index(
            &fixture.registry,
            &workspace,
            cache,
            pipeline,
            Limits::default(),
            changes,
        );
        (index, published)
    };
    let (index, _changes) = open("cache");
    while index.sync().await.snapshot == 0 {}
    let mut random = Random(0x5eed);
    let mut history: Vec<(String, Vec<u8>)> = Vec::new();
    let mut slowest = Duration::ZERO;

    for sequence in 0..100 {
        let mut touched = Vec::new();
        for step in 0..1 + random.below(3) {
            let existing = sources(&root);
            let file = existing[random.below(existing.len())].clone();
            let new = format!("crates/codegraph/src/probe_{}.rs", random.below(6));
            match random.below(5) {
                0 => {
                    let bytes = std::fs::read(root.join(&file)).expect("read");
                    let mut edited = bytes.clone();
                    edited.extend(format!("\nfn probe_{sequence}_{step}() {{}}\n").bytes());
                    std::fs::write(root.join(&file), edited).expect("edit");
                    history.push((file.clone(), bytes));
                    touched.push(file);
                }
                1 => {
                    let to = format!("{file}.moved.rs");
                    std::fs::rename(root.join(&file), root.join(&to)).expect("rename");
                    touched.extend([file, to]);
                }
                2 => {
                    history.push((file.clone(), std::fs::read(root.join(&file)).expect("read")));
                    std::fs::remove_file(root.join(&file)).expect("delete");
                    touched.push(file);
                }
                3 if !history.is_empty() => {
                    let (file, bytes) = history.remove(random.below(history.len()));
                    std::fs::create_dir_all(root.join(&file).parent().expect("parent"))
                        .expect("dir");
                    std::fs::write(root.join(&file), bytes).expect("undo");
                    touched.push(file);
                }
                _ => {
                    write(
                        &workspace,
                        &new,
                        &format!("pub fn fresh_{sequence}() {{}}\n"),
                    );
                    touched.push(new);
                }
            }
        }
        let started = Instant::now();
        loop {
            let view = index.sync().await;
            let graph = contents(&view);
            let current = touched.iter().all(|path| {
                let disk = std::fs::read(root.join(path)).ok().map(|b| digest(&b));
                graph.get(path) == disk.as_ref()
            });
            if current && view.state == GraphState::Ready {
                break;
            }
            assert!(
                started.elapsed() < SETTLE,
                "sequence {sequence}: {touched:?}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        slowest = slowest.max(started.elapsed());
        if sequence % 10 == 9 {
            // Let late watcher events land before comparing.
            tokio::time::sleep(Duration::from_secs(1)).await;
            let (clean, _changes) = open("clean");
            let expected = loop {
                let view = clean.sync().await;
                if view.snapshot > 0 {
                    break view;
                }
            };
            let actual = ready(&index).await;
            assert!(
                shape(&actual) == shape(&expected),
                "sequence {sequence} differs"
            );
            println!(
                "sequence {sequence}: {} files, {} edges, matches",
                expected.graph.files.len(),
                expected.graph.edges.len()
            );
        }
    }
    println!("slowest wait after a sequence: {slowest:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn watcher_never_indexes_secret_files_created_while_running() {
    let fixture = Fixture::new();
    let workspace = fixture.workspace("secret-ws");
    write(&workspace, "lib.rs", "pub fn visible() {}\n");
    let (index, _changes) = fixture.open(&workspace);
    let view = ready(&index).await;
    assert!(contents(&view).contains_key("lib.rs"));

    write(&workspace, ".env", "API_KEY=not-for-the-graph\n");
    write(&workspace, "id_rsa", "-----BEGIN PRIVATE KEY-----\n");
    let started = Instant::now();
    loop {
        let view = index.sync().await;
        let indexed = contents(&view);
        if indexed.contains_key("lib.rs") && started.elapsed() >= Duration::from_millis(800) {
            assert!(!indexed.contains_key(".env"), "{indexed:?}");
            assert!(!indexed.contains_key("id_rsa"), "{indexed:?}");
            break;
        }
        assert!(
            started.elapsed() < SETTLE,
            "secret files reached the graph or graph never settled: {indexed:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
