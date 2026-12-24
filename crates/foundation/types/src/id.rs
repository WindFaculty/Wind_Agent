//! Identifiers. One list for the whole host, so an id keeps its type when it
//! crosses from one domain to another or onto the wire.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

macro_rules! string_id {
    ($($(#[$meta:meta])* $name:ident),+ $(,)?) => {$(
        $(#[$meta])*
        #[derive(
            Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
        )]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            #[must_use]
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl<T: Into<String>> From<T> for $name {
            fn from(value: T) -> Self {
                Self(value.into())
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(&self.0)
            }
        }
    )+};
}

string_id!(
    WorkspaceId,
    SessionId,
    TurnId,
    ItemId,
    ToolCallId,
    ApprovalId,
    ChangeId,
    ChangeNoteId,
    HunkId,
    CheckpointId,
    JobId,
    RunId,
    OrchestrationRunId,
    WorkerId,
    NotificationId,
    ScheduleId,
    CallId,
    ProviderId,
    ModelId,
    BudgetId,
    /// GitHub Actions run id.
    CiRunId,
    WorktreeId,
    /// Large content kept by the host; read it with `blob.read`.
    BlobId,
    /// Chosen by the client. Repeating a command with the same id returns the first result.
    RequestId,
    /// Opaque position in a list.
    Cursor,
    DepartmentId,
    EmployeeId,
    GoalId,
    ProjectId,
    CompanyTaskId,
    EvalSuiteId,
    EvalRunId,
    ExecId,
    TerminalId,
    VmActivityId,
    /// A machine: the id of the session it belongs to, its name, or `host`.
    VmId,
    VoiceCallId,
    ConfirmId,
    TaskId,
    GateId,
    MessageId,
    /// Slug: `[a-z0-9][a-z0-9_-]{0,47}`.
    TriggerId,
    AttentionId,
    InsightId,
    MemoryId,
    MemoryUpkeepId,
    MemoryBatchId,
    BrowserRunId,
    TraceId,
);

// Names of protocol v3; they go away with it.
string_id!(
    ChangeSetId,
    ContentRef,
    ClientRequestId,
    OrchRunId,
    OrchTaskId,
    OrchDispatchId,
    OrchMessageId,
    OrchGateId,
    ReviewNoteId,
);
