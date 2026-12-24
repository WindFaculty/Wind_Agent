//! Code graph indexes, one per open workspace, created on first use.

mod answers;
mod cache;
mod index;
mod observed;
mod type_check;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::{Semaphore, mpsc};
use windagent_code_api::{GraphSemanticState, GraphState};
use windagent_platform::supervisor::ProcessSupervisor;
use windagent_types::WorkspaceId;

use crate::host::{CodeEvent, CodeHost, WorkspaceRef};
pub(crate) use index::is_excluded;
pub use index::{Change, Limits, Pipeline, View, WorkspaceIndex};
pub use observed::{handler_node, observed};
pub use windagent_codegraph::query::QueryError;

pub struct CodegraphService {
    host: Arc<dyn CodeHost>,
    supervisor: Arc<ProcessSupervisor>,
    indexes: Mutex<HashMap<WorkspaceId, Arc<WorkspaceIndex>>>,
    /// One type check at a time on this machine.
    type_check: Arc<Semaphore>,
}

impl CodegraphService {
    #[must_use]
    pub fn new(host: Arc<dyn CodeHost>, supervisor: Arc<ProcessSupervisor>) -> Self {
        Self {
            host,
            supervisor,
            indexes: Mutex::default(),
            type_check: Arc::new(Semaphore::new(1)),
        }
    }

    fn indexes(&self) -> MutexGuard<'_, HashMap<WorkspaceId, Arc<WorkspaceIndex>>> {
        self.indexes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The index of the workspace, started on the first call.
    pub fn index(&self, workspace: &WorkspaceRef) -> Arc<WorkspaceIndex> {
        let mut indexes = self.indexes();
        let id = workspace.id.clone();
        if let Some(index) = indexes.get(&id)
            && index.workspace().opening == workspace.opening
            && !index.ended()
        {
            return Arc::clone(index);
        }
        let host = Arc::clone(&self.host);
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
            workspace.clone(),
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
        let removed = self.indexes().remove(id);
        if let Some(index) = removed {
            index.stop();
        }
    }

    /// Whether an index is being built or types are being checked.
    pub fn busy(&self) -> bool {
        self.type_check.available_permits() == 0
            || self
                .indexes()
                .values()
                .any(|index| !index.ended() && index.view().state == GraphState::Indexing)
    }

    /// Starts a type check unless one cannot run; the reason is then left in
    /// the index's message.
    pub async fn refresh_semantic(&self, workspace: &WorkspaceRef) -> GraphSemanticState {
        let index = self.index(workspace);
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
        let supervisor = Arc::clone(&self.supervisor);
        let program = match crate::lsp::rust_analyzer(workspace, &supervisor).await {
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
