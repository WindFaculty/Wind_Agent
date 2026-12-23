//! Value types shared by every namespace.

use std::borrow::Cow;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize};
use windagent_api_macros::dto;

/// Deserialiser that `#[dto]` puts on `Option` fields: absent is fine, `null` is not.
pub fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// Integer that JavaScript represents exactly (at most 2^53 - 1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct SafeU64(u64);

impl SafeU64 {
    pub const MAX: u64 = 9_007_199_254_740_991;

    /// Clamps to [`SafeU64::MAX`].
    #[must_use]
    pub const fn new(value: u64) -> Self {
        if value <= Self::MAX {
            Self(value)
        } else {
            Self(Self::MAX)
        }
    }

    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl From<u32> for SafeU64 {
    fn from(value: u32) -> Self {
        Self(value.into())
    }
}

impl<'de> Deserialize<'de> for SafeU64 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = u64::deserialize(deserializer)?;
        if value > Self::MAX {
            return Err(serde::de::Error::custom("integer exceeds 2^53 - 1"));
        }
        Ok(Self(value))
    }
}

impl JsonSchema for SafeU64 {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        "SafeU64".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({ "type": "integer", "minimum": 0, "maximum": Self::MAX })
    }
}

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
    TriggerId,
    AttentionId,
    InsightId,
    MemoryId,
    MemoryUpkeepId,
    MemoryBatchId,
    BrowserRunId,
    TraceId,
);

/// Model chosen for a call. `auto`/`auto` lets the host pick per turn.
#[dto]
pub struct ModelRef {
    pub provider_id: ProviderId,
    pub model_id: ModelId,
}

/// Position in one topic. Pass it as `since` to continue without a gap.
#[dto]
pub struct Watermark {
    pub epoch: String,
    pub seq: SafeU64,
}

/// Identifies one version of a file on disk.
#[dto]
pub struct FileVersion {
    pub sha256: String,
    pub size: SafeU64,
    pub mtime_ms: SafeU64,
}

/// Lines are counted from 1 and both ends are included.
#[dto]
pub struct LineRange {
    pub start_line: SafeU64,
    pub end_line: SafeU64,
}

/// A passage that the user selected in a file, kept so that it can be found again after edits.
#[dto]
pub struct TextQuote {
    /// The selected text as shown, without markup.
    pub exact: String,
    /// A few words before and after, to tell equal passages apart.
    pub prefix: Option<String>,
    pub suffix: Option<String>,
    /// CSS selector of the element, for a page shown as HTML.
    pub selector: Option<String>,
}

/// Result of a command that returns nothing.
#[dto]
pub struct Empty {}

/// Accepted long-running work: follow topic `job:<job_id>` or call `job.get`.
#[dto]
pub struct JobAccepted {
    pub job_id: JobId,
}
