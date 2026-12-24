//! The Agent's `code_graph` tool and the runtime trace view, on top of the
//! workspace code graph index.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;
use windagent_agent::code_graph::{
    CodeGraphAnswer, CodeGraphError, CodeGraphReply, CodeGraphRequest, CodeGraphService,
    CodeGraphToolMode, EntryPoint, NamedCalls,
};
use windagent_code_api::{CodegraphImpactParams, GraphSemanticState, GraphState};
use windagent_codegraph::entry_points::{EntryPoint as GraphEntryPoint, entry_points};
use windagent_codegraph::extract::language_of;
use windagent_codegraph::graph::Graph;
use windagent_codegraph::query::{self, QueryError};
use windagent_setting_api::HostSettings;
use windagent_types::SafeU64;
use windagent_workspace::Workspace;

use crate::codegraph::{Limits, Pipeline, View, WorkspaceIndex, observed};
use crate::git::uncommitted_files;
use crate::sessions::Sessions;

/// Below the tool's own two seconds, so that giving up is remembered here.
const FRESH_WAIT: Duration = Duration::from_millis(1_800);
const FRESH_POLL: Duration = Duration::from_millis(100);
/// How long a query waits for the first graph of a workspace. Failing costs the
/// agent a whole model turn, so this is longer than waiting for a refresh.
const FIRST_GRAPH_WAIT: Duration = Duration::from_secs(8);

/// Binds `code_graph` to a session unless it is switched off.
pub(crate) fn install(
    session: &windagent_agent::Session,
    state: &Arc<Sessions>,
    workspace: &Arc<Workspace>,
    settings: &HostSettings,
) {
    let enabled = settings
        .code_graph
        .as_ref()
        .is_none_or(|code_graph| code_graph.agent_tool);
    let mode = CodeGraphToolMode::from_env(enabled);
    if mode == CodeGraphToolMode::Off {
        return;
    }
    let service = Arc::new(HostCodeGraph {
        state: Arc::downgrade(state),
        workspace: Arc::clone(workspace),
        private: Mutex::default(),
        unlisted: Mutex::default(),
    });
    // Build the graph while the model thinks about its first step.
    let warm = Arc::clone(&service);
    tokio::spawn(async move {
        let _ = warm.index().await;
    });
    session.set_code_graph_service(service, mode);
}

struct HostCodeGraph {
    state: std::sync::Weak<Sessions>,
    workspace: Arc<Workspace>,
    /// Index of an execution workspace (a worktree) the host does not list.
    private: Mutex<Option<Arc<WorkspaceIndex>>>,
    /// Written paths the index never lists (ignored by Git, too large):
    /// waiting for them again would slow every query.
    unlisted: Mutex<HashSet<String>>,
}

impl HostCodeGraph {
    /// The index the UI uses when the session works in an open workspace.
    async fn index(&self) -> Result<Arc<WorkspaceIndex>, CodeGraphError> {
        let gone = || CodeGraphError::Unavailable("the host is shutting down".into());
        let state = self.state.upgrade().ok_or_else(gone)?;
        if let Ok(actor) = state.ensure_workspace(self.workspace.id()).await
            && Arc::ptr_eq(&actor.workspace, &self.workspace)
        {
            return Ok(state.codegraph.index(&actor));
        }
        let mut private = self.private.lock().unwrap_or_else(PoisonError::into_inner);
        let index = private.get_or_insert_with(|| {
            // Nobody watches a worktree's changes from the UI.
            let (changes, _) = mpsc::unbounded_channel();
            let cache = state
                .profile_root
                .root()
                .join("codegraph")
                .join(self.workspace.id().as_str());
            WorkspaceIndex::open(
                Arc::clone(&self.workspace),
                cache,
                Pipeline::default(),
                Limits::default(),
                changes,
            )
        });
        Ok(Arc::clone(index))
    }

    /// Paths whose content the graph does not show yet.
    fn missing(&self, view: &View, paths: &[String]) -> Vec<String> {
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
                let on_disk = std::fs::read(self.workspace.root().join(path))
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

    async fn answer(&self, request: CodeGraphRequest) -> Result<CodeGraphAnswer, CodeGraphError> {
        let view = self.view().await?;
        self.answer_from_view(view, request).await
    }

    async fn answer_from_view(
        &self,
        view: View,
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
                self.fill_changed(graph, &mut p).await;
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
    async fn fill_changed(&self, graph: &Graph, params: &mut CodegraphImpactParams) {
        let Some(state) = self.state.upgrade() else {
            return;
        };
        if !params.targets.is_empty() {
            return;
        }
        params.targets = uncommitted_files(&state, self.workspace.display_root())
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
    async fn remember_unlisted(&self, view: &View, missing: &[String]) {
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
            if crate::codegraph::is_excluded(path)
                || view.skipped.iter().any(|file| &file.path == path)
            {
                unlist.push(path.clone());
            } else {
                check_walk.push(path.clone());
            }
        }
        if !check_walk.is_empty() {
            let workspace = Arc::clone(&self.workspace);
            let listed = tokio::task::spawn_blocking(move || {
                windagent_workspace::search::walk_files(&workspace, false)
                    .ok()
                    .map(|paths| {
                        paths
                            .iter()
                            .map(|path| windagent_workspace::paths::path_string(path))
                            .collect::<HashSet<String>>()
                    })
            })
            .await
            .ok()
            .flatten();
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

impl CodeGraphService for HostCodeGraph {
    fn query<'a>(
        &'a self,
        _workspace: &'a Workspace,
        request: CodeGraphRequest,
    ) -> BoxFuture<'a, Result<CodeGraphAnswer, CodeGraphError>> {
        Box::pin(self.answer(request))
    }

    fn query_fresh<'a>(
        &'a self,
        _workspace: &'a Workspace,
        request: CodeGraphRequest,
        paths: Vec<String>,
    ) -> BoxFuture<'a, Result<(CodeGraphAnswer, Option<bool>), CodeGraphError>> {
        Box::pin(async move {
            let view = self.view().await?;
            let fresh = view.state == GraphState::Ready
                && view.snapshot > 0
                && self.missing(&view, &paths).is_empty();
            let answer = self.answer_from_view(view, request).await?;
            Ok((answer, Some(fresh)))
        })
    }

    fn ensure_fresh<'a>(
        &'a self,
        _workspace: &'a Workspace,
        paths: Vec<String>,
    ) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            let Ok(index) = self.index().await else {
                return false;
            };
            let deadline = Instant::now() + FRESH_WAIT;
            loop {
                let view = index.sync().await;
                let missing = self.missing(&view, &paths);
                if view.state == GraphState::Ready && view.snapshot > 0 && missing.is_empty() {
                    return true;
                }
                if Instant::now() >= deadline {
                    if view.state == GraphState::Ready {
                        self.remember_unlisted(&view, &missing).await;
                    }
                    return false;
                }
                tokio::time::sleep(FRESH_POLL).await;
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_protocol::Profile;

    use crate::memory::HostPaths;
    use crate::state::HostState;

    #[tokio::test(flavor = "multi_thread")]
    async fn query_fresh_reports_the_graph_it_used() {
        use windagent_code_api::CodegraphSearchParams;

        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("ws");
        std::fs::create_dir_all(&root).expect("root");
        std::fs::write(root.join("lib.rs"), "pub fn alpha() {}\n").expect("write");
        let paths =
            HostPaths::from_root(Profile::Dev, &temp.path().join("profile")).expect("paths");
        let state = HostState::new(paths).expect("state");
        let workspace = state.registry.open(&root).expect("open");
        workspace.start_watcher().expect("watcher");
        let graph = HostCodeGraph {
            state: Arc::downgrade(&state),
            workspace: Arc::clone(&workspace),
            private: Mutex::default(),
            unlisted: Mutex::default(),
        };
        let index = graph.index().await.expect("index");
        let request = || {
            CodeGraphRequest::Search(CodegraphSearchParams {
                workspace_id: workspace.id().clone(),
                query: "alpha".into(),
                limit: Some(SafeU64::new(5)),
            })
        };
        let (answer, fresh) =
            CodeGraphService::query_fresh(&graph, &workspace, request(), Vec::new())
                .await
                .expect("query");
        assert_eq!(fresh, Some(true));
        assert!(matches!(answer.reply, CodeGraphReply::Search(_)));

        workspace.stop_watcher();
        tokio::time::sleep(Duration::from_millis(300)).await;
        tokio::time::sleep(Duration::from_millis(2_100)).await;
        index.sync().await;
        std::fs::write(root.join("lib.rs"), "pub fn beta() {}\n").expect("edit");
        let (_, fresh) =
            CodeGraphService::query_fresh(&graph, &workspace, request(), vec!["lib.rs".into()])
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
        let paths =
            HostPaths::from_root(Profile::Dev, &temp.path().join("profile")).expect("paths");
        let state = HostState::new(paths).expect("state");
        let workspace = state.registry.open(&root).expect("open");
        workspace.start_watcher().expect("watcher");
        let graph = HostCodeGraph {
            state: Arc::downgrade(&state),
            workspace: Arc::clone(&workspace),
            private: Mutex::default(),
            unlisted: Mutex::default(),
        };
        let index = graph.index().await.expect("index");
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

        let fresh = graph.ensure_fresh(&workspace, vec!["lib.rs".into()]).await;

        assert!(!fresh, "no stat refresh can happen within the wait");
        assert!(
            !graph.unlisted.lock().expect("unlisted").contains("lib.rs"),
            "a pending edit must stay fresh-checked on later queries"
        );
    }
}
