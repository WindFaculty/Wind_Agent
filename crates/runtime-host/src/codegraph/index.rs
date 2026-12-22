//! The index of one workspace.
//!
//! One task owns the per-file facts. A refresh reconciles them with the disk:
//! it re-reads the files the watcher named and, at intervals, checks the size
//! and modification time of every known file or lists the workspace again,
//! because the watcher can lose events without saying so. A new graph is
//! published when a hash changed.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime};

use sha2::{Digest, Sha256};
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use windagent_codegraph::extract::language_of;
use windagent_codegraph::facts::FileFacts;
use windagent_codegraph::graph::Graph;
use windagent_codegraph::semantic::SemanticIndex;
use windagent_protocol::v3::{GraphLanguage, GraphSemanticState, GraphSkippedFile, GraphState};
use windagent_workspace::{Workspace, WorkspaceEvent};

use super::cache::{self, TypeCheck};

const COALESCE: Duration = Duration::from_millis(150);
/// How long a query waits for pending changes before taking the old graph.
const QUERY_WAIT: Duration = Duration::from_secs(2);
/// How stale a query may find the stamps of known files.
const STAT_INTERVAL: Duration = Duration::from_secs(2);
/// How stale a query may find the list of files.
const WALK_INTERVAL: Duration = Duration::from_secs(10);
/// Larger files are generated or minified.
const MAX_FILE_BYTES: u64 = 1_500_000;
const MAX_SKIPPED_LISTED: usize = 50;
const EXCLUDED_DIRS: [&str; 3] = ["node_modules", "target", "dist"];

/// The two analysis steps, injectable so the service is testable on its own.
#[derive(Debug, Clone, Copy)]
pub struct Pipeline {
    pub extract: fn(&str, GraphLanguage, &str) -> FileFacts,
    pub build: fn(Vec<Arc<FileFacts>>, Option<&SemanticIndex>) -> Graph,
}

impl Default for Pipeline {
    fn default() -> Self {
        Self {
            extract: windagent_codegraph::extract::extract,
            build: windagent_codegraph::resolve::build,
        }
    }
}

/// What a query sees.
#[derive(Debug, Clone)]
pub struct View {
    pub graph: Arc<Graph>,
    /// 0 until the first graph.
    pub snapshot: u64,
    pub state: GraphState,
    pub semantic: GraphSemanticState,
    pub semantic_files: u64,
    /// At most [`MAX_SKIPPED_LISTED`] entries.
    pub skipped: Arc<Vec<GraphSkippedFile>>,
    pub skipped_total: u64,
    pub last_index_ms: u64,
    pub message: Option<String>,
}

/// A published graph, or a change of state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub snapshot: u64,
    pub state: GraphState,
    pub semantic: GraphSemanticState,
    /// Empty after the first scan.
    pub changed_files: Vec<String>,
}

enum Command {
    /// The watcher is up; look for what changed before it was.
    Watching,
    Sync(oneshot::Sender<View>),
    /// Content hashes by path, for a type check about to start.
    Hashes(oneshot::Sender<HashMap<String, String>>),
    Semantic {
        state: GraphSemanticState,
        check: Option<Box<TypeCheck>>,
        message: Option<String>,
    },
}

/// Handle to the task that indexes one workspace. Dropping it stops the task.
pub struct WorkspaceIndex {
    workspace: Arc<Workspace>,
    cache_dir: PathBuf,
    view: Arc<RwLock<View>>,
    commands: mpsc::UnboundedSender<Command>,
    cancel: CancellationToken,
}

impl Drop for WorkspaceIndex {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl WorkspaceIndex {
    /// Starts indexing `workspace`. Needs a Tokio runtime.
    pub fn open(
        workspace: Arc<Workspace>,
        cache_dir: PathBuf,
        pipeline: Pipeline,
        changes: mpsc::UnboundedSender<Change>,
    ) -> Arc<Self> {
        let view = Arc::new(RwLock::new(View {
            graph: Arc::new(Graph::default()),
            snapshot: 0,
            state: GraphState::Indexing,
            semantic: GraphSemanticState::Idle,
            semantic_files: 0,
            skipped: Arc::new(Vec::new()),
            skipped_total: 0,
            last_index_ms: 0,
            message: None,
        }));
        let (commands, receiver) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        let indexer = Indexer {
            // Subscribing before the first scan loses nothing in between.
            events: workspace.subscribe(),
            workspace: Arc::clone(&workspace),
            cache_dir: cache_dir.clone(),
            pipeline,
            view: Arc::clone(&view),
            changes,
            files: BTreeMap::new(),
            semantic: None,
            semantic_state: GraphSemanticState::Idle,
            semantic_message: None,
            forced: HashSet::new(),
            due: None,
            walk_needed: true,
            last_stat: Instant::now(),
            last_walk: Instant::now(),
        };
        tokio::spawn(indexer.run(receiver, cancel.clone()));
        // Setting up the watcher walks the whole tree, so the first scan does
        // not wait for it. Without one, queries still find changes.
        let watched = Arc::clone(&workspace);
        let started = commands.clone();
        tokio::task::spawn_blocking(move || {
            if watched.start_watcher().is_ok() {
                let _ = started.send(Command::Watching);
            }
        });
        Arc::new(Self {
            workspace,
            cache_dir,
            view,
            commands,
            cancel,
        })
    }

    pub fn workspace(&self) -> &Arc<Workspace> {
        &self.workspace
    }

    pub(super) fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    /// Ends the task even while a type check still holds this handle.
    pub(super) fn stop(&self) {
        self.cancel.cancel();
    }

    pub(super) fn cancel_token(&self) -> CancellationToken {
        self.cancel.child_token()
    }

    /// The last published graph, without looking at the disk.
    pub fn view(&self) -> View {
        read_view(&self.view)
    }

    /// The graph including the changes reported before this call, and any
    /// other change older than the reconciliation intervals. After two seconds
    /// of work the previous graph is returned in state `indexing`.
    pub async fn sync(&self) -> View {
        let (reply, answer) = oneshot::channel();
        if self.commands.send(Command::Sync(reply)).is_ok()
            && let Ok(Ok(view)) = tokio::time::timeout(QUERY_WAIT, answer).await
        {
            return view;
        }
        let mut view = self.view();
        if view.state != GraphState::Failed {
            view.state = GraphState::Indexing;
        }
        view
    }

    /// Content hashes of the Rust files as they are on disk now.
    pub(super) async fn hashes(&self) -> HashMap<String, String> {
        let (reply, answer) = oneshot::channel();
        if self.commands.send(Command::Hashes(reply)).is_err() {
            return HashMap::new();
        }
        answer.await.unwrap_or_default()
    }

    pub(super) fn set_semantic(
        &self,
        state: GraphSemanticState,
        check: Option<TypeCheck>,
        message: Option<String>,
    ) {
        // Visible at once, so that a second refresh sees `running`.
        if let Ok(mut view) = self.view.write() {
            view.semantic = state;
            view.message.clone_from(&message);
        }
        let _ = self.commands.send(Command::Semantic {
            state,
            check: check.map(Box::new),
            message,
        });
    }
}

fn read_view(view: &RwLock<View>) -> View {
    view.read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

#[derive(Clone)]
struct Entry {
    stamp: (u64, Option<SystemTime>),
    hash: String,
    content: Result<Arc<FileFacts>, &'static str>,
}

/// How much of the workspace a refresh looks at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Depth {
    /// Only the files the watcher named.
    Named,
    /// The stamps of every known file.
    Known,
    /// The list of files too.
    All,
}

struct Scan {
    files: BTreeMap<String, Entry>,
    changed: Vec<String>,
}

struct Indexer {
    workspace: Arc<Workspace>,
    cache_dir: PathBuf,
    pipeline: Pipeline,
    view: Arc<RwLock<View>>,
    changes: mpsc::UnboundedSender<Change>,
    events: broadcast::Receiver<WorkspaceEvent>,
    files: BTreeMap<String, Entry>,
    semantic: Option<Arc<TypeCheck>>,
    semantic_state: GraphSemanticState,
    semantic_message: Option<String>,
    /// Paths to re-read even if their stamp did not move.
    forced: HashSet<String>,
    due: Option<tokio::time::Instant>,
    walk_needed: bool,
    last_stat: Instant,
    last_walk: Instant,
}

impl Indexer {
    async fn run(
        mut self,
        mut commands: mpsc::UnboundedReceiver<Command>,
        cancel: CancellationToken,
    ) {
        let cache_dir = self.cache_dir.clone();
        self.semantic = tokio::task::spawn_blocking(move || cache::load(&cache_dir).map(Arc::new))
            .await
            .unwrap_or_default();
        self.refresh(Depth::All).await;
        loop {
            let due = self.due;
            tokio::select! {
                () = cancel.cancelled() => break,
                command = commands.recv() => {
                    let Some(command) = command else { break };
                    self.handle(command, &mut commands).await;
                }
                event = self.events.recv() => match event {
                    Ok(event) => self.note(event),
                    Err(RecvError::Lagged(_)) => self.rescan(),
                    Err(RecvError::Closed) => break,
                },
                () = tokio::time::sleep_until(due.unwrap_or_else(tokio::time::Instant::now)),
                    if due.is_some() => {
                        let depth = if self.walk_needed { Depth::All } else { Depth::Named };
                        self.refresh(depth).await;
                    }
            }
        }
    }

    async fn handle(&mut self, first: Command, commands: &mut mpsc::UnboundedReceiver<Command>) {
        let mut waiting = Vec::new();
        let mut hashing = Vec::new();
        let mut rebuild = false;
        let mut next = Some(first);
        while let Some(command) = next {
            match command {
                Command::Watching => self.rescan(),
                Command::Sync(reply) => waiting.push(reply),
                Command::Hashes(reply) => hashing.push(reply),
                Command::Semantic {
                    state,
                    check,
                    message,
                } => {
                    self.semantic_state = state;
                    self.semantic_message = message;
                    if let Some(check) = check {
                        self.semantic = Some(Arc::from(check));
                        rebuild = true;
                    }
                    if !rebuild {
                        self.announce_semantic();
                    }
                }
            }
            next = commands.try_recv().ok();
        }
        if !waiting.is_empty() || !hashing.is_empty() {
            loop {
                match self.events.try_recv() {
                    Ok(event) => self.note(event),
                    Err(TryRecvError::Lagged(_)) => self.rescan(),
                    Err(TryRecvError::Empty | TryRecvError::Closed) => break,
                }
            }
            let depth = if self.walk_needed
                || !hashing.is_empty()
                || self.last_walk.elapsed() >= WALK_INTERVAL
            {
                Some(Depth::All)
            } else if self.last_stat.elapsed() >= STAT_INTERVAL {
                Some(Depth::Known)
            } else {
                (!self.forced.is_empty()).then_some(Depth::Named)
            };
            if let Some(depth) = depth {
                self.refresh(depth).await;
            }
        }
        if rebuild {
            self.publish(Vec::new(), Instant::now()).await;
        }
        for reply in waiting {
            let _ = reply.send(read_view(&self.view));
        }
        for reply in hashing {
            let hashes = self
                .files
                .iter()
                .filter(|(path, _)| path.ends_with(".rs"))
                .map(|(path, entry)| (path.clone(), entry.hash.clone()))
                .collect();
            let _ = reply.send(hashes);
        }
    }

    fn note(&mut self, event: WorkspaceEvent) {
        match event {
            WorkspaceEvent::FilesChanged { paths, .. } => {
                for path in paths {
                    self.note_path(path);
                }
            }
            WorkspaceEvent::RescanNeeded => self.rescan(),
        }
    }

    /// Build output is rejected before anything touches the disk.
    fn note_path(&mut self, path: String) {
        if is_excluded(&path) {
            return;
        }
        if self.files.contains_key(&path) {
            self.forced.insert(path);
        } else if language_of(&path).is_some() || path.ends_with(".gitignore") {
            self.walk_needed = true;
        } else {
            // A folder that appeared, vanished or was renamed arrives as its
            // own path only. One that merely changed needs nothing.
            let prefix = format!("{path}/");
            let known = self
                .files
                .range(prefix.clone()..)
                .next()
                .is_some_and(|(file, _)| file.starts_with(&prefix));
            if known == self.workspace.root().join(&path).is_dir() {
                return;
            }
            self.walk_needed = true;
        }
        self.schedule();
    }

    fn rescan(&mut self) {
        self.walk_needed = true;
        self.schedule();
    }

    fn schedule(&mut self) {
        self.due
            .get_or_insert_with(|| tokio::time::Instant::now() + COALESCE);
    }

    async fn refresh(&mut self, depth: Depth) {
        let started = Instant::now();
        self.due = None;
        let forced = std::mem::take(&mut self.forced);
        let workspace = Arc::clone(&self.workspace);
        let previous = self.files.clone();
        let extract = self.pipeline.extract;
        let scanned = tokio::task::spawn_blocking(move || {
            scan(&workspace, previous, &forced, depth, extract)
        })
        .await;
        let first = read_view(&self.view).snapshot == 0;
        match scanned {
            Ok(Ok(scan)) => {
                self.files = scan.files;
                if depth == Depth::All {
                    self.walk_needed = false;
                    self.last_walk = started;
                }
                if depth != Depth::Named {
                    self.last_stat = started;
                }
                if first {
                    self.publish(Vec::new(), started).await;
                } else if !scan.changed.is_empty() {
                    self.publish(scan.changed, started).await;
                } else if read_view(&self.view).state != GraphState::Ready {
                    self.set_state(GraphState::Ready, None);
                }
            }
            Ok(Err(message)) => self.set_state(GraphState::Failed, Some(message)),
            Err(_) => self.set_state(GraphState::Failed, Some("indexing stopped".into())),
        }
    }

    async fn publish(&mut self, changed_files: Vec<String>, started: Instant) {
        let mut facts = Vec::with_capacity(self.files.len());
        let mut skipped = Vec::new();
        for (path, entry) in &self.files {
            match &entry.content {
                Ok(file) => facts.push(Arc::clone(file)),
                Err(reason) => skipped.push(GraphSkippedFile {
                    path: path.clone(),
                    reason: (*reason).to_string(),
                }),
            }
        }
        let (semantic_files, expired, rust) = self.semantic_coverage(&facts);
        if self.semantic.is_some()
            && matches!(
                self.semantic_state,
                GraphSemanticState::Idle | GraphSemanticState::Ready | GraphSemanticState::Stale
            )
        {
            // Stale once more than 5% of the Rust files moved on.
            self.semantic_state = if expired * 20 > rust {
                GraphSemanticState::Stale
            } else {
                GraphSemanticState::Ready
            };
        }
        let build = self.pipeline.build;
        let semantic = self.semantic.clone();
        let Ok(graph) = tokio::task::spawn_blocking(move || {
            let current = facts
                .iter()
                .map(|file| (file.path.as_str(), file.content_hash.as_str()))
                .collect();
            let usable = semantic.map(|check| check.usable(&current));
            build(facts, usable.as_ref())
        })
        .await
        else {
            self.set_state(GraphState::Failed, Some("resolving calls failed".into()));
            return;
        };
        let skipped_total = skipped.len() as u64;
        skipped.truncate(MAX_SKIPPED_LISTED);
        let change = {
            let mut view = self
                .view
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            view.graph = Arc::new(graph);
            view.snapshot += 1;
            view.state = GraphState::Ready;
            view.semantic = self.semantic_state;
            view.semantic_files = semantic_files;
            view.skipped = Arc::new(skipped);
            view.skipped_total = skipped_total;
            view.last_index_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            view.message.clone_from(&self.semantic_message);
            Change {
                snapshot: view.snapshot,
                state: view.state,
                semantic: view.semantic,
                changed_files,
            }
        };
        let _ = self.changes.send(change);
    }

    /// `(files still covered, Rust files no longer covered, Rust files)`.
    fn semantic_coverage(&self, facts: &[Arc<FileFacts>]) -> (u64, u64, u64) {
        let Some(TypeCheck { index, .. }) = self.semantic.as_deref() else {
            return (0, 0, 0);
        };
        let (mut covered, mut rust) = (0, 0);
        for file in facts.iter().filter(|f| f.language == GraphLanguage::Rust) {
            rust += 1;
            if index
                .files
                .get(&file.path)
                .is_some_and(|known| known.content_hash == file.content_hash)
            {
                covered += 1;
            }
        }
        (covered, rust - covered, rust)
    }

    fn set_state(&self, state: GraphState, message: Option<String>) {
        let change = {
            let mut view = self
                .view
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            view.state = state;
            view.message = message.or_else(|| self.semantic_message.clone());
            Change {
                snapshot: view.snapshot,
                state,
                semantic: view.semantic,
                changed_files: Vec::new(),
            }
        };
        let _ = self.changes.send(change);
    }

    fn announce_semantic(&self) {
        let view = read_view(&self.view);
        let _ = self.changes.send(Change {
            snapshot: view.snapshot,
            state: view.state,
            semantic: self.semantic_state,
            changed_files: Vec::new(),
        });
    }
}

fn is_excluded(path: &str) -> bool {
    path.split('/').any(|part| EXCLUDED_DIRS.contains(&part))
}

/// One file to read.
struct Job {
    path: String,
    language: GraphLanguage,
    stamp: (u64, Option<SystemTime>),
}

fn scan(
    workspace: &Workspace,
    mut previous: BTreeMap<String, Entry>,
    forced: &HashSet<String>,
    depth: Depth,
    extract: fn(&str, GraphLanguage, &str) -> FileFacts,
) -> Result<Scan, String> {
    let candidates: Vec<String> = match depth {
        // Ignore rules, secret files and the workspace boundary.
        Depth::All => windagent_workspace::search::walk_files(workspace, false)
            .map_err(|error| format!("listing the workspace failed: {error}"))?
            .iter()
            .map(|relative| windagent_workspace::paths::path_string(relative))
            .filter(|path| !is_excluded(path))
            .collect(),
        Depth::Known => previous.keys().cloned().collect(),
        Depth::Named => forced.iter().cloned().collect(),
    };
    // Everything not looked at keeps its entry, unless the listing left it out.
    let mut files = BTreeMap::new();
    let mut jobs = Vec::new();
    let mut gone = Vec::new();
    for path in candidates {
        let Some(language) = language_of(&path) else {
            continue;
        };
        // A link may point outside the workspace.
        let metadata = std::fs::symlink_metadata(workspace.root().join(&path))
            .ok()
            .filter(std::fs::Metadata::is_file);
        let Some(metadata) = metadata else {
            gone.push(path);
            continue;
        };
        let stamp = (metadata.len(), metadata.modified().ok());
        match previous.get(&path) {
            Some(entry) if entry.stamp == stamp && !forced.contains(&path) => {
                if let Some(entry) = previous.remove(&path) {
                    files.insert(path, entry);
                }
            }
            _ => jobs.push(Job {
                path,
                language,
                stamp,
            }),
        }
    }

    let mut changed = Vec::new();
    for (path, entry) in read_all(workspace.root(), &jobs, &previous, extract)? {
        if previous
            .remove(&path)
            .is_none_or(|old| old.hash != entry.hash)
        {
            changed.push(path.clone());
        }
        files.insert(path, entry);
    }
    // A file that could not be read keeps its old facts and is retried.
    for job in &jobs {
        if let Some(mut entry) = previous.remove(&job.path) {
            entry.stamp = (0, None);
            files.insert(job.path.clone(), entry);
        }
    }
    if depth == Depth::All {
        // What is left was deleted or is now ignored.
        changed.extend(previous.into_keys());
    } else {
        for path in gone {
            if previous.remove(&path).is_some() {
                changed.push(path);
            }
        }
        files.append(&mut previous);
    }
    changed.sort();
    Ok(Scan { files, changed })
}

/// Reads and extracts on half of the cores, leaving the rest to the user.
fn read_all(
    root: &Path,
    jobs: &[Job],
    previous: &BTreeMap<String, Entry>,
    extract: fn(&str, GraphLanguage, &str) -> FileFacts,
) -> Result<Vec<(String, Entry)>, String> {
    let threads = std::thread::available_parallelism().map_or(1, |cores| cores.get() / 2);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let work = || {
        let mut done = Vec::new();
        while let Some(job) = jobs.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
            if let Some(entry) = read_one(root, job, previous.get(&job.path), extract) {
                done.push((job.path.clone(), entry));
            }
        }
        done
    };
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads.clamp(1, jobs.len().max(1)))
            .map(|_| scope.spawn(work))
            .collect();
        let mut all = Vec::with_capacity(jobs.len());
        for worker in workers {
            all.extend(worker.join().map_err(|_| "indexing stopped".to_string())?);
        }
        Ok(all)
    })
}

fn read_one(
    root: &Path,
    job: &Job,
    old: Option<&Entry>,
    extract: fn(&str, GraphLanguage, &str) -> FileFacts,
) -> Option<Entry> {
    let entry = |hash, content| Entry {
        stamp: job.stamp,
        hash,
        content,
    };
    if job.stamp.0 > MAX_FILE_BYTES {
        // The stamp stands in for a hash that would need the whole file.
        return Some(entry(format!("{:?}", job.stamp), Err("file is too large")));
    }
    // A file that cannot be read right now is retried by the next refresh.
    let bytes = std::fs::read(root.join(&job.path)).ok()?;
    let hash: String = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if let Some(old) = old
        && old.hash == hash
    {
        return Some(entry(hash, old.content.clone()));
    }
    let content = match std::str::from_utf8(&bytes) {
        Ok(text) => catch_unwind(AssertUnwindSafe(|| extract(&job.path, job.language, text)))
            .map(Arc::new)
            .map_err(|_| "extraction failed"),
        Err(_) => Err("file is not UTF-8"),
    };
    Some(entry(hash, content))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_output_folders_are_excluded_but_similar_names_are_not() {
        assert!(is_excluded("target/debug/build/x.rs"));
        assert!(is_excluded("apps/desktop/node_modules/a/index.js"));
        assert!(is_excluded("dist"));
        assert!(!is_excluded("src/target.rs"));
        assert!(!is_excluded("src/distance/mod.rs"));
    }
}
