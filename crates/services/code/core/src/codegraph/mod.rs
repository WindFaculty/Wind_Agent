//! Code graph indexes, one per open workspace, created on first use.

mod answers;
mod cache;
mod index;
mod observed;
mod type_check;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::{Semaphore, mpsc};
use windagent_code_api::GraphSemanticState;
use windagent_platform::supervisor::ProcessSupervisor;
use windagent_types::WorkspaceId;

use crate::host::{CodeEvent, CodeHost, WorkspaceRef};
pub use answers::{record_traces, traces};
pub(crate) use index::is_excluded;
pub use index::{Change, Limits, Pipeline, View, WorkspaceIndex};
pub use observed::{handler_node, observed};
pub use windagent_codegraph::query::QueryError;

/// What the graph needs from the host of one workspace.
pub trait GraphOwner: Send + Sync + 'static {
    fn workspace(&self) -> WorkspaceRef;
    fn host(&self) -> Arc<dyn CodeHost>;
    fn supervisor(&self) -> Arc<ProcessSupervisor>;
}

#[derive(Clone, Default)]
pub struct CodegraphService {
    inner: Arc<CodegraphInner>,
}

struct CodegraphInner {
    indexes: Mutex<HashMap<WorkspaceId, Arc<WorkspaceIndex>>>,
    /// One type check at a time on this machine.
    type_check: Arc<Semaphore>,
}

impl Default for CodegraphInner {
    fn default() -> Self {
        Self {
            indexes: Mutex::default(),
            type_check: Arc::new(Semaphore::new(1)),
        }
    }
}

impl CodegraphService {
    /// The index of the workspace, started on the first call.
    pub fn index(&self, owner: &Arc<impl GraphOwner>) -> Arc<WorkspaceIndex> {
        let mut indexes = self
            .inner
            .indexes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let workspace = owner.workspace();
        let id = workspace.id.clone();
        if let Some(index) = indexes.get(&id)
            && index.workspace().opening == workspace.opening
        {
            return Arc::clone(index);
        }
        let host = owner.host();
        let (changes, mut published) = mpsc::unbounded_channel::<Change>();
        let events = Arc::clone(&host);
        let event_workspace = id.clone();
        tokio::spawn(async move {
            while let Some(change) = published.recv().await {
                events.publish(CodeEvent::CodegraphChanged {
                    workspace_id: event_workspace.clone(),
                    snapshot: change.snapshot,
                    state: change.state,
                    semantic: change.semantic,
                    changed_files: change.changed_files,
                });
            }
        });
        let cache_dir = host.profile_root().join("codegraph").join(id.as_str());
        let index = WorkspaceIndex::open(
            host,
            workspace,
            cache_dir,
            Pipeline::default(),
            Limits::default(),
            changes,
        );
        indexes.insert(id, Arc::clone(&index));
        index
    }

    /// Stops the index and frees its memory.
    pub fn close(&self, id: &WorkspaceId) {
        let removed = self
            .inner
            .indexes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id);
        if let Some(index) = removed {
            index.stop();
        }
    }

    /// Starts a type check unless one cannot run; the reason is then left in
    /// the index's message.
    pub async fn refresh_semantic(&self, owner: &Arc<impl GraphOwner>) -> GraphSemanticState {
        let index = self.index(owner);
        if index.view().semantic == GraphSemanticState::Running {
            return GraphSemanticState::Running;
        }
        let refuse = |state: GraphSemanticState, message: &str| {
            index.set_semantic(state, None, Some(message.to_string()));
            state
        };
        let Ok(permit) = Arc::clone(&self.inner.type_check).try_acquire_owned() else {
            let view = index.view();
            return refuse(view.semantic, "another type check is running");
        };
        let workspace = owner.workspace();
        let supervisor = owner.supervisor();
        let program = match crate::lsp::rust_analyzer(&workspace, &supervisor).await {
            Ok(Some(program)) => program,
            Ok(None) => {
                return refuse(
                    GraphSemanticState::Unavailable,
                    "rust-analyzer was not found on PATH",
                );
            }
            Err(message) => return refuse(GraphSemanticState::Unavailable, &message),
        };
        if type_check::free_memory_bytes()
            .is_some_and(|free| free < type_check::MIN_FREE_MEMORY_BYTES)
        {
            return refuse(
                GraphSemanticState::Failed,
                "a type check needs 8 GB of free memory",
            );
        }
        type_check::start(index, supervisor, program, permit);
        GraphSemanticState::Running
    }
}
