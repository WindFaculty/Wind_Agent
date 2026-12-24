use crate::ChangeSource;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_code_api::{GraphSemanticState, GraphState};
use windagent_types::{ChangeSetId, Event, SafeU64, TurnId, WorkspaceId, optional};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkspaceUpdate {
    FilesChanged {
        paths: Vec<String>,
        source: ChangeSource,
    },
    LockChanged {
        locked: bool,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        by_turn_id: Option<TurnId>,
    },
    ExternalChangeDetected {
        paths: Vec<String>,
    },
    ReviewChanged {
        changeset_id: ChangeSetId,
    },
    /// A new code graph snapshot was published, or its state changed.
    CodegraphChanged {
        snapshot: SafeU64,
        state: GraphState,
        semantic: GraphSemanticState,
        /// Files re-indexed by this snapshot; empty after a full scan.
        changed_files: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceUpdateNotification {
    pub workspace_id: WorkspaceId,
    pub seq: SafeU64,
    pub update: WorkspaceUpdate,
}

impl Event for WorkspaceUpdateNotification {}
