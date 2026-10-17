//! Control-plane wire contract (WA03.P1).
//!
//! The desktop/host control plane speaks a single, versioned envelope over the
//! local IPC transport. This module owns the wire vocabulary only:
//!
//! * [`ControlRequest`] / [`ControlResponse`] — request/response framing with
//!   `request_id`, `protocol_version`, an optional `deadline_ms`, an explicit
//!   method allowlist and an idempotency key for every mutating method;
//! * [`ControlEvent`] — one durable event delivered by the snapshot/event tail;
//! * [`SnapshotWatermark`] — the sequence a snapshot was taken at, so a client
//!   can subscribe from exactly that point without losing or replaying a
//!   transition.
//!
//! The contract never contains a business service or a transport mechanism.
//! The transport (Windows named pipe) lives in `wind-platform`; the service and
//! client live in `wind-runtime::control`.

use crate::error::ContractError;
use crate::event::EventEnvelope;
use crate::version::IdempotencyKey;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use wind_kernel::{RequestId, RuntimeError, SessionId};

/// Control protocol version negotiated at connect time.
pub const CURRENT_CONTROL_PROTOCOL_VERSION: u32 = 2;
/// Oldest control protocol version this build still accepts (compatibility
/// window). Requests outside the window fail closed before dispatch.
pub const MIN_CONTROL_PROTOCOL_VERSION: u32 = 1;
/// Largest encoded control frame accepted on either direction (1 MiB).
pub const MAX_CONTROL_MESSAGE_BYTES: usize = 1_048_576;
/// Longest accepted request deadline (24h); `None` means "host default".
pub const MAX_CONTROL_DEADLINE_MS: u64 = 86_400_000;

/// Dispatchable control methods. This is the complete allowlist: a peer can
/// never reach the runtime through any method not enumerated here (no generic
/// shell bridge).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlMethod {
    Health,
    MissionSubmit,
    TaskCreate,
    TaskExecute,
    ExecutionGet,
    ExecutionCancel,
    ExecutionReconcile,
    TaskGet,
    TaskList,
    TaskStart,
    TaskPause,
    TaskResume,
    TaskComplete,
    TaskCancel,
    TaskSnapshot,
    TaskSubscribe,
    SettingsGet,
    /// Write one runtime-scoped setting. The host validates the key and answers
    /// with `applied` / `requires_restart`, so a caller can never present a
    /// dropped value as saved (wind_agent_v1.md section 36).
    SettingsSet,
    GrantsGet,
    /// Record an approval decision. `grants_get` could list a pending approval
    /// but nothing on the wire could resolve it, so every effectful tool call
    /// waited out its TTL with no way for the user to continue the turn.
    GrantsDecide,
    /// Durable model usage totals, optionally scoped to one session. Added for
    /// the desktop Router tab, which previously could only render usage as
    /// "not exposed" because the facade was unreachable across the pipe.
    UsageGet,
    /// Router telemetry dashboard: metrics, hourly series and traffic shares
    /// over a window (`desktop/05-router-dashboard`).
    RouterDashboardGet,
    /// Provider health from the shared provider-health store.
    RouterHealthGet,
    /// Durable logical model requests with filters, newest first.
    RouterRequestsList,
    /// One durable request with its attempt chain and previews.
    RouterRequestGet,
    CredentialPut,
    CredentialStatus,
    CredentialDelete,
    EmergencyStop,
    IntegrationStatus,
    IntegrationDispatch,
    IntegrationGet,
    IntegrationReconcile,
    /// Sub-agent delegation (WA04). `delegation_submit` opens a task plan for a
    /// session and starts draining it; the workers outlive the request, exactly
    /// as a `mission_submit` execution does.
    DelegationSubmit,
    /// Live delegation view: scheduler state plus the durable rows.
    DelegationGet,
    /// Request cancellation of a whole worker tree. Signals, never transitions.
    DelegationCancel,
    /// Desktop V1 agent surface (`desktop/01-agent-runtime`): list sessions.
    AgentSessionsList,
    /// Create a durable session for the desktop agent workspace.
    AgentSessionCreate,
    /// One durable session plus its turn/usage roll-up.
    AgentSessionGet,
    /// Soft-delete (archive) one session.
    AgentSessionDelete,
    /// Newest durable messages of one session, oldest-first.
    AgentMessagesList,
    /// Submit a user message as a durable turn and start the execution worker.
    AgentMessageSend,
    /// Signal the active turn of a session; the runner persists the outcome.
    AgentTurnCancel,
    /// Durable sub-agent task rows of one session, as a flat list.
    AgentSubagentsList,
    /// One sub-agent task with its messages, tools and logs.
    AgentSubagentGet,
    /// Todos do not exist as a durable concept; this answers explicitly.
    AgentTodosList,
    /// Durable tool operations of one session.
    AgentToolsList,
    /// Durable event log of one session, projected as log entries.
    AgentLogsList,
    /// Durable token/cost usage of one session, broken down by model/tool.
    AgentUsageGet,
    /// Durable events after a cursor, projected onto the desktop event contract.
    AgentEventsPoll,
    /// Global Asset Library (desktop/02-assets): search/list the library.
    AssetsList,
    /// One asset with its versions and pins.
    AssetsGet,
    /// Import a file into the library (copies it into asset storage).
    AssetsImport,
    /// Metadata-only update: name and/or tags. Never mutates bytes.
    AssetsUpdate,
    /// Remove a library entry. The file policy lives in the service.
    AssetsDelete,
    /// Who references the asset; empty until the film/project branches land.
    AssetsUsageGet,
    /// The immutable version history, newest first.
    AssetsVersionsList,
    /// Film Studio core (desktop/03-film-core): list every film project.
    FilmProjectsList,
    /// Create a film project and seed the default 14-stage pipeline.
    FilmProjectCreate,
    /// One film project with its derived summary.
    FilmProjectGet,
    /// The ordered, mutable pipeline of one film.
    FilmPipelineGet,
    /// Apply one Director pipeline operation and return the persisted list.
    FilmPipelineUpdate,
    /// One pipeline stage with its review state and artifact links.
    FilmStageGet,
    /// Story document (logline/synopsis/themes/beats).
    FilmStoryGet,
    /// Replace the story document.
    FilmStorySave,
    /// Script document (scenes and lines).
    FilmScriptGet,
    /// Replace the script document.
    FilmScriptSave,
    /// Storyboard panels, ordered.
    FilmStoryboardList,
    /// Characters of one film.
    FilmCharactersList,
    /// Scenes of one film (with derived shot counts).
    FilmScenesList,
    /// Shots of one film, optionally narrowed to one scene.
    FilmShotsList,
    /// Shooting surface: durable render queue, take log and engine status.
    FilmShootingGet,
    /// Enqueue and dispatch one shot render (desktop/11-film-unreal).
    FilmShootingRender,
    /// Edit surface: durable jobs and the measured DaVinci lane probe.
    FilmEditGet,
    /// Submit the film cut through the selected Resolve lane.
    FilmEditSubmit,
    /// Review state derived from persisted stage review columns.
    FilmReviewGet,
    /// Declared stage artifacts of one film, optionally one stage.
    FilmArtifactsList,
    /// Final-output catalog (desktop/04-projects): list every final output.
    ProjectsOutputsList,
    /// One final output and its metadata.
    ProjectsOutputGet,
    /// Open the output's containing directory.
    ProjectsOpenFolder,
    /// Copy, reveal, or request a transcode for one output.
    ProjectsExport,
    /// Start a recording through the capture integration plugin. The runtime
    /// routes this to `capture.start` through the production integration gate.
    RecordingStart,
    /// Pause the recording timeline.
    RecordingPause,
    /// Resume a paused recording.
    RecordingResume,
    /// Finalize the recording and return its full segment list.
    RecordingStop,
    /// Read the live recording status and its segment records.
    RecordingStatus,
    /// Merge finalized segments into an export artifact.
    RecordingExport,
    /// Attach recorded segment(s) to a stage of one film as artifacts.
    FilmArtifactAttach,
}

impl ControlMethod {
    pub const ALL: [ControlMethod; 88] = [
        ControlMethod::Health,
        ControlMethod::MissionSubmit,
        ControlMethod::TaskCreate,
        ControlMethod::TaskExecute,
        ControlMethod::ExecutionGet,
        ControlMethod::ExecutionCancel,
        ControlMethod::ExecutionReconcile,
        ControlMethod::TaskGet,
        ControlMethod::TaskList,
        ControlMethod::TaskStart,
        ControlMethod::TaskPause,
        ControlMethod::TaskResume,
        ControlMethod::TaskComplete,
        ControlMethod::TaskCancel,
        ControlMethod::TaskSnapshot,
        ControlMethod::TaskSubscribe,
        ControlMethod::SettingsGet,
        ControlMethod::SettingsSet,
        ControlMethod::GrantsGet,
        ControlMethod::GrantsDecide,
        ControlMethod::UsageGet,
        ControlMethod::RouterDashboardGet,
        ControlMethod::RouterHealthGet,
        ControlMethod::RouterRequestsList,
        ControlMethod::RouterRequestGet,
        ControlMethod::CredentialPut,
        ControlMethod::CredentialStatus,
        ControlMethod::CredentialDelete,
        ControlMethod::EmergencyStop,
        ControlMethod::IntegrationStatus,
        ControlMethod::IntegrationDispatch,
        ControlMethod::IntegrationGet,
        ControlMethod::IntegrationReconcile,
        ControlMethod::DelegationSubmit,
        ControlMethod::DelegationGet,
        ControlMethod::DelegationCancel,
        ControlMethod::AgentSessionsList,
        ControlMethod::AgentSessionCreate,
        ControlMethod::AgentSessionGet,
        ControlMethod::AgentSessionDelete,
        ControlMethod::AgentMessagesList,
        ControlMethod::AgentMessageSend,
        ControlMethod::AgentTurnCancel,
        ControlMethod::AgentSubagentsList,
        ControlMethod::AgentSubagentGet,
        ControlMethod::AgentTodosList,
        ControlMethod::AgentToolsList,
        ControlMethod::AgentLogsList,
        ControlMethod::AgentUsageGet,
        ControlMethod::AgentEventsPoll,
        ControlMethod::AssetsList,
        ControlMethod::AssetsGet,
        ControlMethod::AssetsImport,
        ControlMethod::AssetsUpdate,
        ControlMethod::AssetsDelete,
        ControlMethod::AssetsUsageGet,
        ControlMethod::AssetsVersionsList,
        ControlMethod::FilmProjectsList,
        ControlMethod::FilmProjectCreate,
        ControlMethod::FilmProjectGet,
        ControlMethod::FilmPipelineGet,
        ControlMethod::FilmPipelineUpdate,
        ControlMethod::FilmStageGet,
        ControlMethod::FilmStoryGet,
        ControlMethod::FilmStorySave,
        ControlMethod::FilmScriptGet,
        ControlMethod::FilmScriptSave,
        ControlMethod::FilmStoryboardList,
        ControlMethod::FilmCharactersList,
        ControlMethod::FilmScenesList,
        ControlMethod::FilmShotsList,
        ControlMethod::FilmShootingGet,
        ControlMethod::FilmShootingRender,
        ControlMethod::FilmEditGet,
        ControlMethod::FilmEditSubmit,
        ControlMethod::FilmReviewGet,
        ControlMethod::FilmArtifactsList,
        ControlMethod::ProjectsOutputsList,
        ControlMethod::ProjectsOutputGet,
        ControlMethod::ProjectsOpenFolder,
        ControlMethod::ProjectsExport,
        ControlMethod::RecordingStart,
        ControlMethod::RecordingPause,
        ControlMethod::RecordingResume,
        ControlMethod::RecordingStop,
        ControlMethod::RecordingStatus,
        ControlMethod::RecordingExport,
        ControlMethod::FilmArtifactAttach,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            ControlMethod::Health => "health",
            ControlMethod::MissionSubmit => "mission_submit",
            ControlMethod::TaskCreate => "task_create",
            ControlMethod::TaskExecute => "task_execute",
            ControlMethod::ExecutionGet => "execution_get",
            ControlMethod::ExecutionCancel => "execution_cancel",
            ControlMethod::ExecutionReconcile => "execution_reconcile",
            ControlMethod::TaskGet => "task_get",
            ControlMethod::TaskList => "task_list",
            ControlMethod::TaskStart => "task_start",
            ControlMethod::TaskPause => "task_pause",
            ControlMethod::TaskResume => "task_resume",
            ControlMethod::TaskComplete => "task_complete",
            ControlMethod::TaskCancel => "task_cancel",
            ControlMethod::TaskSnapshot => "task_snapshot",
            ControlMethod::TaskSubscribe => "task_subscribe",
            ControlMethod::SettingsGet => "settings_get",
            ControlMethod::SettingsSet => "settings_set",
            ControlMethod::GrantsGet => "grants_get",
            ControlMethod::GrantsDecide => "grants_decide",
            ControlMethod::UsageGet => "usage_get",
            ControlMethod::RouterDashboardGet => "router_dashboard_get",
            ControlMethod::RouterHealthGet => "router_health_get",
            ControlMethod::RouterRequestsList => "router_requests_list",
            ControlMethod::RouterRequestGet => "router_request_get",
            ControlMethod::CredentialPut => "credential_put",
            ControlMethod::CredentialStatus => "credential_status",
            ControlMethod::CredentialDelete => "credential_delete",
            ControlMethod::EmergencyStop => "emergency_stop",
            ControlMethod::IntegrationStatus => "integration_status",
            ControlMethod::IntegrationDispatch => "integration_dispatch",
            ControlMethod::IntegrationGet => "integration_get",
            ControlMethod::IntegrationReconcile => "integration_reconcile",
            ControlMethod::DelegationSubmit => "delegation_submit",
            ControlMethod::DelegationGet => "delegation_get",
            ControlMethod::DelegationCancel => "delegation_cancel",
            ControlMethod::AgentSessionsList => "agent_sessions_list",
            ControlMethod::AgentSessionCreate => "agent_session_create",
            ControlMethod::AgentSessionGet => "agent_session_get",
            ControlMethod::AgentSessionDelete => "agent_session_delete",
            ControlMethod::AgentMessagesList => "agent_messages_list",
            ControlMethod::AgentMessageSend => "agent_message_send",
            ControlMethod::AgentTurnCancel => "agent_turn_cancel",
            ControlMethod::AgentSubagentsList => "agent_subagents_list",
            ControlMethod::AgentSubagentGet => "agent_subagent_get",
            ControlMethod::AgentTodosList => "agent_todos_list",
            ControlMethod::AgentToolsList => "agent_tools_list",
            ControlMethod::AgentLogsList => "agent_logs_list",
            ControlMethod::AgentUsageGet => "agent_usage_get",
            ControlMethod::AgentEventsPoll => "agent_events_poll",
            ControlMethod::AssetsList => "assets_list",
            ControlMethod::AssetsGet => "assets_get",
            ControlMethod::AssetsImport => "assets_import",
            ControlMethod::AssetsUpdate => "assets_update",
            ControlMethod::AssetsDelete => "assets_delete",
            ControlMethod::AssetsUsageGet => "assets_usage_get",
            ControlMethod::AssetsVersionsList => "assets_versions_list",
            ControlMethod::FilmProjectsList => "film_projects_list",
            ControlMethod::FilmProjectCreate => "film_project_create",
            ControlMethod::FilmProjectGet => "film_project_get",
            ControlMethod::FilmPipelineGet => "film_pipeline_get",
            ControlMethod::FilmPipelineUpdate => "film_pipeline_update",
            ControlMethod::FilmStageGet => "film_stage_get",
            ControlMethod::FilmStoryGet => "film_story_get",
            ControlMethod::FilmStorySave => "film_story_save",
            ControlMethod::FilmScriptGet => "film_script_get",
            ControlMethod::FilmScriptSave => "film_script_save",
            ControlMethod::FilmStoryboardList => "film_storyboard_list",
            ControlMethod::FilmCharactersList => "film_characters_list",
            ControlMethod::FilmScenesList => "film_scenes_list",
            ControlMethod::FilmShotsList => "film_shots_list",
            ControlMethod::FilmShootingGet => "film_shooting_get",
            ControlMethod::FilmShootingRender => "film_shooting_render",
            ControlMethod::FilmEditGet => "film_edit_get",
            ControlMethod::FilmEditSubmit => "film_edit_submit",
            ControlMethod::FilmReviewGet => "film_review_get",
            ControlMethod::FilmArtifactsList => "film_artifacts_list",
            ControlMethod::ProjectsOutputsList => "projects_outputs_list",
            ControlMethod::ProjectsOutputGet => "projects_output_get",
            ControlMethod::ProjectsOpenFolder => "projects_open_folder",
            ControlMethod::ProjectsExport => "projects_export",
            ControlMethod::RecordingStart => "recording_start",
            ControlMethod::RecordingPause => "recording_pause",
            ControlMethod::RecordingResume => "recording_resume",
            ControlMethod::RecordingStop => "recording_stop",
            ControlMethod::RecordingStatus => "recording_status",
            ControlMethod::RecordingExport => "recording_export",
            ControlMethod::FilmArtifactAttach => "film_artifact_attach",
        }
    }

    /// Parse a method from the allowlist. Unknown methods return `None` and the
    /// caller rejects the frame before dispatch.
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(method: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|entry| entry.as_str() == method)
    }

    /// Whether the method may mutate durable state. Mutating methods require an
    /// `idempotency_key`, and the runtime refuses to replay them otherwise.
    /// `SettingsSet` is deliberately absent: the host validates and reports a
    /// runtime setting but writes nothing durable, so a key would gate a read.
    pub const fn is_mutating(self) -> bool {
        matches!(
            self,
            ControlMethod::MissionSubmit
                | ControlMethod::TaskCreate
                | ControlMethod::TaskExecute
                | ControlMethod::ExecutionCancel
                | ControlMethod::ExecutionReconcile
                | ControlMethod::TaskStart
                | ControlMethod::TaskPause
                | ControlMethod::TaskResume
                | ControlMethod::TaskComplete
                | ControlMethod::TaskCancel
                // A decision is a durable state transition with a CAS on the
                // approval request, so it is gated exactly like one: a replay
                // of the same key returns the recorded decision, and the same
                // key with a different verdict is a conflict rather than a
                // second, contradictory decision.
                | ControlMethod::GrantsDecide
                | ControlMethod::CredentialPut
                | ControlMethod::CredentialDelete
                | ControlMethod::EmergencyStop
                | ControlMethod::IntegrationDispatch
                | ControlMethod::IntegrationReconcile
                // `delegation_submit` writes a durable plan and starts workers
                // that outlive the request, so it needs the same key a
                // `mission_submit` does. `delegation_get` is a read and
                // `delegation_cancel` only signals an in-process token, so
                // neither is idempotency-gated here: cancel is not a durable
                // mutation (there is no `cancelled_at` column, ADR-012), and a
                // replayed cancel is by construction a repeat of the same
                // request to the same fixpoint.
                | ControlMethod::DelegationSubmit
                // Desktop V1 agent writes: create/archive a durable session,
                // submit a durable turn, or write a durable `turn.cancel`.
                | ControlMethod::AgentSessionCreate
                | ControlMethod::AgentMessageSend
                | ControlMethod::AgentTurnCancel
                | ControlMethod::AgentSessionDelete
                // The library mutates durable state: an import copies bytes and
                // writes rows; an update changes metadata; a delete removes the
                // entry. All three replay under an idempotency key. The four
                // reads are never gated.
                | ControlMethod::AssetsImport
                | ControlMethod::AssetsUpdate
                | ControlMethod::AssetsDelete
                // Film Studio writes durable rows: a project create seeds the
                // pipeline, a pipeline update rewrites stages/artifacts, a
                // document save replaces a whole story/script, and a shot
                // render enqueues a job and records a take. All five replay
                // under an idempotency key; the other 14 film methods read.
                | ControlMethod::FilmProjectCreate
                | ControlMethod::FilmPipelineUpdate
                | ControlMethod::FilmStorySave
                | ControlMethod::FilmScriptSave
                // Copy writes an output file beside the source. A retry must
                // replay the original receipt rather than make another copy.
                | ControlMethod::ProjectsExport
                // Recording control reaches the capture plugin through
                // `integration_dispatch`, and the script keeps those calls
                // replay-safe; `recording_status` is a read and needs no key.
                | ControlMethod::RecordingStart
                | ControlMethod::RecordingPause
                | ControlMethod::RecordingResume
                | ControlMethod::RecordingStop
                | ControlMethod::RecordingExport
                // Attaching artifacts writes `stage_artifacts` rows.
                | ControlMethod::FilmArtifactAttach
                // A render enqueues a durable job and writes a take + artifact;
                // an edit submit persists a job and may produce an output. A
                // replay under the same key must return the original outcome.
                | ControlMethod::FilmShootingRender
                | ControlMethod::FilmEditSubmit
        )
    }

    /// Required payload fields (mirrors the service's typed input).
    pub fn required_fields(self) -> &'static [&'static str] {
        match self {
            ControlMethod::Health
            | ControlMethod::TaskList
            | ControlMethod::SettingsGet
            | ControlMethod::GrantsGet
            | ControlMethod::UsageGet
            | ControlMethod::RouterDashboardGet
            | ControlMethod::RouterHealthGet
            | ControlMethod::RouterRequestsList
            | ControlMethod::EmergencyStop
            | ControlMethod::IntegrationStatus
            | ControlMethod::AgentSessionsList
            | ControlMethod::AgentSessionCreate
            | ControlMethod::AssetsList
            | ControlMethod::ProjectsOutputsList
            | ControlMethod::FilmProjectsList => &[],
            ControlMethod::AssetsGet
            | ControlMethod::AssetsUpdate
            | ControlMethod::AssetsDelete
            | ControlMethod::AssetsUsageGet
            | ControlMethod::AssetsVersionsList => &["asset_id"],
            ControlMethod::AssetsImport => &["source_path"],
            ControlMethod::RouterRequestGet => &["request_id"],
            ControlMethod::CredentialPut => &["provider", "secret"],
            // `approved` is a JSON boolean, not a string: `validate` only
            // enforces presence here, and the handler's typed read is what
            // refuses `"true"`. Both fail closed.
            ControlMethod::GrantsDecide => &["approval_id", "approved"],
            ControlMethod::CredentialStatus | ControlMethod::CredentialDelete => &["provider"],
            ControlMethod::SettingsSet => &["key", "value"],
            ControlMethod::MissionSubmit => &["goal"],
            ControlMethod::TaskCreate => &["mode"],
            ControlMethod::TaskExecute => &["task_id", "goal"],
            ControlMethod::ExecutionGet => &["operation_id"],
            ControlMethod::ExecutionCancel
            | ControlMethod::ExecutionReconcile
            | ControlMethod::IntegrationGet
            | ControlMethod::IntegrationReconcile => &["operation_id"],
            ControlMethod::IntegrationDispatch => &["tool", "arguments"],
            // `task_id` on the wire is the canonical `SessionId` for a
            // delegation too: a plan belongs to a session, not to a client.
            ControlMethod::DelegationSubmit
            | ControlMethod::DelegationGet
            | ControlMethod::DelegationCancel => &["task_id"],
            ControlMethod::TaskGet
            | ControlMethod::TaskStart
            | ControlMethod::TaskPause
            | ControlMethod::TaskResume
            | ControlMethod::TaskComplete
            | ControlMethod::TaskCancel
            | ControlMethod::TaskSnapshot
            // Desktop V1 agent surface: `task_id` is the canonical session id,
            // exactly as it is for the lifecycle and delegation methods.
            | ControlMethod::AgentSessionGet
            | ControlMethod::AgentSessionDelete
            | ControlMethod::AgentMessagesList
            | ControlMethod::AgentTurnCancel
            | ControlMethod::AgentSubagentsList
            | ControlMethod::AgentSubagentGet
            | ControlMethod::AgentTodosList
            | ControlMethod::AgentToolsList
            | ControlMethod::AgentLogsList
            | ControlMethod::AgentUsageGet
            | ControlMethod::AgentEventsPoll => &["task_id"],
            // A durable turn carries its text; blank text is refused by the
            // handler, which also refuses the attachment path this runtime
            // cannot persist.
            ControlMethod::AgentMessageSend => &["task_id", "text"],
            ControlMethod::TaskSubscribe => &["task_id", "after_sequence"],
            ControlMethod::FilmProjectCreate => &["title"],
            ControlMethod::FilmPipelineUpdate => &["film_id", "operation"],
            ControlMethod::FilmStorySave | ControlMethod::FilmScriptSave => &["film_id", "doc"],
            ControlMethod::FilmStageGet => &["film_id", "stage_id"],
            ControlMethod::FilmShootingRender => &["film_id", "shot_id"],
            ControlMethod::FilmEditSubmit => &["film_id"],
            ControlMethod::FilmProjectGet
            | ControlMethod::FilmPipelineGet
            | ControlMethod::FilmStoryGet
            | ControlMethod::FilmScriptGet
            | ControlMethod::FilmStoryboardList
            | ControlMethod::FilmCharactersList
            | ControlMethod::FilmScenesList
            | ControlMethod::FilmShotsList
            | ControlMethod::FilmShootingGet
            | ControlMethod::FilmEditGet
            | ControlMethod::FilmReviewGet
            | ControlMethod::FilmArtifactsList => &["film_id"],
            ControlMethod::ProjectsOutputGet | ControlMethod::ProjectsOpenFolder => {
                &["output_id"]
            }
            ControlMethod::ProjectsExport => &["output_id", "target"],
            // The capture plugin owns the recording state; the id is the same
            // one every capture.* tool keys on, so it is required on every
            // recording method.
            ControlMethod::RecordingStart
            | ControlMethod::RecordingPause
            | ControlMethod::RecordingResume
            | ControlMethod::RecordingStop
            | ControlMethod::RecordingStatus => &["recording_id"],
            ControlMethod::RecordingExport => &["recording_id", "export_id"],
            ControlMethod::FilmArtifactAttach => &["film_id", "stage_id", "artifacts"],
        }
    }

    pub fn optional_fields(self) -> &'static [&'static str] {
        match self {
            ControlMethod::MissionSubmit => &["workspace_root", "verify"],
            ControlMethod::TaskCreate => &["workspace_root"],
            ControlMethod::TaskExecute => &["verify"],
            ControlMethod::ExecutionCancel => &["reason"],
            ControlMethod::TaskList => &["include_archived"],
            ControlMethod::TaskSubscribe => &["max_events", "retention"],
            ControlMethod::GrantsGet => &["task_id"],
            ControlMethod::GrantsDecide => &["reason"],
            // `task_id` on the wire is the canonical `SessionId` (see
            // `contract.rs:62`), so this reuses the validation at :343 rather
            // than inventing a second spelling for the same id.
            ControlMethod::UsageGet => &["task_id"],
            ControlMethod::RouterDashboardGet => &["window_hours"],
            ControlMethod::RouterRequestsList => {
                &["provider_id", "model", "result", "session_id", "limit"]
            }
            ControlMethod::EmergencyStop => &["reason"],
            ControlMethod::IntegrationStatus => &["integration_id"],
            ControlMethod::IntegrationDispatch => &[
                "version",
                "operation_id",
                "attempt_id",
                "generation",
                "holder",
                "integration_id",
            ],
            ControlMethod::IntegrationReconcile => &["reason"],
            ControlMethod::DelegationSubmit => &["tasks", "workspace_root", "max_workers"],
            // `durable` forces the SQLite read over the live view, so a client
            // can compare what the scheduler believes with what survived.
            ControlMethod::DelegationGet => &["durable"],
            ControlMethod::DelegationCancel => &["root_task_id"],
            ControlMethod::AgentSessionCreate => &["title", "model", "workspace_root"],
            ControlMethod::AgentMessagesList => &["before", "limit"],
            ControlMethod::AgentMessageSend => &["attachments"],
            ControlMethod::AgentTurnCancel => &["turn_id", "reason"],
            ControlMethod::AgentSubagentGet => &["subagent_id"],
            ControlMethod::AgentLogsList => &["after_seq", "limit"],
            ControlMethod::AgentEventsPoll => &["after_seq"],
            // Library filters. `type` is the wire spelling of the asset type,
            // matching the TS `AssetsQuery`; `tags` is an array of strings.
            ControlMethod::AssetsList => &["search", "type", "tags", "sort"],
            ControlMethod::AssetsImport => &["type", "tags"],
            ControlMethod::AssetsUpdate => &["name", "tags"],
            // The operation carries its target state; only project metadata
            // and the list filters are optional.
            ControlMethod::FilmProjectCreate => &["episode", "duration_target_sec", "description"],
            ControlMethod::FilmShotsList => &["scene_id"],
            ControlMethod::FilmArtifactsList => &["stage_id"],
            // The capture target and profile default in the adapter
            // (`adapter.rs:153-190`); the runtime only forwards what is given.
            // `approval_id` is the operator's approval token for screen capture,
            // which the broker treats as a High-risk capability.
            ControlMethod::RecordingStart => &[
                "target_id",
                "target_kind",
                "title",
                "profile",
                "approval_id",
            ],
            // Absent `segment_ids` means "every decodable segment of the
            // recording", decided by the plugin against its own manifest.
            ControlMethod::RecordingExport => &["segment_ids"],
            _ => &[],
        }
    }
}

/// One request on the control plane.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlRequest {
    pub request_id: RequestId,
    pub protocol_version: u32,
    #[serde(default)]
    pub deadline_ms: Option<u64>,
    #[serde(default)]
    pub idempotency_key: Option<IdempotencyKey>,
    pub method: ControlMethod,
    #[serde(default)]
    pub payload: Map<String, Value>,
}

impl ControlRequest {
    pub fn from_json_str(raw: &str) -> Result<Self, ContractError> {
        let request: ControlRequest = serde_json::from_str(raw)?;
        request.validate()?;
        Ok(request)
    }

    pub fn to_json_string(&self) -> Result<String, ContractError> {
        Ok(serde_json::to_string(self)?)
    }

    pub fn validate(&self) -> Result<(), ContractError> {
        if !(MIN_CONTROL_PROTOCOL_VERSION..=CURRENT_CONTROL_PROTOCOL_VERSION)
            .contains(&self.protocol_version)
        {
            return Err(ContractError::UnsupportedProtocolVersion {
                found: self.protocol_version,
                supported: CURRENT_CONTROL_PROTOCOL_VERSION,
            });
        }
        if let Some(deadline) = self.deadline_ms {
            if deadline == 0 || deadline > MAX_CONTROL_DEADLINE_MS {
                return Err(ContractError::field(
                    "deadline_ms",
                    format!("must be 1..={MAX_CONTROL_DEADLINE_MS}"),
                ));
            }
        }
        if self.method.is_mutating() && self.idempotency_key.is_none() {
            return Err(ContractError::payload(
                self.method.as_str(),
                "mutating control methods require an idempotency_key",
            ));
        }
        for field in self.method.required_fields() {
            if !self.payload.contains_key(*field) {
                return Err(ContractError::payload(
                    self.method.as_str(),
                    format!("missing required field {field}"),
                ));
            }
        }
        let allowed = self
            .method
            .required_fields()
            .iter()
            .chain(self.method.optional_fields().iter())
            .copied()
            .collect::<Vec<_>>();
        for key in self.payload.keys() {
            if !allowed.contains(&key.as_str()) {
                return Err(ContractError::payload(
                    self.method.as_str(),
                    format!("unknown payload field {key}"),
                ));
            }
        }
        // `goal` is a typed, non-empty string whenever it is present: an empty
        // goal can never trigger a coding turn.
        if let Some(goal) = self.payload.get("goal") {
            match goal.as_str() {
                Some(text) if !text.trim().is_empty() => {}
                _ => {
                    return Err(ContractError::payload(
                        self.method.as_str(),
                        "goal must be a non-empty string",
                    ))
                }
            }
        }
        // `verify` is an optional typed verification plan:
        // `{ "command": "cmd", "args": ["/C", "check.cmd"] }`.
        if let Some(verify) = self.payload.get("verify") {
            let object = verify.as_object().ok_or_else(|| {
                ContractError::payload(self.method.as_str(), "verify must be an object")
            })?;
            let command = object.get("command").and_then(|value| value.as_str());
            if command.map(str::trim).unwrap_or("").is_empty() {
                return Err(ContractError::payload(
                    self.method.as_str(),
                    "verify.command must be a non-empty string",
                ));
            }
            if let Some(args) = object.get("args") {
                let valid = args
                    .as_array()
                    .map(|values| values.iter().all(|value| value.is_string()))
                    .unwrap_or(false);
                if !valid {
                    return Err(ContractError::payload(
                        self.method.as_str(),
                        "verify.args must be an array of strings",
                    ));
                }
            }
            for key in object.keys() {
                if key != "command" && key != "args" {
                    return Err(ContractError::payload(
                        self.method.as_str(),
                        format!("unknown verify field {key}"),
                    ));
                }
            }
        }
        // `task_id` and `after_sequence` are canonical when present.
        if let Some(task) = self.payload.get("task_id") {
            validate_session_id(task)?;
        }
        if let Some(after) = self.payload.get("after_sequence") {
            if after.as_u64().is_none() {
                return Err(ContractError::payload(
                    self.method.as_str(),
                    "after_sequence must be an unsigned integer",
                ));
            }
        }
        Ok(())
    }

    pub fn task_id(&self) -> Option<Result<SessionId, ContractError>> {
        self.payload
            .get("task_id")
            .map(validate_session_id)
            .or_else(|| {
                if self.method.required_fields().contains(&"task_id") {
                    Some(Err(ContractError::payload(
                        self.method.as_str(),
                        "missing required field task_id",
                    )))
                } else {
                    None
                }
            })
    }
}

fn validate_session_id(value: &Value) -> Result<SessionId, ContractError> {
    match value.as_str() {
        Some(raw) => SessionId::new(raw).map_err(|error| {
            ContractError::field("task_id", format!("invalid session id: {error}"))
        }),
        None => Err(ContractError::field("task_id", "expected a string")),
    }
}

/// One response on the control plane. `ok` and the result/error pair are
/// mutually exclusive.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlResponse {
    pub request_id: RequestId,
    pub protocol_version: u32,
    pub ok: bool,
    #[serde(default)]
    pub result: Option<Value>,
    #[serde(default)]
    pub error: Option<RuntimeError>,
}

impl ControlResponse {
    pub fn success(request_id: RequestId, result: Value) -> Self {
        Self {
            request_id,
            protocol_version: CURRENT_CONTROL_PROTOCOL_VERSION,
            ok: true,
            result: Some(result),
            error: None,
        }
    }

    pub fn failure(request_id: RequestId, error: RuntimeError) -> Self {
        Self {
            request_id,
            protocol_version: CURRENT_CONTROL_PROTOCOL_VERSION,
            ok: false,
            result: None,
            error: Some(error),
        }
    }

    pub fn from_json_str(raw: &str) -> Result<Self, ContractError> {
        let response: ControlResponse = serde_json::from_str(raw)?;
        response.validate()?;
        Ok(response)
    }

    pub fn to_json_string(&self) -> Result<String, ContractError> {
        Ok(serde_json::to_string(self)?)
    }

    pub fn validate(&self) -> Result<(), ContractError> {
        if !(MIN_CONTROL_PROTOCOL_VERSION..=CURRENT_CONTROL_PROTOCOL_VERSION)
            .contains(&self.protocol_version)
        {
            return Err(ContractError::UnsupportedProtocolVersion {
                found: self.protocol_version,
                supported: CURRENT_CONTROL_PROTOCOL_VERSION,
            });
        }
        match (self.ok, &self.result, &self.error) {
            (true, Some(_), None) => Ok(()),
            (false, None, Some(_)) => Ok(()),
            _ => Err(ContractError::field(
                "ok",
                "ok responses carry only a result; failures carry only an error",
            )),
        }
    }

    /// Extract the error or a contract violation when a failure response is
    /// malformed.
    pub fn into_result(self) -> Result<Value, RuntimeError> {
        match (self.ok, self.result, self.error) {
            (true, Some(result), _) => Ok(result),
            (false, _, Some(error)) => Err(error),
            (_, result, _) => Err(RuntimeError::new(
                wind_kernel::ErrorCode::ProtocolError,
                format!(
                    "malformed control response (ok={}, has_result={})",
                    self.ok,
                    result.is_some()
                ),
                self.request_id.as_str(),
            )),
        }
    }
}

/// The sequence at which a snapshot was taken. A client subscribes from
/// `sequence`, so the first tail event has `sequence + 1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotWatermark {
    pub task_id: SessionId,
    pub sequence: u64,
    /// Host generation; a restart changes it and forces a resnapshot.
    pub generation: u64,
}

/// One durable event in the control event tail.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlEvent {
    pub task_id: SessionId,
    pub sequence: u64,
    pub event: EventEnvelope,
}

/// Bounded snapshot + tail batch. `cursor_expired` means the client fell
/// behind the retention window and must resnapshot instead of assuming it
/// replayed every transition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventTail {
    pub watermark: SnapshotWatermark,
    pub events: Vec<ControlEvent>,
    pub has_more: bool,
    pub cursor_expired: bool,
}

#[cfg(test)]
mod tests;
