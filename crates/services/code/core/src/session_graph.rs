//! The session-facing code graph service: shared index when the host has the
//! workspace open, a private index for worktrees the host does not list.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use tokio::sync::mpsc;
use windagent_code_api::{
    CodeGraphAnswer, CodeGraphError, CodeGraphReply, CodeGraphRequest, CodegraphImpactParams,
    EntryPoint, GraphSemanticState, GraphState, NamedCalls,
};
use windagent_codegraph::entry_points::{EntryPoint as GraphEntryPoint, entry_points};
use windagent_codegraph::extract::language_of;
use windagent_codegraph::graph::Graph;
use windagent_codegraph::query::{self, QueryError};
use windagent_platform::supervisor::ProcessSupervisor;
use windagent_types::{SafeU64, WorkspaceId};

use crate::codegraph::{
    CodegraphService, GraphOwner, Limits, Pipeline, View, WorkspaceIndex, is_excluded, observed,
};
use crate::host::{CodeHost, WorkspaceRef};

/// Below the tool's own two seconds, so that giving up is remembered here.
const FRESH_WAIT: Duration = Duration::from_millis(1_800);
const FRESH_POLL: Duration = Duration::from_millis(100);
/// How long a query waits for the first graph of a workspace. Failing costs the
/// agent a whole model turn, so this is longer than waiting for a refresh.
const FIRST_GRAPH_WAIT: Duration = Duration::from_secs(8);

struct SessionOwner {
    host: Arc<dyn CodeHost>,
    workspace: WorkspaceRef,
    supervisor: Arc<ProcessSupervisor>,
}

impl GraphOwner for SessionOwner {
    fn workspace(&self) -> WorkspaceRef {
        self.workspace.clone()
    }

    fn host(&self) -> Arc<dyn CodeHost> {
        Arc::clone(&self.host)
    }

    fn supervisor(&self) -> Arc<ProcessSupervisor> {
        Arc::clone(&self.supervisor)
    }
}

pub struct SessionGraph {
    host: Arc<dyn CodeHost>,
    workspace_id: WorkspaceId,
    codegraph: CodegraphService,
    supervisor: Arc<ProcessSupervisor>,
    /// Index of an execution workspace (a worktree) the host does not list.
    private: Mutex<Option<Arc<WorkspaceIndex>>>,
    /// Written paths the index never lists (ignored by Git, too large):
    /// waiting for them again would slow every query.
    unlisted: Mutex<HashSet<String>>,
}

impl SessionGraph {
    #[must_use]
    pub fn new(
        host: Arc<dyn CodeHost>,
        workspace_id: WorkspaceId,
        codegraph: CodegraphService,
        supervisor: Arc<ProcessSupervisor>,
    ) -> Arc<Self> {
        Arc::new(Self {
            host,
            workspace_id,
            codegraph,
            supervisor,
            private: Mutex::default(),
            unlisted: Mutex::default(),
        })
    }

    fn workspace(&self) -> Result<WorkspaceRef, CodeGraphError> {
        self.host
            .workspace(&self.workspace_id)
            .ok_or_else(|| CodeGraphError::Unavailable("the host is shutting down".into()))
    }

    /// Builds the graph while the model thinks about its first step.
    pub async fn warm(&self) {
        let _ = self.index().await;
    }

    /// The index the UI uses when the session works in an open workspace.
    async fn index(&self) -> Result<Arc<WorkspaceIndex>, CodeGraphError> {
        let workspace = self.workspace()?;
        if let Some(open) = self.host.ensure_workspace(&self.workspace_id).await
            && open.opening == workspace.opening
        {
            let owner = Arc::new(SessionOwner {
                host: Arc::clone(&self.host),
                workspace: open,
                supervisor: Arc::clone(&self.supervisor),
            });
            return Ok(self.codegraph.index(&owner));
        }
        let mut private = self.private.lock().unwrap_or_else(PoisonError::into_inner);
        let index = private.get_or_insert_with(|| {
            // Nobody watches a worktree's changes from the UI.
            let (changes, _) = mpsc::unbounded_channel();
            let cache = self
                .host
                .profile_root()
                .join("codegraph")
                .join(self.workspace_id.as_str());
            WorkspaceIndex::open(
                Arc::clone(&self.host),
                workspace.clone(),
                cache,
                Pipeline::default(),
                Limits::default(),
                changes,
            )
        });
        Ok(Arc::clone(index))
    }

    /// Paths whose content the graph does not show yet.
    fn missing(&self, view: &View, workspace: &WorkspaceRef, paths: &[String]) -> Vec<String> {
        let unlisted = self.unlisted.lock().unwrap_or_else(PoisonError::into_inner);
        paths
            .iter()
            .filter(|path| language_of(path).is_some() && !unlisted.contains(*path))
            .filter(|path| {
                let indexed = view
                    .graph
                    .files
                    .binary_search_by(|file| file.path.as_str().cmp(path))
                    .ok()
                    .map(|i| view.graph.files[i].content_hash.as_str());
                let on_disk = std::fs::read(workspace.root.join(path))
                    .ok()
                    .map(|bytes| hex(&Sha256::digest(&bytes)));
                indexed != on_disk.as_deref()
            })
            .cloned()
            .collect()
    }

    /// The current graph; waits for the first one of a workspace.
    async fn view(&self) -> Result<View, CodeGraphError> {
        let index = self.index().await?;
        let deadline = Instant::now() + FIRST_GRAPH_WAIT;
        loop {
            let view = index.sync().await;
            if view.snapshot > 0 || view.state == GraphState::Failed || Instant::now() >= deadline {
                return Ok(view);
            }
            tokio::time::sleep(FRESH_POLL).await;
        }
    }

    async fn answer_from_view(
        &self,
        view: View,
        workspace: &WorkspaceRef,
        request: CodeGraphRequest,
    ) -> Result<CodeGraphAnswer, CodeGraphError> {
        if view.snapshot == 0 || view.state == GraphState::Failed {
            return Err(CodeGraphError::Unavailable(
                view.message.unwrap_or_else(|| "still indexing".into()),
            ));
        }
        let graph = view.graph.as_ref();
        let snapshot = SafeU64::saturating(view.snapshot);
        let reply = match request {
            CodeGraphRequest::Search(p) => {
                query::search(graph, snapshot, &p).map(CodeGraphReply::Search)
            }
            CodeGraphRequest::Inspect(p) => query::inspect(graph, snapshot, &p, &observed(graph))
                .map(|r| CodeGraphReply::Inspect(Box::new(r))),
            CodeGraphRequest::Neighbors { params, tests } => {
                query::neighbors_with(graph, snapshot, &params, &observed(graph), tests).map(
                    |found| CodeGraphReply::Neighbors {
                        result: found.result,
                        hidden_tests: found.hidden_tests,
                        test_nodes: found.test_nodes,
                        calls: found.calls.map(|calls| NamedCalls {
                            name: calls.name,
                            typed: calls.typed,
                            syntax: calls.syntax,
                            open: calls.open,
                            related: calls.related,
                        }),
                    },
                )
            }
            CodeGraphRequest::Flow(p) => {
                query::flow(graph, snapshot, &p, &observed(graph)).map(CodeGraphReply::Flow)
            }
            CodeGraphRequest::Impact(mut p) => {
                self.fill_changed(workspace, graph, &mut p).await;
                query::impact(graph, snapshot, &p).map(CodeGraphReply::Impact)
            }
            CodeGraphRequest::EntryPoints(target) => entry_points(graph, &target).map(|found| {
                CodeGraphReply::EntryPoints(
                    found
                        .handlers
                        .into_iter()
                        .chain(found.others)
                        .map(agent_entry)
                        .collect(),
                )
            }),
        }
        .map_err(|error| match error {
            QueryError::UnknownTarget {
                target,
                suggestions,
            } => CodeGraphError::UnknownTarget {
                target,
                suggestions,
            },
            QueryError::InvalidParams(message) => CodeGraphError::Invalid(message),
        })?;
        Ok(CodeGraphAnswer {
            reply,
            semantic_stale: view.semantic == GraphSemanticState::Stale,
        })
    }

    /// Impact without targets means the uncommitted changes.
    async fn fill_changed(
        &self,
        workspace: &WorkspaceRef,
        graph: &Graph,
        params: &mut CodegraphImpactParams,
    ) {
        if !params.targets.is_empty() {
            return;
        }
        params.targets = self
            .host
            .uncommitted_files(workspace)
            .await
            .into_iter()
            .filter(|path| {
                graph
                    .files
                    .binary_search_by(|file| file.path.as_str().cmp(path))
                    .is_ok()
            })
            .collect();
    }

    /// Remembers only paths the index will never list: ignored files, build
    /// output, and files it skipped. A path that is in the graph but differs
    /// on disk is a pending edit, kept for the next freshness check.
    async fn remember_unlisted(&self, view: &View, workspace: &WorkspaceRef, missing: &[String]) {
        let indexed = |path: &str| {
            view.graph
                .files
                .binary_search_by(|file| file.path.as_str().cmp(path))
                .is_ok()
        };
        let mut unlist = Vec::new();
        let mut check_walk = Vec::new();
        for path in missing {
            if indexed(path) {
                continue;
            }
            if is_excluded(path) || view.skipped.iter().any(|file| &file.path == path) {
                unlist.push(path.clone());
            } else {
                check_walk.push(path.clone());
            }
        }
        if !check_walk.is_empty() {
            let host = Arc::clone(&self.host);
            let workspace = workspace.clone();
            let listed = tokio::task::spawn_blocking(move || host.list_files(&workspace).ok())
                .await
                .ok()
                .flatten()
                .map(|paths| paths.into_iter().collect::<HashSet<String>>());
            if let Some(listed) = listed {
                for path in check_walk {
                    if !listed.contains(&path) {
                        unlist.push(path);
                    }
                }
            }
        }
        if !unlist.is_empty() {
            self.unlisted
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .extend(unlist);
        }
    }

    pub async fn query(
        &self,
        request: CodeGraphRequest,
    ) -> Result<CodeGraphAnswer, CodeGraphError> {
        let workspace = self.workspace()?;
        let view = self.view().await?;
        self.answer_from_view(view, &workspace, request).await
    }

    pub async fn query_fresh(
        &self,
        request: CodeGraphRequest,
        paths: Vec<String>,
    ) -> Result<(CodeGraphAnswer, Option<bool>), CodeGraphError> {
        let workspace = self.workspace()?;
        let view = self.view().await?;
        let fresh = view.state == GraphState::Ready
            && view.snapshot > 0
            && self.missing(&view, &workspace, &paths).is_empty();
        let answer = self.answer_from_view(view, &workspace, request).await?;
        Ok((answer, Some(fresh)))
    }

    /// Test-only access to the index the session uses.
    #[doc(hidden)]
    pub async fn index_for_test(&self) -> Result<Arc<WorkspaceIndex>, CodeGraphError> {
        self.index().await
    }

    /// Test-only check of paths remembered as unlisted.
    #[doc(hidden)]
    pub fn unlisted_contains_for_test(&self, path: &str) -> bool {
        self.unlisted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(path)
    }

    pub async fn ensure_fresh(&self, paths: Vec<String>) -> bool {
        let Ok(workspace) = self.workspace() else {
            return false;
        };
        let Ok(index) = self.index().await else {
            return false;
        };
        let deadline = Instant::now() + FRESH_WAIT;
        loop {
            let view = index.sync().await;
            let missing = self.missing(&view, &workspace, &paths);
            if view.state == GraphState::Ready && view.snapshot > 0 && missing.is_empty() {
                return true;
            }
            if Instant::now() >= deadline {
                if view.state == GraphState::Ready {
                    self.remember_unlisted(&view, &workspace, &missing).await;
                }
                return false;
            }
            tokio::time::sleep(FRESH_POLL).await;
        }
    }
}

fn agent_entry(entry: GraphEntryPoint) -> EntryPoint {
    EntryPoint {
        node: entry.node,
        channels: entry.channels,
        via: entry.via,
        status: entry.status,
        basis: entry.basis,
        senders: entry.senders,
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
