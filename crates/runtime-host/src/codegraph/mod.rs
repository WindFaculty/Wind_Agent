//! Code graph indexes, one per open workspace, created on first use.

mod cache;
mod index;
mod observed;
mod type_check;

use crate::supervisor::ProcessSupervisor;
use futures_util::future::BoxFuture;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use windagent_workspace::Workspace;

pub(crate) use index::is_excluded;
pub use index::{Change, Limits, Pipeline, View, WorkspaceIndex};
pub use observed::{handler_node, observed};
use tokio::sync::{Semaphore, mpsc};
use windagent_code_api::GraphSemanticState;
use windagent_types::{SafeU64, WorkspaceId};
use windagent_workspace_api::WorkspaceUpdate;

pub struct CodegraphService {
    indexes: Mutex<HashMap<WorkspaceId, Arc<WorkspaceIndex>>>,
    /// One type check at a time on this machine.
    type_check: Arc<Semaphore>,
}

impl Default for CodegraphService {
    fn default() -> Self {
        Self {
            indexes: Mutex::default(),
            type_check: Arc::new(Semaphore::new(1)),
        }
    }
}

/// What the graph needs from the open workspace it belongs to.
pub trait GraphOwner: Send + Sync + 'static {
    fn workspace(&self) -> &Arc<Workspace>;
    /// Folder of the profile, where the graph keeps its cache.
    fn cache_root(&self) -> &Path;
    fn supervisor(&self) -> &Arc<ProcessSupervisor>;
    fn publish(&self, update: WorkspaceUpdate) -> BoxFuture<'_, ()>;
}

impl CodegraphService {
    /// The index of the workspace, started on the first call.
    pub fn index(&self, owner: &Arc<impl GraphOwner>) -> Arc<WorkspaceIndex> {
        let id = owner.workspace().id().clone();
        let mut indexes = self
            .indexes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(index) = indexes.get(&id)
            && Arc::ptr_eq(index.workspace(), owner.workspace())
        {
            return Arc::clone(index);
        }
        let (changes, mut published) = mpsc::unbounded_channel::<Change>();
        let notify = Arc::downgrade(owner);
        tokio::spawn(async move {
            while let Some(change) = published.recv().await {
                let Some(owner) = notify.upgrade() else { break };
                owner
                    .publish(WorkspaceUpdate::CodegraphChanged {
                        snapshot: SafeU64::saturating(change.snapshot),
                        state: change.state,
                        semantic: change.semantic,
                        changed_files: change.changed_files,
                    })
                    .await;
            }
        });
        let cache_dir = owner.cache_root().join("codegraph").join(id.as_str());
        let index = WorkspaceIndex::open(
            Arc::clone(owner.workspace()),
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
        let Ok(permit) = Arc::clone(&self.type_check).try_acquire_owned() else {
            let view = index.view();
            return refuse(view.semantic, "another type check is running");
        };
        let supervisor = Arc::clone(owner.supervisor());
        let program = match crate::lsp::rust_analyzer(owner.workspace(), &supervisor).await {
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
