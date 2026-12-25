//! The index of one workspace.
//!
//! One task owns the per-file facts. A refresh reconciles them with the disk:
//! it re-reads the files the watcher named and, at intervals, checks the size
//! and modification time of every known file or lists the workspace again,
//! because the watcher can lose events without saying so. A new graph is
//! built when a hash changed, beside the task so that it keeps answering.
//!
//! On a large repository everything slows down in proportion to what it costs:
//! rebuilds are spaced by the time the last one took, reconciliation that is
//! too slow for a query runs behind it, and files beyond [`Limits`] are left
//! out and reported.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime};

use sha2::{Digest, Sha256};
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use windagent_code_api::{GraphLanguage, GraphSemanticState, GraphSkippedFile, GraphState};
use windagent_codegraph::extract::language_of;
use windagent_codegraph::facts::FileFacts;
use windagent_codegraph::graph::Graph;
use windagent_codegraph::project::{ManifestFacts, is_manifest};
use windagent_codegraph::semantic::SemanticIndex;

use crate::host::{CodeHost, WorkspaceChange, WorkspaceRef};

use super::cache::{self, TypeCheck};

/// On top of the watcher's own 200 ms debounce.
const COALESCE: Duration = Duration::from_millis(50);
/// How long a query waits for pending changes before taking the old graph.
const QUERY_WAIT: Duration = Duration::from_secs(2);
/// How long a query waits for the changes reported before it to arrive.
const MARK_WAIT: Duration = Duration::from_millis(500);
/// Unique among all indexes: the mark of one may reach another.
static NEXT_MARK: AtomicU64 = AtomicU64::new(1);
/// How stale a query may find the stamps of known files.
const STAT_INTERVAL: Duration = Duration::from_secs(2);
/// How stale a query may find the list of files.
const WALK_INTERVAL: Duration = Duration::from_secs(10);
/// Reconciliation slower than this does not delay a query.
const INLINE_BUDGET: Duration = Duration::from_millis(150);
/// A slow reconciliation is repeated at most this many times its cost apart.
const INTERVAL_PER_COST: u32 = 20;
/// Builds faster than this are not spaced.
const UNSPACED_BUILD: Duration = QUERY_WAIT;
/// Larger files are generated or minified.
const MAX_FILE_BYTES: u64 = 1_500_000;
const MAX_SKIPPED_LISTED: usize = 50;
const EXCLUDED_DIRS: [&str; 3] = ["node_modules", "target", "dist"];

/// How much of a repository is indexed.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub files: usize,
    pub bytes: u64,
}

impl Default for Limits {
    /// 36,000 files take 1.8 GB of memory at the peak and 25 s the first time.
    fn default() -> Self {
        Self {
            files: 40_000,
            bytes: 400 * 1024 * 1024,
        }
    }
}

pub type BuildGraph =
    fn(Vec<Arc<FileFacts>>, &[Arc<ManifestFacts>], Option<&SemanticIndex>) -> Graph;

/// The analysis steps, injectable so the service is testable on its own.
#[derive(Debug, Clone, Copy)]
pub struct Pipeline {
    pub extract: fn(&str, GraphLanguage, &str) -> FileFacts,
    pub read_manifest: fn(&str, &str) -> Option<ManifestFacts>,
    pub build: BuildGraph,
}

impl Default for Pipeline {
    fn default() -> Self {
        Self {
            extract: windagent_codegraph::extract::extract,
            read_manifest: windagent_codegraph::project::read_manifest,
            build: windagent_codegraph::resolve::build_project,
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
        generation: u64,
        state: GraphSemanticState,
        check: Option<Box<TypeCheck>>,
        message: Option<String>,
    },
}

/// Handle to the task that indexes one workspace. Dropping it stops the task.
pub struct WorkspaceIndex {
    workspace: WorkspaceRef,
    cache_dir: PathBuf,
    view: Arc<RwLock<View>>,
    commands: mpsc::UnboundedSender<Command>,
    cancel: CancellationToken,
    semantic_generation: Arc<AtomicU64>,
}

impl Drop for WorkspaceIndex {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl WorkspaceIndex {
    /// Starts indexing `workspace`. Needs a Tokio runtime.
    pub fn open(
        host: Arc<dyn CodeHost>,
        workspace: WorkspaceRef,
        cache_dir: PathBuf,
        pipeline: Pipeline,
        limits: Limits,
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
        let semantic_generation = Arc::new(AtomicU64::new(0));
        let indexer = Indexer {
            // Subscribing before the first scan loses nothing in between.
            events: host.subscribe(&workspace),
            host: Arc::clone(&host),
            workspace: workspace.clone(),
            cache_dir: cache_dir.clone(),
            pipeline,
            view: Arc::clone(&view),
            changes,
            files: BTreeMap::new(),
            semantic: None,
            semantic_state: GraphSemanticState::Idle,
            semantic_message: None,
            semantic_generation: Arc::clone(&semantic_generation),
            applied_semantic_generation: 0,
            limits,
            forced: HashSet::new(),
            due: None,
            walk_needed: true,
            deferred: None,
            last_stat: Instant::now(),
            last_walk: Instant::now(),
            stat_cost: Duration::ZERO,
            walk_cost: Duration::ZERO,
            left_out: 0,
            wanted: 0,
            published: 0,
            changed: BTreeSet::new(),
            changed_at: None,
            building: None,
            build_cost: Duration::ZERO,
            build_failed: false,
            build_after: tokio::time::Instant::now(),
            waiting: Vec::new(),
        };
        tokio::spawn(indexer.run(receiver, cancel.clone()));
        // Setting up the watcher walks the whole tree, so the first scan does
        // not wait for it. Without one, queries still find changes.
        let watched_host = Arc::clone(&host);
        let watched_workspace = workspace.clone();
        let started = commands.clone();
        tokio::task::spawn_blocking(move || {
            if watched_host.start_watcher(&watched_workspace).is_ok() {
                let _ = started.send(Command::Watching);
            }
        });
        Arc::new(Self {
            workspace,
            cache_dir,
            view,
            commands,
            cancel,
            semantic_generation,
        })
    }

    pub fn workspace(&self) -> &WorkspaceRef {
        &self.workspace
    }

    pub(super) fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    /// The workspace was closed: the graph is no longer kept up to date.
    pub(crate) fn ended(&self) -> bool {
        self.commands.is_closed()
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
        // Visible at once, so that a second refresh sees `running`. The
        // generation keeps a publish that was already building from writing
        // an older state over this one.
        let generation = self.semantic_generation.fetch_add(1, Ordering::AcqRel) + 1;
        if let Ok(mut view) = self.view.write() {
            view.semantic = state;
            view.message.clone_from(&message);
        }
        let _ = self.commands.send(Command::Semantic {
            generation,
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
enum Content {
    Source(Arc<FileFacts>),
    /// `None` when it says nothing the resolver can use.
    Manifest(Option<Arc<ManifestFacts>>),
    Skipped(&'static str),
}

#[derive(Clone)]
struct Entry {
    stamp: (u64, Option<SystemTime>),
    hash: String,
    content: Content,
}

/// How much of the workspace a refresh looks at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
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
    /// Time spent finding out what to read.
    looked: Duration,
    /// Files beyond the limits; only a listing knows.
    left_out: Option<usize>,
}

struct Build {
    handle: JoinHandle<Graph>,
    generation: u64,
    changed: Vec<String>,
    skipped: Vec<GraphSkippedFile>,
    semantic_files: u64,
    since: Instant,
    started: Instant,
}

struct Indexer {
    host: Arc<dyn CodeHost>,
    workspace: WorkspaceRef,
    cache_dir: PathBuf,
    pipeline: Pipeline,
    limits: Limits,
    view: Arc<RwLock<View>>,
    changes: mpsc::UnboundedSender<Change>,
    events: broadcast::Receiver<WorkspaceChange>,
    files: BTreeMap<String, Entry>,
    semantic: Option<Arc<TypeCheck>>,
    semantic_state: GraphSemanticState,
    semantic_message: Option<String>,
    semantic_generation: Arc<AtomicU64>,
    applied_semantic_generation: u64,
    /// Paths to re-read even if their stamp did not move.
    forced: HashSet<String>,
    due: Option<tokio::time::Instant>,
    walk_needed: bool,
    /// Reconciliation a query could not wait for.
    deferred: Option<Depth>,
    last_stat: Instant,
    last_walk: Instant,
    stat_cost: Duration,
    walk_cost: Duration,
    left_out: usize,
    /// Generation of the facts, and of the graph built from them.
    wanted: u64,
    published: u64,
    changed: BTreeSet<String>,
    changed_at: Option<Instant>,
    building: Option<Build>,
    build_cost: Duration,
    /// The last build failed, so the graph shown is older than the facts.
    build_failed: bool,
    build_after: tokio::time::Instant,
    /// Queries waiting for a generation.
    waiting: Vec<(u64, oneshot::Sender<View>)>,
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
            self.start_build();
            let due = self.due;
            let spaced = self.building.is_none() && self.wanted > self.published;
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
                        let asked = self.deferred.take().unwrap_or(Depth::Named);
                        let depth = if self.walk_needed { Depth::All } else { asked };
                        self.refresh(depth).await;
                    }
                () = tokio::time::sleep_until(self.build_after), if spaced => {}
                graph = async {
                    match self.building.as_mut() {
                        Some(build) => (&mut build.handle).await,
                        None => std::future::pending().await,
                    }
                } => self.finish_build(graph.ok()),
            }
        }
    }

    async fn handle(&mut self, first: Command, commands: &mut mpsc::UnboundedReceiver<Command>) {
        let mut syncing = Vec::new();
        let mut hashing = Vec::new();
        let mut next = Some(first);
        while let Some(command) = next {
            match command {
                Command::Watching => self.rescan(),
                Command::Sync(reply) => syncing.push(reply),
                Command::Hashes(reply) => hashing.push(reply),
                Command::Semantic {
                    generation,
                    state,
                    check,
                    message,
                } => {
                    self.semantic_state = state;
                    self.semantic_message = message;
                    self.applied_semantic_generation = generation;
                    let latest = self.semantic_generation.load(Ordering::Acquire)
                        == self.applied_semantic_generation;
                    if latest {
                        let notice = self.notice();
                        let mut view = self
                            .view
                            .write()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        view.semantic = state;
                        view.message = notice;
                    }
                    if let Some(check) = check {
                        self.semantic = Some(Arc::from(check));
                        self.want_build(Instant::now());
                    } else if latest {
                        self.announce_semantic();
                    }
                }
            }
            next = commands.try_recv().ok();
        }
        let mut behind = false;
        if !syncing.is_empty() || !hashing.is_empty() {
            self.catch_up().await;
            loop {
                match self.events.try_recv() {
                    Ok(event) => self.note(event),
                    Err(TryRecvError::Lagged(_)) => self.rescan(),
                    Err(TryRecvError::Empty | TryRecvError::Closed) => break,
                }
            }
            let slow = |cost: Duration| cost > INLINE_BUDGET;
            let apart = |least: Duration, cost: Duration| least.max(cost * INTERVAL_PER_COST);
            let walk = self.walk_needed
                || self.last_walk.elapsed() >= apart(WALK_INTERVAL, self.walk_cost);
            let stat = self.last_stat.elapsed() >= apart(STAT_INTERVAL, self.stat_cost);
            let depth = if !hashing.is_empty() || (walk && !slow(self.walk_cost)) {
                Some(Depth::All)
            } else if stat && !slow(self.stat_cost) {
                Some(Depth::Known)
            } else {
                (!self.forced.is_empty()).then_some(Depth::Named)
            };
            if let Some(depth) = depth {
                self.refresh(depth).await;
            }
            // What was due but too slow runs after the answers.
            let owed = if walk && slow(self.walk_cost) && depth != Some(Depth::All) {
                Some(Depth::All)
            } else if stat && slow(self.stat_cost) && depth < Some(Depth::Known) {
                Some(Depth::Known)
            } else {
                None
            };
            if owed.is_some() {
                behind = true;
                self.deferred = self.deferred.max(owed);
                self.due = Some(tokio::time::Instant::now());
            }
        }
        self.start_build();
        for reply in syncing {
            let target = self.wanted;
            // Not worth waiting when the last build alone outlasts the wait.
            if behind || (target > self.published && self.build_cost > QUERY_WAIT) {
                let mut view = read_view(&self.view);
                if view.state != GraphState::Failed {
                    view.state = GraphState::Indexing;
                }
                let _ = reply.send(view);
            } else if target > self.published {
                self.waiting.push((target, reply));
            } else {
                let _ = reply.send(read_view(&self.view));
            }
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

    /// Notes every change reported so far. Changes reach this task through
    /// others, in part through another process, so a query can overtake them.
    async fn catch_up(&mut self) {
        let mark = NEXT_MARK.fetch_add(1, Ordering::Relaxed);
        let host = Arc::clone(&self.host);
        let workspace = self.workspace.clone();
        let arrived = tokio::time::timeout(MARK_WAIT, async {
            if !host.mark(&workspace, mark).await {
                return false;
            }
            loop {
                match self.events.recv().await {
                    Ok(WorkspaceChange::Mark(found)) if found == mark => return true,
                    Ok(event) => self.note(event),
                    // The mark may be among what was lost; looking at the disk
                    // makes up for both.
                    Err(RecvError::Lagged(_) | RecvError::Closed) => return false,
                }
            }
        })
        .await
        .unwrap_or(false);
        if !arrived {
            self.rescan();
        }
    }

    fn note(&mut self, event: WorkspaceChange) {
        match event {
            WorkspaceChange::FilesChanged { paths } => {
                for path in paths {
                    self.note_path(path);
                }
            }
            WorkspaceChange::RescanNeeded => self.rescan(),
            WorkspaceChange::Mark(_) => {}
        }
    }

    /// Build output is rejected before anything touches the disk.
    fn note_path(&mut self, path: String) {
        if is_excluded(&path) {
            return;
        }
        if self.files.contains_key(&path) {
            self.forced.insert(path);
        } else if language_of(&path).is_some() || is_manifest(&path) || path.ends_with(".gitignore")
        {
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
            if known == self.workspace.root.join(&path).is_dir() {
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
        if self.due.is_some() {
            return;
        }
        let mut due = tokio::time::Instant::now() + COALESCE;
        // A listing that is slow is not repeated for every new file.
        if self.walk_needed && self.walk_cost > INLINE_BUDGET {
            let next = self.last_walk + self.walk_cost * INTERVAL_PER_COST / 2;
            due = due.max(tokio::time::Instant::from_std(next));
        }
        self.due = Some(due);
    }

    async fn refresh(&mut self, depth: Depth) {
        let started = Instant::now();
        self.due = None;
        let forced = std::mem::take(&mut self.forced);
        let host = Arc::clone(&self.host);
        let workspace = self.workspace.clone();
        let previous = self.files.clone();
        let (pipeline, limits) = (self.pipeline, self.limits);
        let scanned = tokio::task::spawn_blocking(move || {
            scan(
                &host, &workspace, previous, &forced, depth, pipeline, limits,
            )
        })
        .await;
        match scanned {
            Ok(Ok(scan)) => {
                self.files = scan.files;
                if depth == Depth::All {
                    self.walk_needed = false;
                    self.last_walk = started;
                    self.walk_cost = scan.looked;
                }
                if depth != Depth::Named {
                    self.last_stat = started;
                    self.stat_cost = scan.looked;
                }
                let left_out = scan.left_out.unwrap_or(self.left_out);
                let cut = std::mem::replace(&mut self.left_out, left_out) != left_out;
                if self.wanted == 0 || cut || !scan.changed.is_empty() {
                    if self.wanted > 0 {
                        self.changed.extend(scan.changed);
                    }
                    self.want_build(started);
                } else if self.wanted == self.published
                    && !self.build_failed
                    && read_view(&self.view).state != GraphState::Ready
                {
                    self.set_state(GraphState::Ready, None);
                }
            }
            Ok(Err(message)) => self.set_state(GraphState::Failed, Some(message)),
            Err(_) => self.set_state(GraphState::Failed, Some("indexing stopped".into())),
        }
    }

    fn want_build(&mut self, since: Instant) {
        self.wanted += 1;
        self.changed_at.get_or_insert(since);
        // A graph that will be late says so at once.
        if self.build_cost > QUERY_WAIT && read_view(&self.view).state == GraphState::Ready {
            self.set_state(GraphState::Indexing, None);
        }
    }

    fn start_build(&mut self) {
        if self.building.is_some()
            || self.wanted <= self.published
            || tokio::time::Instant::now() < self.build_after
        {
            return;
        }
        let mut facts = Vec::with_capacity(self.files.len());
        let mut manifests = Vec::new();
        let mut skipped = Vec::new();
        for (path, entry) in &self.files {
            match &entry.content {
                Content::Source(file) => facts.push(Arc::clone(file)),
                Content::Manifest(manifest) => manifests.extend(manifest.clone()),
                Content::Skipped(reason) => skipped.push(GraphSkippedFile {
                    path: path.clone(),
                    reason: (*reason).to_string(),
                }),
            }
        }
        let (semantic_files, moved, rust) = self.semantic_coverage(&facts);
        if self.semantic.is_some()
            && matches!(
                self.semantic_state,
                GraphSemanticState::Idle | GraphSemanticState::Ready | GraphSemanticState::Stale
            )
        {
            // Stale once more than 5% of the Rust files moved on.
            self.semantic_state = if moved * 20 > rust {
                GraphSemanticState::Stale
            } else {
                GraphSemanticState::Ready
            };
        }
        let build = self.pipeline.build;
        let semantic = self.semantic.clone();
        let handle = tokio::task::spawn_blocking(move || {
            let current = facts
                .iter()
                .map(|file| (file.path.as_str(), file.content_hash.as_str()))
                .collect();
            let usable = semantic.map(|check| check.usable(&current));
            build(facts, &manifests, usable.as_ref())
        });
        self.building = Some(Build {
            handle,
            generation: self.wanted,
            changed: std::mem::take(&mut self.changed).into_iter().collect(),
            skipped,
            semantic_files,
            since: self.changed_at.take().unwrap_or_else(Instant::now),
            started: Instant::now(),
        });
    }

    fn finish_build(&mut self, graph: Option<Graph>) {
        let Some(build) = self.building.take() else {
            return;
        };
        self.build_cost = build.started.elapsed();
        // Saving without pause then costs at most half the time.
        let spacing = if self.build_cost > UNSPACED_BUILD {
            self.build_cost
        } else {
            Duration::ZERO
        };
        self.build_after = tokio::time::Instant::now() + spacing;
        self.published = build.generation;
        self.build_failed = graph.is_none();
        match graph {
            Some(graph) => self.publish(graph, build),
            None => self.set_state(GraphState::Failed, Some("resolving calls failed".into())),
        }
        let published = self.published;
        for (target, reply) in std::mem::take(&mut self.waiting) {
            if target <= published {
                let _ = reply.send(read_view(&self.view));
            } else {
                self.waiting.push((target, reply));
            }
        }
    }

    fn publish(&mut self, graph: Graph, build: Build) {
        let mut skipped = build.skipped;
        let skipped_total = (skipped.len() + self.left_out) as u64;
        skipped.truncate(MAX_SKIPPED_LISTED);
        let pending_semantic =
            self.semantic_generation.load(Ordering::Acquire) != self.applied_semantic_generation;
        let notice = self.notice();
        let (change, old) = {
            let mut view = self
                .view
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let old = std::mem::replace(&mut view.graph, Arc::new(graph));
            view.snapshot += 1;
            // More changes may have arrived while this one was built.
            view.state = if self.wanted > self.published && self.build_cost > QUERY_WAIT {
                GraphState::Indexing
            } else {
                GraphState::Ready
            };
            view.semantic_files = build.semantic_files;
            if !pending_semantic {
                view.semantic = self.semantic_state;
                view.message = notice;
            }
            view.skipped = Arc::new(skipped);
            view.skipped_total = skipped_total;
            view.last_index_ms =
                u64::try_from(build.since.elapsed().as_millis()).unwrap_or(u64::MAX);
            let change = Change {
                snapshot: view.snapshot,
                state: view.state,
                semantic: view.semantic,
                changed_files: build.changed,
            };
            (change, old)
        };
        // Freeing a large graph takes about a second: not under the lock, and
        // not on the task that answers queries.
        tokio::task::spawn_blocking(move || drop(old));
        let _ = self.changes.send(change);
    }

    /// What a status should say when nothing has failed.
    fn notice(&self) -> Option<String> {
        if self.left_out > 0 {
            return Some(format!(
                "the repository is too large: {} files are not in the graph",
                self.left_out
            ));
        }
        self.semantic_message.clone()
    }

    /// `(files still covered, Rust files changed since the check, Rust files)`.
    fn semantic_coverage(&self, facts: &[Arc<FileFacts>]) -> (u64, u64, u64) {
        let Some(check) = self.semantic.as_deref() else {
            return (0, 0, 0);
        };
        let (mut covered, mut moved, mut rust) = (0, 0, 0);
        for file in facts.iter().filter(|f| f.language == GraphLanguage::Rust) {
            rust += 1;
            moved += u64::from(check.moved(&file.path, &file.content_hash));
            if check
                .index
                .files
                .get(&file.path)
                .is_some_and(|known| known.content_hash == file.content_hash)
            {
                covered += 1;
            }
        }
        (covered, moved, rust)
    }

    fn set_state(&mut self, state: GraphState, message: Option<String>) {
        let change = {
            let mut view = self
                .view
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            view.state = state;
            view.message = message.or_else(|| self.notice());
            Change {
                snapshot: view.snapshot,
                state,
                semantic: view.semantic,
                changed_files: Vec::new(),
            }
        };
        let _ = self.changes.send(change);
        if state == GraphState::Failed {
            for (_, reply) in std::mem::take(&mut self.waiting) {
                let _ = reply.send(read_view(&self.view));
            }
        }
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

pub(crate) fn is_excluded(path: &str) -> bool {
    path.split('/').any(|part| EXCLUDED_DIRS.contains(&part))
}

/// What a file is to the index.
#[derive(Clone, Copy)]
enum Kind {
    Source(GraphLanguage),
    Manifest,
}

fn kind_of(path: &str) -> Option<Kind> {
    language_of(path)
        .map(Kind::Source)
        .or_else(|| is_manifest(path).then_some(Kind::Manifest))
}

/// One file to read.
struct Job {
    path: String,
    kind: Kind,
    stamp: (u64, Option<SystemTime>),
}

/// The files of a listing that fit, and how many source files do not.
fn within_limits(mut listed: Vec<String>, limit: usize) -> (Vec<String>, usize) {
    listed.retain(|path| !is_excluded(path) && kind_of(path).is_some());
    // Shallow files first: they are what a repository is about, and manifests
    // near the root decide how everything resolves.
    listed.sort_by(|a, b| {
        let depth = |path: &str| path.matches('/').count();
        (!is_manifest(a), depth(a), a).cmp(&(!is_manifest(b), depth(b), b))
    });
    let left_out = listed.len().saturating_sub(limit);
    listed.truncate(limit);
    (listed, left_out)
}

fn scan(
    host: &Arc<dyn CodeHost>,
    workspace: &WorkspaceRef,
    mut previous: BTreeMap<String, Entry>,
    forced: &HashSet<String>,
    depth: Depth,
    pipeline: Pipeline,
    limits: Limits,
) -> Result<Scan, String> {
    let started = Instant::now();
    let mut left_out = None;
    let candidates: Vec<String> = match depth {
        // Ignore rules, secret files and the workspace boundary are applied by
        // the host's single batch listing before the core reads anything.
        Depth::All => {
            let listed = host
                .list_files(workspace)
                .map_err(|error| format!("listing the workspace failed: {error}"))?;
            let (kept, over) = within_limits(listed, limits.files);
            left_out = Some(over);
            kept
        }
        Depth::Known => previous.keys().cloned().collect(),
        Depth::Named => forced.iter().cloned().collect(),
    };
    // Everything not looked at keeps its entry, unless the listing left it out.
    let mut files = BTreeMap::new();
    let mut jobs = Vec::new();
    let mut gone = Vec::new();
    let mut bytes = 0;
    for path in candidates {
        let Some(kind) = kind_of(&path) else {
            continue;
        };
        // A link may point outside the workspace.
        let metadata = std::fs::symlink_metadata(workspace.root.join(&path))
            .ok()
            .filter(std::fs::Metadata::is_file);
        let Some(metadata) = metadata else {
            gone.push(path);
            continue;
        };
        if depth == Depth::All && metadata.len() <= MAX_FILE_BYTES {
            bytes += metadata.len();
            if bytes > limits.bytes {
                left_out = left_out.map(|over| over + 1);
                continue;
            }
        }
        let stamp = (metadata.len(), metadata.modified().ok());
        match previous.get(&path) {
            Some(entry) if entry.stamp == stamp && !forced.contains(&path) => {
                if let Some(entry) = previous.remove(&path) {
                    files.insert(path, entry);
                }
            }
            _ => jobs.push(Job { path, kind, stamp }),
        }
    }
    let looked = started.elapsed();

    let mut changed = Vec::new();
    for (path, entry) in read_all(&workspace.root, &jobs, &previous, pipeline)? {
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
    Ok(Scan {
        files,
        changed,
        looked,
        left_out,
    })
}

/// Reads and extracts on half of the cores, leaving the rest to the user.
fn read_all(
    root: &Path,
    jobs: &[Job],
    previous: &BTreeMap<String, Entry>,
    pipeline: Pipeline,
) -> Result<Vec<(String, Entry)>, String> {
    let threads = std::thread::available_parallelism().map_or(1, |cores| cores.get() / 2);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let work = || {
        let mut done = Vec::new();
        while let Some(job) = jobs.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
            if let Some(entry) = read_one(root, job, previous.get(&job.path), pipeline) {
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

fn read_one(root: &Path, job: &Job, old: Option<&Entry>, pipeline: Pipeline) -> Option<Entry> {
    let entry = |hash, content| Entry {
        stamp: job.stamp,
        hash,
        content,
    };
    if job.stamp.0 > MAX_FILE_BYTES {
        // The stamp stands in for a hash that would need the whole file.
        return Some(entry(
            format!("{:?}", job.stamp),
            Content::Skipped("file is too large"),
        ));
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
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return Some(entry(hash, Content::Skipped("file is not UTF-8")));
    };
    let content = catch_unwind(AssertUnwindSafe(|| match job.kind {
        Kind::Source(language) => {
            Content::Source(Arc::new((pipeline.extract)(&job.path, language, text)))
        }
        Kind::Manifest => {
            Content::Manifest((pipeline.read_manifest)(&job.path, text).map(Arc::new))
        }
    }))
    .unwrap_or(Content::Skipped("extraction failed"));
    Some(entry(hash, content))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{AuditHost, CodeEvent, EventHost, WorkspaceHost, WorkspaceWatch};
    use futures_util::future::BoxFuture;
    use serde_json::Value;

    struct TestHost {
        root: PathBuf,
        files: Vec<String>,
        events: broadcast::Sender<WorkspaceChange>,
        list_calls: std::sync::atomic::AtomicUsize,
        /// Reported, but still on the way when a query comes.
        late: std::sync::Mutex<Vec<WorkspaceChange>>,
        /// The host never answers a mark.
        silent: std::sync::atomic::AtomicBool,
    }

    impl TestHost {
        fn new(root: PathBuf, files: Vec<String>) -> Arc<Self> {
            let (events, _) = broadcast::channel(16);
            Arc::new(Self {
                root,
                files,
                events,
                list_calls: std::sync::atomic::AtomicUsize::new(0),
                late: std::sync::Mutex::default(),
                silent: std::sync::atomic::AtomicBool::new(false),
            })
        }
    }

    impl WorkspaceHost for TestHost {
        fn profile_root(&self) -> PathBuf {
            self.root.join("profile")
        }
        fn list_files(&self, _workspace: &WorkspaceRef) -> Result<Vec<String>, String> {
            self.list_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(self.files.clone())
        }
        fn uncommitted_files<'a>(
            &'a self,
            _workspace: &'a WorkspaceRef,
        ) -> BoxFuture<'a, Vec<String>> {
            Box::pin(async { Vec::new() })
        }
    }

    impl WorkspaceWatch for TestHost {
        fn subscribe(&self, _workspace: &WorkspaceRef) -> broadcast::Receiver<WorkspaceChange> {
            self.events.subscribe()
        }
        fn mark<'a>(&'a self, _workspace: &'a WorkspaceRef, mark: u64) -> BoxFuture<'a, bool> {
            if !self.silent.load(Ordering::SeqCst) {
                for change in self.late.lock().expect("late").drain(..) {
                    let _ = self.events.send(change);
                }
                let _ = self.events.send(WorkspaceChange::Mark(mark));
            }
            Box::pin(std::future::ready(true))
        }
        fn start_watcher(&self, _workspace: &WorkspaceRef) -> Result<(), String> {
            Err("no watcher in test host".into())
        }
    }

    impl AuditHost for TestHost {
        fn record_process(&self, _data: Value) {}
    }

    impl EventHost for TestHost {
        fn publish(&self, _event: CodeEvent) {}
    }

    fn ref_of(root: &Path) -> WorkspaceRef {
        WorkspaceRef {
            id: windagent_types::WorkspaceId::from("ws-test"),
            root: root.to_path_buf(),
            display_root: root.to_path_buf(),
            name: "ws-test".into(),
            opening: 1,
        }
    }

    #[test]
    fn build_output_folders_are_excluded_but_similar_names_are_not() {
        assert!(is_excluded("target/debug/build/x.rs"));
        assert!(is_excluded("apps/desktop/node_modules/a/index.js"));
        assert!(is_excluded("dist"));
        assert!(!is_excluded("src/target.rs"));
        assert!(!is_excluded("src/distance/mod.rs"));
    }

    #[tokio::test]
    async fn publishing_keeps_a_semantic_state_set_during_the_build() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("ws");
        std::fs::create_dir_all(&root).expect("root");
        let host = TestHost::new(root.clone(), Vec::new());
        let workspace = ref_of(&root);
        let view = Arc::new(RwLock::new(View {
            graph: Arc::new(Graph::default()),
            snapshot: 1,
            state: GraphState::Ready,
            semantic: GraphSemanticState::Running,
            semantic_files: 0,
            skipped: Arc::new(Vec::new()),
            skipped_total: 0,
            last_index_ms: 0,
            message: None,
        }));
        let (changes, _published) = mpsc::unbounded_channel();
        let mut indexer = Indexer {
            events: host.subscribe(&workspace),
            host: Arc::clone(&host) as Arc<dyn CodeHost>,
            workspace,
            cache_dir: dir.path().join("cache"),
            pipeline: Pipeline::default(),
            limits: Limits::default(),
            view: Arc::clone(&view),
            changes,
            files: BTreeMap::new(),
            semantic: None,
            semantic_state: GraphSemanticState::Idle,
            semantic_message: None,
            semantic_generation: Arc::new(AtomicU64::new(1)),
            applied_semantic_generation: 0,
            forced: HashSet::new(),
            due: None,
            walk_needed: false,
            deferred: None,
            last_stat: Instant::now(),
            last_walk: Instant::now(),
            stat_cost: Duration::ZERO,
            walk_cost: Duration::ZERO,
            left_out: 0,
            wanted: 0,
            published: 0,
            changed: BTreeSet::new(),
            changed_at: None,
            building: None,
            build_cost: Duration::ZERO,
            build_failed: false,
            build_after: tokio::time::Instant::now(),
            waiting: Vec::new(),
        };
        indexer.publish(
            Graph::default(),
            Build {
                handle: tokio::spawn(async { Graph::default() }),
                generation: 0,
                changed: Vec::new(),
                skipped: Vec::new(),
                semantic_files: 0,
                since: Instant::now(),
                started: Instant::now(),
            },
        );
        assert_eq!(
            view.read().expect("view").semantic,
            GraphSemanticState::Running,
            "a pending direct semantic state must survive publish"
        );
    }

    #[test]
    fn a_repository_over_the_limit_keeps_manifests_and_shallow_files() {
        let listed = [
            "a/b/deep.rs",
            "top.rs",
            "a/b/Cargo.toml",
            "a/mid.rs",
            "notes.md",
            "target/x.rs",
        ]
        .map(String::from)
        .to_vec();

        let (kept, left_out) = within_limits(listed, 3);

        assert_eq!(kept, ["a/b/Cargo.toml", "top.rs", "a/mid.rs"]);
        assert_eq!(left_out, 1);
    }

    /// A graph can take longer than a query waits when the computer is busy; the
    /// answer then says that it is not current.
    async fn current_view(index: &WorkspaceIndex) -> View {
        let started = Instant::now();
        loop {
            let view = index.sync().await;
            if view.state == GraphState::Ready {
                return view;
            }
            assert!(started.elapsed() < Duration::from_secs(30), "no graph");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn hash_after_an_edit(silent: bool) -> (String, String) {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("ws");
        std::fs::create_dir_all(&root).expect("root");
        let file = root.join("lib.rs");
        std::fs::write(&file, "pub fn alpha() {}\n").expect("file");
        let host = TestHost::new(root.clone(), vec!["lib.rs".into()]);
        let (changes, _published) = mpsc::unbounded_channel();
        let index = WorkspaceIndex::open(
            Arc::clone(&host) as Arc<dyn CodeHost>,
            ref_of(&root),
            dir.path().join("cache"),
            Pipeline::default(),
            Limits::default(),
            changes,
        );
        current_view(&index).await;

        let text = "pub fn gamma() {}\n";
        std::fs::write(&file, text).expect("edit");
        host.silent.store(silent, Ordering::SeqCst);
        host.late
            .lock()
            .expect("late")
            .push(WorkspaceChange::FilesChanged {
                paths: vec!["lib.rs".into()],
            });
        let view = current_view(&index).await;
        let expected = Sha256::digest(text)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        (view.graph.files[0].content_hash.clone(), expected)
    }

    #[tokio::test]
    async fn a_query_waits_for_a_change_that_is_still_on_the_way() {
        let (found, expected) = hash_after_an_edit(false).await;
        assert_eq!(found, expected);
    }

    #[tokio::test]
    async fn a_query_looks_at_the_disk_when_the_changes_do_not_arrive() {
        let (found, expected) = hash_after_an_edit(true).await;
        assert_eq!(found, expected);
    }

    #[tokio::test]
    async fn events_inside_excluded_folders_do_not_relist_the_workspace() {
        use std::sync::atomic::Ordering;

        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("ws");
        std::fs::create_dir_all(root.join("src")).expect("root");
        std::fs::write(root.join("src/lib.rs"), "pub fn alpha() {}\n").expect("file");
        let host = TestHost::new(root.clone(), vec!["src/lib.rs".into()]);
        let workspace = ref_of(&root);
        let (changes, _published) = mpsc::unbounded_channel();
        let index = WorkspaceIndex::open(
            Arc::clone(&host) as Arc<dyn CodeHost>,
            workspace,
            dir.path().join("cache"),
            Pipeline::default(),
            Limits::default(),
            changes,
        );
        current_view(&index).await;
        let initial = host.list_calls.load(Ordering::SeqCst);
        assert_eq!(initial, 1, "first full scan lists once");
        let _ = host.events.send(WorkspaceChange::FilesChanged {
            paths: vec![
                "target/debug/build/out.rs".into(),
                "node_modules/pkg/index.js".into(),
                "dist/app.js".into(),
            ],
        });
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        let _ = index.sync().await;
        assert_eq!(
            host.list_calls.load(Ordering::SeqCst),
            initial,
            "events under excluded folders must not trigger a workspace relisting"
        );
    }
}
