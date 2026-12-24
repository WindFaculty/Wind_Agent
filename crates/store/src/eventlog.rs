//! Append-only JSONL session event log (DES-G3-043, ADR-G3-003).
//!
//! See the crate documentation for the line format and the list of stored
//! event types. Every batch is one `write_all` followed by `sync_data`; the
//! final line of the batch is a `sync` line carrying its event count and last
//! sequence number so torn batches are detectable after a crash.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;
use windagent_extension_api::{HookOutcome, SkillSource};
use windagent_gateway_api::{ModelTier, Protocol, RoutingCause, RoutingSource};
use windagent_memory_api::{MemoryAction, MemoryScope};
use windagent_policy_api::{
    PermissionCategory, PermissionDecision, PermissionExpiry, PermissionResolvedBy,
};
use windagent_session_api::{
    CheckpointKind, ContentBlock, ModeSource, PlanExecutePlace, RewindScope, SearchCitation,
    SessionMode, SpecTask, TodoItem, ToolKind, ToolStatus, TurnState,
};
use windagent_types::{
    CallId, ChangeSetId, ContentRef, HunkId, ItemId, ModelId, ModelRef, ProviderId, RequestId,
    SessionId, ToolCallId, TurnId, WorkspaceId,
};
use windagent_workspace_api::{ChangeSource, ReviewNote};

use crate::{Result, StoreError};

pub const EVENT_SCHEMA_VERSION: u8 = 1;
pub const SYNC_TYPE: &str = "sync";
/// A batch closes when this many events are pending.
pub const MAX_BATCH_EVENTS: usize = 64;
/// A batch closes this long after its first pending event.
pub const FLUSH_INTERVAL: Duration = Duration::from_millis(250);

/// Masks registered secret values in every payload string before the event
/// is queued for disk.
fn redact_record(mut record: EventRecord) -> EventRecord {
    let type_name = record.event.type_name().to_string();
    if let Ok(mut payload) = record.event.payload() {
        redact_registered_value(&mut payload);
        record.event = StoredEvent::from_parts(&type_name, payload);
    }
    record
}

fn redact_registered_value(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::String(text) => {
            let (clean, _) = windagent_redaction::redact_registered_secrets(text);
            *text = clean;
        }
        serde_json::Value::Array(items) => {
            for item in items {
                redact_registered_value(item);
            }
        }
        serde_json::Value::Object(fields) => {
            for field in fields.values_mut() {
                redact_registered_value(field);
            }
        }
        _ => {}
    }
}

/// Current unix time in milliseconds.
pub fn now_ms() -> i64 {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    i64::try_from(millis).unwrap_or(i64::MAX)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    Main,
    Subagent,
}

impl SessionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Subagent => "subagent",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionCreated {
    pub workspace_id: WorkspaceId,
    pub kind: SessionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<SessionId>,
    pub title: String,
    pub model_ref: ModelRef,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionRenamed {
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SessionDeleted {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnStarted {
    pub turn_id: TurnId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_turn_id: Option<TurnId>,
    pub model_ref: ModelRef,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnCompleted {
    pub turn_id: TurnId,
    pub state: TurnState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnStateChanged {
    pub turn_id: TurnId,
    pub state: TurnState,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UserMessage {
    pub item_id: ItemId,
    pub text_preview: String,
    /// Full prompt content so a loaded session rebuilds the model context.
    /// Empty in logs written before F4b.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub content: Vec<ContentBlock>,
    /// True for loop-generated system user-role messages (e.g. continue-nudges)
    /// so replay and UI do not treat them as human-typed prompts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<bool>,
    /// Readable title when the host started the turn itself (e.g. an
    /// orchestration wake batch); the model still receives `content`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_title: Option<String>,
    /// Whether that host-written activity ended well; logs written before the
    /// field existed read as a successful activity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_ok: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemCompleted {
    pub item_id: ItemId,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_preview: Option<String>,
    /// Full item JSON so a loaded session rebuilds the model context. Absent
    /// in logs written before F4b.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<Value>,
}

/// Coalesced streaming text of one item. `text` accumulates the deltas of a
/// batch; the record carries the sequence number of the last merged delta.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemDelta {
    pub item_id: ItemId,
    pub text: String,
    /// Item kind (`agent_message` or `agent_reasoning`); absent in F1 logs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallRecorded {
    pub item_id: ItemId,
    pub tool_call_id: ToolCallId,
    pub tool: String,
    pub title: String,
    pub kind: ToolKind,
    pub args_preview: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallUpdated {
    pub tool_call_id: ToolCallId,
    pub status: ToolStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_ref: Option<ContentRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citations: Option<Vec<SearchCitation>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PermissionRequested {
    pub request_id: RequestId,
    pub tool_call_id: ToolCallId,
    pub category: PermissionCategory,
    pub summary: String,
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    pub approval_token: String,
    pub expires: PermissionExpiry,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PermissionResolved {
    pub request_id: RequestId,
    pub decision: PermissionDecision,
    pub by: PermissionResolvedBy,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelCallStarted {
    pub call_id: CallId,
    pub provider_id: ProviderId,
    pub model_id: ModelId,
    pub protocol: Protocol,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelChanged {
    pub model_ref: ModelRef,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompactionStarted {
    pub tokens_before: u64,
}

/// One completed compaction. `summary` replaces every item with a sequence at
/// or below `covers_until_seq` in the model context.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Compaction {
    pub item_id: ItemId,
    pub summary: String,
    pub covers_until_seq: u64,
    pub tokens_before: u64,
    pub tokens_after: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TodoUpdated {
    pub items: Vec<TodoItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SafetyVerdict {
    pub turn_id: TurnId,
    pub tool_call_id: ToolCallId,
    pub tool: String,
    pub summary: String,
    pub verdict: windagent_policy_api::VerdictKind,
    pub category: String,
    pub reason: String,
    pub backend: windagent_policy_api::SafetyBackend,
    pub model: String,
    pub latency_ms: u64,
    pub cached: bool,
    pub fail_closed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p_block: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoutingDecided {
    pub turn_id: TurnId,
    pub chosen: ModelRef,
    pub cause: RoutingCause,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<ModelTier>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_type: Option<String>,
    pub source: RoutingSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub classifier: Option<ModelRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<String>,
    pub latency_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrowserStep {
    pub tool_call_id: ToolCallId,
    pub run_id: String,
    pub step: u64,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub url: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModeChanged {
    pub mode: SessionMode,
    pub previous_mode: SessionMode,
    pub source: ModeSource,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanProposed {
    pub plan_id: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanExecuted {
    pub plan_id: String,
    pub place: PlanExecutePlace,
    pub target_session_id: SessionId,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpecUpdated {
    pub spec_id: String,
    pub requirements_path: String,
    pub design_path: String,
    pub tasks_path: String,
    pub tasks: Vec<SpecTask>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkillActivated {
    pub skill_name: String,
    pub source: SkillSource,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HookRan {
    pub event: String,
    pub hook_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    pub outcome: HookOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<u64>,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryUpdated {
    pub memory_id: String,
    pub scope: MemoryScope,
    pub action: MemoryAction,
    pub is_new: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckpointCreated {
    pub checkpoint_id: String,
    pub turn_id: TurnId,
    pub kind: CheckpointKind,
    pub files_changed: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rewound {
    pub checkpoint_id: String,
    pub scope: RewindScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cutoff_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rescue_checkpoint_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangeSetFileEntry {
    /// New path for a rename, otherwise the changed path.
    pub path: String,
    /// Previous path of a rename.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    pub op: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pre_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_hash: Option<String>,
    pub added: u64,
    pub removed: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangeSetRecorded {
    pub changeset_id: ChangeSetId,
    pub workspace_id: WorkspaceId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
    pub source: ChangeSource,
    pub files: Vec<ChangeSetFileEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangeSetReview {
    pub changeset_id: ChangeSetId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hunk_id: Option<HunkId>,
    pub review_state: String,
}

/// One review-note mutation (add/update/resolve/delete) with the full note
/// snapshot after the change plus the optional idempotency receipt for its
/// `request_id`. `deleted` removes the note from the index projection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewNoteEvent {
    pub note: ReviewNote,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<ReviewNoteReceipt>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewNoteReceipt {
    pub method: String,
    pub request_id: String,
    pub payload_hash: String,
    pub result_json: String,
}

/// Who made a model call, as recorded in the usage ledger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCallCaller {
    /// `main`, `worker`, `assistant` or `system`.
    pub kind: String,
    /// Worker name, only for `worker`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Why a call used its model, as recorded in the usage ledger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCallRouting {
    /// `auto`, `failover`, `budget_downgrade` or `escalation`.
    pub cause: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// One model tried during a call, in order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCallAttempt {
    pub provider_id: String,
    pub model_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelCallFinished {
    pub call_id: CallId,
    pub turn_id: TurnId,
    pub provider_id: ProviderId,
    pub model_id: ModelId,
    pub protocol: Protocol,
    pub started: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_byte_ms: Option<u64>,
    pub ended: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Stable error name kept next to the human message (`provider_auth`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<ModelCallCaller>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing: Option<ModelCallRouting>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attempts: Vec<ModelCallAttempt>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextMeasure {
    pub bytes: u64,
    pub tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolMeasure {
    pub count: u64,
    pub bytes: u64,
    pub tokens: u64,
}

/// Cơ cấu request thực đã gửi tại một lần gọi model (CT0.1): chỉ số đếm và
/// tên thành phần/tool, tuyệt đối không chứa nội dung message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextBreakdown {
    pub call_id: CallId,
    pub turn_id: TurnId,
    pub total_bytes: u64,
    pub total_tokens: u64,
    /// Tên thành phần cố định -> byte/token ước lượng.
    pub components: BTreeMap<String, ContextMeasure>,
    /// Tên tool -> tổng byte/token/số lần của `arguments_json` tool call.
    pub tool_arguments: BTreeMap<String, ToolMeasure>,
    /// Tên tool -> tổng byte/token/số kết quả tool trong request.
    pub tool_results: BTreeMap<String, ToolMeasure>,
    /// Số tool result đang bị projection che tại call này.
    pub masked_results: u64,
}

/// Any event type not understood by this build is preserved verbatim.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawEvent {
    #[serde(rename = "type")]
    pub type_name: String,
    pub payload: Value,
}

/// Typed event payloads plus a raw fallback. Serialised with the adjacently
/// tagged shape `{"type": "...", "payload": { ... }}` when used directly.
#[derive(Debug, Clone, PartialEq)]
pub enum StoredEvent {
    SessionCreated(SessionCreated),
    SessionRenamed(SessionRenamed),
    SessionDeleted(SessionDeleted),
    TurnStarted(TurnStarted),
    TurnCompleted(TurnCompleted),
    TurnState(TurnStateChanged),
    UserMessage(UserMessage),
    ItemCompleted(ItemCompleted),
    ItemDelta(ItemDelta),
    ToolCall(ToolCallRecorded),
    ToolCallUpdate(ToolCallUpdated),
    PermissionRequested(PermissionRequested),
    PermissionResolved(PermissionResolved),
    ChangeSetRecorded(ChangeSetRecorded),
    ChangeSetReview(ChangeSetReview),
    ReviewNote(ReviewNoteEvent),
    ModelCallStarted(ModelCallStarted),
    ModelCallFinished(ModelCallFinished),
    ContextBreakdown(ContextBreakdown),
    ModelChanged(ModelChanged),
    CompactionStarted(CompactionStarted),
    Compaction(Compaction),
    TodoUpdated(TodoUpdated),
    SafetyVerdict(SafetyVerdict),
    RoutingDecided(RoutingDecided),
    BrowserStep(BrowserStep),
    ModeChanged(ModeChanged),
    PlanProposed(PlanProposed),
    PlanExecuted(PlanExecuted),
    SpecUpdated(SpecUpdated),
    SkillActivated(SkillActivated),
    HookRan(HookRan),
    MemoryUpdated(MemoryUpdated),
    CheckpointCreated(CheckpointCreated),
    Rewound(Rewound),
    Raw(RawEvent),
}

impl StoredEvent {
    pub fn type_name(&self) -> &str {
        match self {
            Self::SessionCreated(_) => "session_created",
            Self::SessionRenamed(_) => "session_renamed",
            Self::SessionDeleted(_) => "session_deleted",
            Self::TurnStarted(_) => "turn_started",
            Self::TurnCompleted(_) => "turn_completed",
            Self::TurnState(_) => "turn_state",
            Self::UserMessage(_) => "user_message",
            Self::ItemCompleted(_) => "item_completed",
            Self::ItemDelta(_) => "item_delta",
            Self::ToolCall(_) => "tool_call",
            Self::ToolCallUpdate(_) => "tool_call_update",
            Self::PermissionRequested(_) => "permission_requested",
            Self::PermissionResolved(_) => "permission_resolved",
            Self::ChangeSetRecorded(_) => "changeset_recorded",
            Self::ChangeSetReview(_) => "changeset_review",
            Self::ReviewNote(_) => "review_note",
            Self::ModelCallStarted(_) => "model_call_started",
            Self::ModelCallFinished(_) => "model_call_finished",
            Self::ContextBreakdown(_) => "context_breakdown",
            Self::ModelChanged(_) => "model_changed",
            Self::CompactionStarted(_) => "compaction_started",
            Self::Compaction(_) => "compaction",
            Self::TodoUpdated(_) => "todo_updated",
            Self::SafetyVerdict(_) => "safety_verdict",
            Self::RoutingDecided(_) => "routing_decided",
            Self::BrowserStep(_) => "browser_step",
            Self::ModeChanged(_) => "mode_changed",
            Self::PlanProposed(_) => "plan_proposed",
            Self::PlanExecuted(_) => "plan_executed",
            Self::SpecUpdated(_) => "spec_updated",
            Self::SkillActivated(_) => "skill_activated",
            Self::HookRan(_) => "hook_ran",
            Self::MemoryUpdated(_) => "memory_updated",
            Self::CheckpointCreated(_) => "checkpoint_created",
            Self::Rewound(_) => "rewound",
            Self::Raw(raw) => &raw.type_name,
        }
    }

    /// Parses a known payload, falling back to [`StoredEvent::Raw`] when the
    /// type is unknown or its payload is malformed.
    pub fn from_parts(type_name: &str, payload: Value) -> Self {
        let parsed = match type_name {
            "session_created" => {
                parse_payload::<SessionCreated>(&payload).map(Self::SessionCreated)
            }
            "session_renamed" => {
                parse_payload::<SessionRenamed>(&payload).map(Self::SessionRenamed)
            }
            "session_deleted" => {
                parse_payload::<SessionDeleted>(&payload).map(Self::SessionDeleted)
            }
            "turn_started" => parse_payload::<TurnStarted>(&payload).map(Self::TurnStarted),
            "turn_completed" => parse_payload::<TurnCompleted>(&payload).map(Self::TurnCompleted),
            "turn_state" => parse_payload::<TurnStateChanged>(&payload).map(Self::TurnState),
            "user_message" => parse_payload::<UserMessage>(&payload).map(Self::UserMessage),
            "item_completed" => parse_payload::<ItemCompleted>(&payload).map(Self::ItemCompleted),
            "item_delta" => parse_payload::<ItemDelta>(&payload).map(Self::ItemDelta),
            "tool_call" => parse_payload::<ToolCallRecorded>(&payload).map(Self::ToolCall),
            "tool_call_update" => {
                parse_payload::<ToolCallUpdated>(&payload).map(Self::ToolCallUpdate)
            }
            "permission_requested" => {
                parse_payload::<PermissionRequested>(&payload).map(Self::PermissionRequested)
            }
            "permission_resolved" => {
                parse_payload::<PermissionResolved>(&payload).map(Self::PermissionResolved)
            }
            "changeset_recorded" => {
                parse_payload::<ChangeSetRecorded>(&payload).map(Self::ChangeSetRecorded)
            }
            "changeset_review" => {
                parse_payload::<ChangeSetReview>(&payload).map(Self::ChangeSetReview)
            }
            "review_note" => parse_payload::<ReviewNoteEvent>(&payload).map(Self::ReviewNote),
            "model_call_started" => {
                parse_payload::<ModelCallStarted>(&payload).map(Self::ModelCallStarted)
            }
            "model_call_finished" => {
                parse_payload::<ModelCallFinished>(&payload).map(Self::ModelCallFinished)
            }
            "context_breakdown" => {
                parse_payload::<ContextBreakdown>(&payload).map(Self::ContextBreakdown)
            }
            "model_changed" => parse_payload::<ModelChanged>(&payload).map(Self::ModelChanged),
            "compaction_started" => {
                parse_payload::<CompactionStarted>(&payload).map(Self::CompactionStarted)
            }
            "compaction" => parse_payload::<Compaction>(&payload).map(Self::Compaction),
            "todo_updated" => parse_payload::<TodoUpdated>(&payload).map(Self::TodoUpdated),
            "safety_verdict" => parse_payload::<SafetyVerdict>(&payload).map(Self::SafetyVerdict),
            "routing_decided" => {
                parse_payload::<RoutingDecided>(&payload).map(Self::RoutingDecided)
            }
            "browser_step" => parse_payload::<BrowserStep>(&payload).map(Self::BrowserStep),
            "mode_changed" => parse_payload::<ModeChanged>(&payload).map(Self::ModeChanged),
            "plan_proposed" => parse_payload::<PlanProposed>(&payload).map(Self::PlanProposed),
            "plan_executed" => parse_payload::<PlanExecuted>(&payload).map(Self::PlanExecuted),
            "spec_updated" => parse_payload::<SpecUpdated>(&payload).map(Self::SpecUpdated),
            "skill_activated" => {
                parse_payload::<SkillActivated>(&payload).map(Self::SkillActivated)
            }
            "hook_ran" => parse_payload::<HookRan>(&payload).map(Self::HookRan),
            "memory_updated" => parse_payload::<MemoryUpdated>(&payload).map(Self::MemoryUpdated),
            "checkpoint_created" => {
                parse_payload::<CheckpointCreated>(&payload).map(Self::CheckpointCreated)
            }
            "rewound" => parse_payload::<Rewound>(&payload).map(Self::Rewound),
            _ => None,
        };
        parsed.unwrap_or_else(|| {
            Self::Raw(RawEvent {
                type_name: type_name.to_string(),
                payload,
            })
        })
    }

    pub fn payload(&self) -> Result<Value> {
        Ok(match self {
            Self::SessionCreated(payload) => serde_json::to_value(payload)?,
            Self::SessionRenamed(payload) => serde_json::to_value(payload)?,
            Self::SessionDeleted(payload) => serde_json::to_value(payload)?,
            Self::TurnStarted(payload) => serde_json::to_value(payload)?,
            Self::TurnCompleted(payload) => serde_json::to_value(payload)?,
            Self::TurnState(payload) => serde_json::to_value(payload)?,
            Self::UserMessage(payload) => serde_json::to_value(payload)?,
            Self::ItemCompleted(payload) => serde_json::to_value(payload)?,
            Self::ItemDelta(payload) => serde_json::to_value(payload)?,
            Self::ToolCall(payload) => serde_json::to_value(payload)?,
            Self::ToolCallUpdate(payload) => serde_json::to_value(payload)?,
            Self::PermissionRequested(payload) => serde_json::to_value(payload)?,
            Self::PermissionResolved(payload) => serde_json::to_value(payload)?,
            Self::ChangeSetRecorded(payload) => serde_json::to_value(payload)?,
            Self::ChangeSetReview(payload) => serde_json::to_value(payload)?,
            Self::ReviewNote(payload) => serde_json::to_value(payload)?,
            Self::ModelCallStarted(payload) => serde_json::to_value(payload)?,
            Self::ModelCallFinished(payload) => serde_json::to_value(payload)?,
            Self::ContextBreakdown(payload) => serde_json::to_value(payload)?,
            Self::ModelChanged(payload) => serde_json::to_value(payload)?,
            Self::CompactionStarted(payload) => serde_json::to_value(payload)?,
            Self::Compaction(payload) => serde_json::to_value(payload)?,
            Self::TodoUpdated(payload) => serde_json::to_value(payload)?,
            Self::SafetyVerdict(payload) => serde_json::to_value(payload)?,
            Self::RoutingDecided(payload) => serde_json::to_value(payload)?,
            Self::BrowserStep(payload) => serde_json::to_value(payload)?,
            Self::ModeChanged(payload) => serde_json::to_value(payload)?,
            Self::PlanProposed(payload) => serde_json::to_value(payload)?,
            Self::PlanExecuted(payload) => serde_json::to_value(payload)?,
            Self::SpecUpdated(payload) => serde_json::to_value(payload)?,
            Self::SkillActivated(payload) => serde_json::to_value(payload)?,
            Self::HookRan(payload) => serde_json::to_value(payload)?,
            Self::MemoryUpdated(payload) => serde_json::to_value(payload)?,
            Self::CheckpointCreated(payload) => serde_json::to_value(payload)?,
            Self::Rewound(payload) => serde_json::to_value(payload)?,
            Self::Raw(raw) => raw.payload.clone(),
        })
    }

    pub fn turn_id(&self) -> Option<&TurnId> {
        match self {
            Self::TurnStarted(payload) => Some(&payload.turn_id),
            Self::TurnCompleted(payload) => Some(&payload.turn_id),
            Self::TurnState(payload) => Some(&payload.turn_id),
            Self::ChangeSetRecorded(payload) => payload.turn_id.as_ref(),
            Self::ModelCallFinished(payload) => Some(&payload.turn_id),
            Self::ContextBreakdown(payload) => Some(&payload.turn_id),
            Self::SafetyVerdict(payload) => Some(&payload.turn_id),
            Self::RoutingDecided(payload) => Some(&payload.turn_id),
            Self::CheckpointCreated(payload) => Some(&payload.turn_id),
            _ => None,
        }
    }

    pub fn item_id(&self) -> Option<&ItemId> {
        match self {
            Self::UserMessage(payload) => Some(&payload.item_id),
            Self::ItemCompleted(payload) => Some(&payload.item_id),
            Self::ItemDelta(payload) => Some(&payload.item_id),
            Self::ToolCall(payload) => Some(&payload.item_id),
            Self::Compaction(payload) => Some(&payload.item_id),
            _ => None,
        }
    }
}

fn parse_payload<T: DeserializeOwned>(payload: &Value) -> Option<T> {
    serde_json::from_value(payload.clone()).ok()
}

#[derive(Serialize)]
struct TaggedEventRef<'a> {
    #[serde(rename = "type")]
    type_name: &'a str,
    payload: Value,
}

impl Serialize for StoredEvent {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        TaggedEventRef {
            type_name: self.type_name(),
            payload: self.payload().map_err(serde::ser::Error::custom)?,
        }
        .serialize(serializer)
    }
}

#[derive(Deserialize)]
struct TaggedEventOwned {
    #[serde(rename = "type")]
    type_name: String,
    #[serde(default)]
    payload: Value,
}

impl<'de> Deserialize<'de> for StoredEvent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let tagged = TaggedEventOwned::deserialize(deserializer)?;
        Ok(Self::from_parts(&tagged.type_name, tagged.payload))
    }
}

/// One event line. The typed event is stored in `event` and flattened into the
/// top-level `type` and `payload` fields of the JSONL line.
#[derive(Debug, Clone, PartialEq)]
pub struct EventRecord {
    pub v: u8,
    pub seq: u64,
    pub session_id: SessionId,
    pub turn_id: Option<TurnId>,
    pub item_id: Option<ItemId>,
    pub event: StoredEvent,
    pub ts: i64,
}

impl EventRecord {
    pub fn new(session_id: impl Into<SessionId>, seq: u64, event: StoredEvent) -> Self {
        Self::at(session_id, seq, event, now_ms())
    }

    pub fn at(session_id: impl Into<SessionId>, seq: u64, event: StoredEvent, ts: i64) -> Self {
        let turn_id = event.turn_id().cloned();
        let item_id = event.item_id().cloned();
        Self {
            v: EVENT_SCHEMA_VERSION,
            seq,
            session_id: session_id.into(),
            turn_id,
            item_id,
            event,
            ts,
        }
    }

    /// Convenience constructor for coalesced streaming text.
    pub fn item_delta(
        session_id: impl Into<SessionId>,
        seq: u64,
        item_id: impl Into<ItemId>,
        text: impl Into<String>,
    ) -> Self {
        Self::new(
            session_id,
            seq,
            StoredEvent::ItemDelta(ItemDelta {
                item_id: item_id.into(),
                text: text.into(),
                kind: None,
            }),
        )
    }
}

#[derive(Serialize)]
struct EventLineRef<'a> {
    v: u8,
    seq: u64,
    session_id: &'a SessionId,
    #[serde(skip_serializing_if = "Option::is_none")]
    turn_id: Option<&'a TurnId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    item_id: Option<&'a ItemId>,
    #[serde(rename = "type")]
    event_type: &'a str,
    ts: i64,
    payload: Value,
}

impl Serialize for EventRecord {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let payload = self.event.payload().map_err(serde::ser::Error::custom)?;
        EventLineRef {
            v: self.v,
            seq: self.seq,
            session_id: &self.session_id,
            turn_id: self.turn_id.as_ref(),
            item_id: self.item_id.as_ref(),
            event_type: self.event.type_name(),
            ts: self.ts,
            payload,
        }
        .serialize(serializer)
    }
}

#[derive(Deserialize)]
struct EventLineOwned {
    v: u8,
    seq: u64,
    session_id: SessionId,
    #[serde(default)]
    turn_id: Option<TurnId>,
    #[serde(default)]
    item_id: Option<ItemId>,
    #[serde(rename = "type")]
    event_type: String,
    ts: i64,
    #[serde(default)]
    payload: Value,
}

impl<'de> Deserialize<'de> for EventRecord {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let line = EventLineOwned::deserialize(deserializer)?;
        Ok(Self {
            v: line.v,
            seq: line.seq,
            session_id: line.session_id,
            turn_id: line.turn_id,
            item_id: line.item_id,
            event: StoredEvent::from_parts(&line.event_type, line.payload),
            ts: line.ts,
        })
    }
}

#[derive(Serialize)]
struct SyncLineRef<'a> {
    v: u8,
    #[serde(rename = "type")]
    kind: &'static str,
    session_id: &'a SessionId,
    count: usize,
    last_seq: u64,
    ts: i64,
}

#[derive(Deserialize)]
struct SyncLineOwned {
    v: u8,
    #[serde(rename = "type")]
    kind: String,
    session_id: SessionId,
    count: usize,
    last_seq: u64,
    #[allow(dead_code)]
    ts: i64,
}

/// Appends one batch as a single write and syncs it to disk.
///
/// Events must share one session id, carry schema version 1 and have strictly
/// increasing sequence numbers.
pub fn append_batch(path: &Path, events: &[EventRecord]) -> Result<()> {
    if events.is_empty() {
        return Ok(());
    }
    let first = &events[0];
    for (index, event) in events.iter().enumerate() {
        if event.v != EVENT_SCHEMA_VERSION {
            return Err(StoreError::InvalidBatch(format!(
                "event {} has schema version {}, expected {EVENT_SCHEMA_VERSION}",
                event.seq, event.v
            )));
        }
        if event.session_id != first.session_id {
            return Err(StoreError::InvalidBatch(format!(
                "event {} belongs to session {}, expected {}",
                event.seq, event.session_id, first.session_id
            )));
        }
        if index > 0 && event.seq <= events[index - 1].seq {
            return Err(StoreError::InvalidBatch(format!(
                "sequence {} is not greater than {}",
                event.seq,
                events[index - 1].seq
            )));
        }
    }
    let last = &events[events.len() - 1];

    let mut buffer = Vec::with_capacity(events.len() * 256);
    for event in events {
        serde_json::to_writer(&mut buffer, event)?;
        buffer.push(b'\n');
    }
    let sync = SyncLineRef {
        v: EVENT_SCHEMA_VERSION,
        kind: SYNC_TYPE,
        session_id: &first.session_id,
        count: events.len(),
        last_seq: last.seq,
        ts: now_ms(),
    };
    serde_json::to_writer(&mut buffer, &sync)?;
    buffer.push(b'\n');

    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(&buffer)?;
    file.sync_data()?;
    Ok(())
}

/// Result of reading a log. Anything after the last valid sync line is
/// discarded; `warning` is set when a batch failed validation (a torn tail
/// after a crash is expected and does not warn).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct LogRead {
    pub events: Vec<EventRecord>,
    pub discarded_lines: usize,
    pub warning: Option<String>,
    /// Byte length of the valid prefix (end of the last accepted sync line).
    /// Anything after it must be truncated before appending; see [`repair_tail`].
    pub valid_len: u64,
}

/// Reads complete batches only, validating the sync count, `last_seq` and
/// strictly increasing sequence numbers across batches.
///
/// A session log must start at sequence 1 (its first batch is
/// `session_created`). Coalesced `item_delta` records keep the sequence number
/// of their last merged delta, so sequence numbers are strictly increasing but
/// not necessarily contiguous, inside a batch or across the batch boundary.
pub fn read_log(path: &Path) -> Result<LogRead> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(LogRead::default());
        }
        Err(error) => return Err(error.into()),
    };
    let ends_with_newline = bytes.last() == Some(&b'\n');
    let mut lines: Vec<&[u8]> = bytes.split(|byte| *byte == b'\n').collect();
    if ends_with_newline {
        lines.pop();
    }
    // Byte offset just after each line's terminating newline.
    let mut line_ends: Vec<u64> = Vec::with_capacity(lines.len());
    let mut offset = 0u64;
    for line in &lines {
        offset += line.len() as u64 + 1;
        line_ends.push(offset.min(bytes.len() as u64));
    }

    let mut read = LogRead::default();
    let mut pending: Vec<EventRecord> = Vec::new();
    let mut accepted_upto = 0usize;
    let mut last_good_seq: Option<u64> = None;
    let mut last_good_session: Option<SessionId> = None;

    for (index, raw) in lines.iter().enumerate() {
        let raw = trim_carriage_return(raw);
        if raw.is_empty() {
            continue;
        }
        let torn_tail = index + 1 == lines.len() && !ends_with_newline;
        let discard = |read: &mut LogRead| {
            read.discarded_lines = count_non_empty(&lines, accepted_upto);
        };

        let value: Value = match serde_json::from_slice(raw) {
            Ok(value) => value,
            Err(error) => {
                if !torn_tail {
                    read.warning = Some(format!("invalid JSON at line {}: {error}", index + 1));
                }
                discard(&mut read);
                return Ok(read);
            }
        };

        if value.get("type").and_then(Value::as_str) == Some(SYNC_TYPE) {
            let sync: SyncLineOwned = match serde_json::from_value(value) {
                Ok(sync) => sync,
                Err(error) => {
                    if !torn_tail {
                        read.warning =
                            Some(format!("invalid sync line at line {}: {error}", index + 1));
                    }
                    discard(&mut read);
                    return Ok(read);
                }
            };
            let reason = validate_batch(&sync, &pending, last_good_seq, last_good_session.as_ref());
            if let Some(reason) = reason {
                if !torn_tail {
                    read.warning = Some(format!(
                        "batch ending at line {} is invalid: {reason}",
                        index + 1
                    ));
                }
                discard(&mut read);
                return Ok(read);
            }
            read.events.append(&mut pending);
            accepted_upto = index + 1;
            read.valid_len = line_ends[index];
            last_good_seq = Some(sync.last_seq);
            last_good_session = Some(sync.session_id);
        } else {
            let record: EventRecord = match serde_json::from_value(value) {
                Ok(record) => record,
                Err(error) => {
                    if !torn_tail {
                        read.warning =
                            Some(format!("invalid event at line {}: {error}", index + 1));
                    }
                    discard(&mut read);
                    return Ok(read);
                }
            };
            let monotonic = pending
                .last()
                .is_none_or(|previous| record.seq > previous.seq);
            if record.v != EVENT_SCHEMA_VERSION || !monotonic {
                if !torn_tail {
                    read.warning = Some(format!(
                        "event at line {} breaks sequence monotonicity",
                        index + 1
                    ));
                }
                discard(&mut read);
                return Ok(read);
            }
            pending.push(record);
        }
    }

    // A tail without a sync line is a torn batch from a crash.
    read.discarded_lines = count_non_empty(&lines, accepted_upto);
    Ok(read)
}

/// Truncates everything after the last valid batch so new appends stay
/// readable, then returns what was read. Must run before the first append to an
/// existing log (the [`BatchWriter`] does this when it opens).
pub fn repair_tail(path: &Path) -> Result<LogRead> {
    let read = read_log(path)?;
    let len = match fs::metadata(path) {
        Ok(metadata) => metadata.len(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(read),
        Err(error) => return Err(error.into()),
    };
    if len > read.valid_len {
        let file = OpenOptions::new().write(true).open(path)?;
        file.set_len(read.valid_len)?;
        file.sync_all()?;
    }
    Ok(read)
}

fn validate_batch(
    sync: &SyncLineOwned,
    pending: &[EventRecord],
    last_good_seq: Option<u64>,
    last_good_session: Option<&SessionId>,
) -> Option<String> {
    if sync.v != EVENT_SCHEMA_VERSION || sync.kind != SYNC_TYPE {
        return Some("unexpected sync header".to_string());
    }
    if pending.is_empty() || sync.count == 0 {
        return Some("empty batch".to_string());
    }
    if sync.count != pending.len() {
        return Some(format!(
            "sync count {} does not match {} events",
            sync.count,
            pending.len()
        ));
    }
    if pending
        .iter()
        .any(|event| event.session_id != sync.session_id)
    {
        return Some("batch mixes session ids".to_string());
    }
    if last_good_session.is_some_and(|session| session != &sync.session_id) {
        return Some("log mixes session ids".to_string());
    }
    let Some(first) = pending.first() else {
        return Some("empty batch".to_string());
    };
    let last = pending.last().unwrap_or(first);
    if last.seq != sync.last_seq {
        return Some(format!(
            "sync last_seq {} does not match final seq {}",
            sync.last_seq, last.seq
        ));
    }
    // Coalesced `item_delta` records keep the seq of their last merged delta,
    // so a batch may legitimately start above `last_good_seq + 1` (real logs
    // have gaps such as 264 -> 267). Sequence numbers must still start at 1 and
    // strictly increase across batches.
    match last_good_seq {
        Some(previous) if first.seq <= previous => {
            return Some(format!(
                "batch starts at seq {}, expected greater than {previous}",
                first.seq
            ));
        }
        None if first.seq != 1 => {
            return Some(format!("batch starts at seq {}, expected 1", first.seq));
        }
        _ => {}
    }
    None
}

fn trim_carriage_return(line: &[u8]) -> &[u8] {
    match line.last() {
        Some(b'\r') => &line[..line.len() - 1],
        _ => line,
    }
}

fn count_non_empty(lines: &[&[u8]], from: usize) -> usize {
    lines
        .iter()
        .skip(from)
        .filter(|line| !trim_carriage_return(line).is_empty())
        .count()
}

/// Merges consecutive `item_delta` events of the same item. The merged record
/// keeps the last delta's `seq` and `ts` so cross-batch continuity holds.
pub fn coalesce_item_deltas(events: Vec<EventRecord>) -> Vec<EventRecord> {
    let mut coalesced: Vec<EventRecord> = Vec::with_capacity(events.len());
    for event in events {
        if let Some(previous) = coalesced.last_mut() {
            let merge = match (&mut previous.event, &event.event) {
                (StoredEvent::ItemDelta(previous), StoredEvent::ItemDelta(next))
                    if previous.item_id == next.item_id && previous.kind == next.kind =>
                {
                    Some(next.text.clone())
                }
                _ => None,
            };
            if let Some(text) = merge {
                if let StoredEvent::ItemDelta(previous) = &mut previous.event {
                    previous.text.push_str(&text);
                }
                previous.seq = event.seq;
                previous.ts = event.ts;
                continue;
            }
        }
        coalesced.push(event);
    }
    coalesced
}

type Ack = oneshot::Sender<Result<()>>;

enum Command {
    Push(Box<EventRecord>),
    Flush(Ack),
    Close(Ack),
}

/// Buffers events for one session log and writes them from a tokio task.
///
/// A batch is written at [`MAX_BATCH_EVENTS`] or [`FLUSH_INTERVAL`] after the
/// first pending event. Write errors are reported by [`BatchWriter::flush`]
/// and [`BatchWriter::close`]; a failed writer rejects further events.
pub struct BatchWriter {
    path: PathBuf,
    tx: mpsc::UnboundedSender<Command>,
    failure: Arc<Mutex<Option<String>>>,
    join: Option<tokio::task::JoinHandle<()>>,
}

impl BatchWriter {
    pub fn open(path: impl Into<PathBuf>) -> Result<Self> {
        Self::with_limits(path, MAX_BATCH_EVENTS, FLUSH_INTERVAL)
    }

    /// Opens a writer with explicit batching limits (used by tests and for
    /// tuning by the host).
    pub fn with_limits(
        path: impl Into<PathBuf>,
        max_events: usize,
        flush_interval: Duration,
    ) -> Result<Self> {
        if max_events == 0 {
            return Err(StoreError::InvalidBatch(
                "batch writer needs a batch size above zero".to_string(),
            ));
        }
        let handle = tokio::runtime::Handle::try_current().map_err(|_| {
            StoreError::Background("BatchWriter::open needs a tokio runtime".to_string())
        })?;
        let (tx, rx) = mpsc::unbounded_channel();
        let failure = Arc::new(Mutex::new(None));
        let path = path.into();
        repair_tail(&path)?;
        let task_path = path.clone();
        let task_failure = Arc::clone(&failure);
        let join = handle.spawn(run_writer(
            task_path,
            max_events,
            flush_interval,
            rx,
            task_failure,
        ));
        Ok(Self {
            path,
            tx,
            failure,
            join: Some(join),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Queues one event. Errors when a previous write failed or the writer is
    /// closed. Payload strings are redacted before they can reach the log
    /// (SEC-G3-005).
    pub fn push(&self, event: EventRecord) -> Result<()> {
        self.check_failure()?;
        let event = redact_record(event);
        self.tx
            .send(Command::Push(Box::new(event)))
            .map_err(|_| self.closed_error())
    }

    pub async fn flush(&self) -> Result<()> {
        self.check_failure()?;
        let (ack, received) = oneshot::channel();
        self.tx
            .send(Command::Flush(ack))
            .map_err(|_| self.closed_error())?;
        received.await.map_err(|_| self.closed_error())?
    }

    pub async fn close(mut self) -> Result<()> {
        let (ack, received) = oneshot::channel();
        if self.tx.send(Command::Close(ack)).is_err() {
            return Err(self.closed_error());
        }
        let result = received.await.map_err(|_| self.closed_error())?;
        if let Some(join) = self.join.take() {
            join.await
                .map_err(|error| StoreError::Join(error.to_string()))?;
        }
        result
    }

    fn check_failure(&self) -> Result<()> {
        match self.failure.lock() {
            Ok(failure) => match failure.as_ref() {
                Some(reason) => Err(StoreError::WriterFailed(reason.clone())),
                None => Ok(()),
            },
            Err(_) => Err(StoreError::WriterFailed(
                "writer state is poisoned".to_string(),
            )),
        }
    }

    fn closed_error(&self) -> StoreError {
        match self.failure.lock() {
            Ok(failure) => match failure.as_ref() {
                Some(reason) => StoreError::WriterFailed(reason.clone()),
                None => StoreError::WriterClosed,
            },
            Err(_) => StoreError::WriterClosed,
        }
    }
}

async fn run_writer(
    path: PathBuf,
    max_events: usize,
    flush_interval: Duration,
    mut rx: mpsc::UnboundedReceiver<Command>,
    failure: Arc<Mutex<Option<String>>>,
) {
    let mut pending: Vec<EventRecord> = Vec::with_capacity(max_events);
    let mut deadline: Option<Instant> = None;
    let mut expected_seq: Option<u64> = None;
    let mut session: Option<SessionId> = None;

    loop {
        let fallback_deadline = Instant::now() + flush_interval;
        tokio::select! {
            command = rx.recv() => {
                match command {
                    None => {
                        let _ = write_pending(&path, &mut pending).await;
                        return;
                    }
                    Some(Command::Push(event)) => {
                        if let Err(error) = validate_push(&event, expected_seq, session.as_ref()) {
                            set_failure(&failure, &error);
                            return;
                        }
                        expected_seq = Some(event.seq);
                        session.get_or_insert_with(|| event.session_id.clone());
                        if pending.is_empty() {
                            deadline = Some(Instant::now() + flush_interval);
                        }
                        pending.push(*event);
                        if pending.len() >= max_events {
                            deadline = None;
                            if let Err(error) = write_pending(&path, &mut pending).await {
                                set_failure(&failure, &error);
                                return;
                            }
                        }
                    }
                    Some(Command::Flush(ack)) => {
                        deadline = None;
                        match write_pending(&path, &mut pending).await {
                            Ok(()) => {
                                let _ = ack.send(Ok(()));
                            }
                            Err(error) => {
                                let message = error.to_string();
                                let _ = ack.send(Err(error));
                                set_failure_message(&failure, message);
                                return;
                            }
                        }
                    }
                    Some(Command::Close(ack)) => {
                        let result = write_pending(&path, &mut pending).await;
                        if let Err(error) = &result {
                            set_failure_message(&failure, error.to_string());
                        }
                        let _ = ack.send(result);
                        return;
                    }
                }
            }
            () = tokio::time::sleep_until(deadline.unwrap_or(fallback_deadline)), if deadline.is_some() => {
                deadline = None;
                if let Err(error) = write_pending(&path, &mut pending).await {
                    set_failure(&failure, &error);
                    return;
                }
            }
        }
    }
}

fn validate_push(
    event: &EventRecord,
    expected_seq: Option<u64>,
    session: Option<&SessionId>,
) -> Result<()> {
    if event.v != EVENT_SCHEMA_VERSION {
        return Err(StoreError::InvalidBatch(format!(
            "event has schema version {}, expected {EVENT_SCHEMA_VERSION}",
            event.v
        )));
    }
    if let Some(expected) = expected_seq
        && event.seq != expected.saturating_add(1)
    {
        return Err(StoreError::InvalidBatch(format!(
            "sequence {} does not follow {expected}",
            event.seq
        )));
    }
    if let Some(session) = session
        && event.session_id != *session
    {
        return Err(StoreError::InvalidBatch(format!(
            "event belongs to session {}, expected {session}",
            event.session_id
        )));
    }
    Ok(())
}

async fn write_pending(path: &Path, pending: &mut Vec<EventRecord>) -> Result<()> {
    if pending.is_empty() {
        return Ok(());
    }
    let events = coalesce_item_deltas(std::mem::take(pending));
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || append_batch(&path, &events))
        .await
        .map_err(|error| StoreError::Background(error.to_string()))?
}

fn set_failure(failure: &Arc<Mutex<Option<String>>>, error: &StoreError) {
    set_failure_message(failure, error.to_string());
}

fn set_failure_message(failure: &Arc<Mutex<Option<String>>>, message: String) {
    if let Ok(mut slot) = failure.lock() {
        *slot = Some(message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use windagent_types::{CallId, ModelId, ProviderId, TurnId};

    fn model_ref() -> ModelRef {
        ModelRef {
            provider_id: ProviderId::from("p"),
            model_id: ModelId::from("m"),
        }
    }

    fn created(session: &SessionId, seq: u64, ts: i64) -> EventRecord {
        EventRecord::at(
            session.clone(),
            seq,
            StoredEvent::SessionCreated(SessionCreated {
                workspace_id: WorkspaceId::from("w"),
                kind: SessionKind::Main,
                parent_session_id: None,
                title: "t".into(),
                model_ref: model_ref(),
            }),
            ts,
        )
    }

    #[test]
    fn event_line_round_trips_through_the_documented_shape() {
        let session = SessionId::from("s1");
        let record = created(&session, 1, 123);
        let line = serde_json::to_value(&record).unwrap();
        assert_eq!(line["v"], 1);
        assert_eq!(line["seq"], 1);
        assert_eq!(line["session_id"], "s1");
        assert_eq!(line["type"], "session_created");
        assert_eq!(line["ts"], 123);
        assert_eq!(line["payload"]["title"], "t");
        assert!(line.get("turn_id").is_none());

        let back: EventRecord = serde_json::from_value(line).unwrap();
        assert_eq!(back, record);
    }

    #[test]
    fn unknown_and_malformed_events_fall_back_to_raw() {
        let raw = StoredEvent::from_parts("future_event", serde_json::json!({"x": 1}));
        assert_eq!(raw.type_name(), "future_event");
        assert_eq!(raw.payload().unwrap(), serde_json::json!({"x": 1}));

        let malformed = StoredEvent::from_parts("turn_completed", serde_json::json!({"bogus": 1}));
        assert!(matches!(malformed, StoredEvent::Raw(_)));
    }

    #[test]
    fn context_breakdown_round_trips_and_reads_back() {
        let session = SessionId::from("s1");
        let breakdown = ContextBreakdown {
            call_id: CallId::new("call-1".to_string()),
            turn_id: TurnId::new("turn-1".to_string()),
            total_bytes: 42,
            total_tokens: 12,
            components: BTreeMap::from([(
                "system_core".to_string(),
                ContextMeasure {
                    bytes: 20,
                    tokens: 6,
                },
            )]),
            tool_arguments: BTreeMap::from([(
                "list_dir".to_string(),
                ToolMeasure {
                    count: 1,
                    bytes: 22,
                    tokens: 6,
                },
            )]),
            tool_results: BTreeMap::from([(
                "list_dir".to_string(),
                ToolMeasure {
                    count: 1,
                    bytes: 0,
                    tokens: 0,
                },
            )]),
            masked_results: 3,
        };
        let event = StoredEvent::ContextBreakdown(breakdown.clone());
        assert_eq!(event.type_name(), "context_breakdown");
        assert_eq!(event.turn_id().map(TurnId::as_str), Some("turn-1"));
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["type"], "context_breakdown");
        let back: StoredEvent = serde_json::from_value(value).unwrap();
        assert_eq!(back, event);
        let parsed = StoredEvent::from_parts(
            "context_breakdown",
            serde_json::to_value(&breakdown).unwrap(),
        );
        assert_eq!(parsed, event);

        let dir = tempdir().unwrap();
        let path = dir.path().join("s1.jsonl");
        let record = EventRecord::at(session.clone(), 2, event, 2);
        assert_eq!(record.turn_id.as_ref().map(TurnId::as_str), Some("turn-1"));
        append_batch(&path, &[created(&session, 1, 1), record.clone()]).unwrap();
        let read = read_log(&path).unwrap();
        assert_eq!(read.events, vec![created(&session, 1, 1), record]);

        // Log cũ không có event này vẫn đọc bình thường.
        let old = dir.path().join("old.jsonl");
        append_batch(&old, &[created(&session, 1, 1)]).unwrap();
        let read = read_log(&old).unwrap();
        assert_eq!(read.events.len(), 1);
        assert_eq!(read.events[0].event.type_name(), "session_created");
    }

    #[test]
    fn read_log_accepts_seq_gaps_after_coalesced_deltas() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("gap.jsonl");
        let session = SessionId::from("s1");
        let batch1 = vec![
            created(&session, 1, 1),
            EventRecord::at(
                session.clone(),
                2,
                StoredEvent::ItemDelta(ItemDelta {
                    item_id: "item".into(),
                    text: "a".to_string(),
                    kind: None,
                }),
                2,
            ),
        ];
        append_batch(&path, &batch1).unwrap();
        // Batch 2 starts above seq 2 + 1, as coalesced deltas leave a gap.
        let batch2 = vec![EventRecord::at(
            session.clone(),
            5,
            StoredEvent::ItemDelta(ItemDelta {
                item_id: "item".into(),
                text: "b".to_string(),
                kind: None,
            }),
            5,
        )];
        append_batch(&path, &batch2).unwrap();
        let read = read_log(&path).unwrap();
        assert!(read.warning.is_none(), "{:?}", read.warning);
        assert_eq!(read.events.len(), 3);
        assert_eq!(read.events.last().map(|record| record.seq), Some(5));

        // Duplicate/non-increasing seq across batches is still rejected.
        let dup = dir.path().join("dup.jsonl");
        append_batch(&dup, &batch1).unwrap();
        let repeat = vec![EventRecord::at(
            session.clone(),
            2,
            StoredEvent::ItemDelta(ItemDelta {
                item_id: "item".into(),
                text: "c".to_string(),
                kind: None,
            }),
            2,
        )];
        append_batch(&dup, &repeat).unwrap();
        let read = read_log(&dup).unwrap();
        assert!(read.warning.is_some());
        assert_eq!(read.events.len(), 2);
    }

    #[test]
    fn stored_event_serializes_as_type_and_payload() {
        let session = SessionId::from("s1");
        let record = created(&session, 1, 123);
        let value = serde_json::to_value(&record.event).unwrap();
        assert_eq!(value["type"], "session_created");
        assert_eq!(value["payload"]["title"], "t");
        let back: StoredEvent = serde_json::from_value(value).unwrap();
        assert_eq!(back, record.event);
    }

    #[tokio::test]
    async fn batch_writer_surfaces_write_errors_to_the_caller() {
        let dir = tempdir().unwrap();
        // Opening on a directory fails immediately (tail repair reads the path).
        let not_a_file = dir.path().join("not-a-file");
        fs::create_dir_all(&not_a_file).unwrap();
        assert!(BatchWriter::open(&not_a_file).is_err());

        // A failure after opening surfaces on flush: the parent becomes a file.
        let parent = dir.path().join("sub");
        let path = parent.join("s1.jsonl");
        let writer = BatchWriter::open(&path).unwrap();
        fs::write(&parent, b"blocker").unwrap();
        writer.push(created(&SessionId::from("s1"), 1, 1)).unwrap();
        let error = writer.flush().await.unwrap_err();
        assert!(matches!(error, StoreError::Io(_)));
        assert!(writer.push(created(&SessionId::from("s1"), 2, 1)).is_err());
    }

    #[tokio::test]
    async fn batch_writer_rejects_non_monotonic_sequence_numbers() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("s1.jsonl");
        let writer = BatchWriter::with_limits(&path, 64, Duration::from_secs(30)).unwrap();
        let session = SessionId::from("s1");
        writer.push(created(&session, 1, 1)).unwrap();
        writer.push(created(&session, 3, 1)).unwrap();
        let error = writer.flush().await.unwrap_err();
        assert!(matches!(error, StoreError::WriterFailed(_)));
    }
}
