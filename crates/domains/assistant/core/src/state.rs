//! What every part of the assistant shares: its settings, what it is doing and
//! how it tells the interface.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use serde_json::{Value, json};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use windagent_assistant_api::{
    AssistantCaptureMode, AssistantMode, AssistantPlannerState, AssistantSetConfigParams,
    AssistantSetConfigResult, AssistantState, AssistantStatusResult, AssistantTask,
    AssistantTaskStatus, AssistantUpdate, DEFAULT_ASSISTANT_MODEL, DEFAULT_ASSISTANT_STT_MODEL,
    DEFAULT_ASSISTANT_VOICE,
};
use windagent_desktop_api::DesktopControl;
use windagent_events::Events;
use windagent_gateway_api::ModelService;
use windagent_log::HostLog;
use windagent_types::{ProviderId, SafeU64, SessionId, WorkspaceId};

use crate::{AssistantHost, tasks};

/// What the assistant works with.
pub struct Deps {
    pub events: Events,
    pub log: Arc<HostLog>,
    /// Cancelled when the app closes.
    pub shutdown: CancellationToken,
    pub models: Arc<dyn ModelService>,
    pub desktop: Arc<dyn DesktopControl>,
    pub host: Arc<dyn AssistantHost>,
}

#[derive(Debug, Clone, Default)]
struct ActiveContext {
    workspace_id: Option<WorkspaceId>,
    session_id: Option<SessionId>,
}

#[derive(Debug, Clone)]
pub(crate) struct SnapshotState {
    pub state: AssistantState,
    pub model_id: String,
    pub voice_name: String,
    pub capture: CaptureConfig,
    pub error: Option<String>,
}

impl Default for SnapshotState {
    fn default() -> Self {
        Self {
            state: AssistantState::Idle,
            model_id: DEFAULT_ASSISTANT_MODEL.to_string(),
            voice_name: DEFAULT_ASSISTANT_VOICE.to_string(),
            capture: CaptureConfig::default(),
            error: None,
        }
    }
}

/// What the person set for desktop tasks.
#[derive(Debug, Clone)]
pub(crate) struct PlannerConfig {
    /// `None` / `"auto"` uses host default model or gateway auto routing.
    pub planner_model: Option<String>,
    /// `"local"` or `backend:model` (gemini / openrouter / ollama).
    pub decision_model: String,
    pub stt_model: Option<String>,
    /// Confirmation prompts for risky desktop actions.
    pub confirmations: bool,
}

impl Default for PlannerConfig {
    fn default() -> Self {
        Self {
            planner_model: None,
            decision_model: "local".to_string(),
            stt_model: None,
            confirmations: true,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct PlannerStatus {
    pub state: AssistantPlannerState,
    pub detail: Option<String>,
}

/// What the person shares of the screen.
#[derive(Debug, Clone)]
pub(crate) struct CaptureConfig {
    pub mode: AssistantCaptureMode,
    pub target_id: Option<String>,
    pub target_title: Option<String>,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            mode: AssistantCaptureMode::Off,
            target_id: None,
            target_title: None,
        }
    }
}

/// The state behind an [`Assistant`](crate::Assistant).
pub struct Shared {
    pub(crate) deps: Deps,
    pub(crate) snapshot: RwLock<SnapshotState>,
    context: RwLock<ActiveContext>,
    mode: RwLock<AssistantMode>,
    pub(crate) planner_status: RwLock<PlannerStatus>,
    config: RwLock<PlannerConfig>,
    tasks: Mutex<tasks::TaskStore>,
    pub(crate) pending_confirms: Mutex<HashMap<String, oneshot::Sender<bool>>>,
    confirm_seq: AtomicU64,
    pub(crate) stop_reason: Mutex<Option<String>>,
}

impl Shared {
    pub(crate) fn new(deps: Deps) -> Self {
        Self {
            deps,
            snapshot: RwLock::new(SnapshotState::default()),
            context: RwLock::new(ActiveContext::default()),
            mode: RwLock::new(AssistantMode::DryRun),
            planner_status: RwLock::new(PlannerStatus {
                state: AssistantPlannerState::Idle,
                detail: None,
            }),
            config: RwLock::new(PlannerConfig::default()),
            tasks: Mutex::new(tasks::TaskStore::new()),
            pending_confirms: Mutex::new(HashMap::new()),
            confirm_seq: AtomicU64::new(0),
            stop_reason: Mutex::new(None),
        }
    }

    pub fn status(&self) -> AssistantStatusResult {
        let snap = self.read_snapshot();
        let has_gemini_key = self.deps.models.has_key(&ProviderId::from("gemini"));
        let config = self.config_snapshot();
        let planner = self
            .planner_status
            .read()
            .map(|status| status.clone())
            .unwrap_or(PlannerStatus {
                state: AssistantPlannerState::Idle,
                detail: None,
            });
        let stt_model = config
            .stt_model
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(DEFAULT_ASSISTANT_STT_MODEL)
            .to_string();
        AssistantStatusResult {
            state: snap.state,
            model_id: snap.model_id,
            voice_name: snap.voice_name,
            capture_mode: snap.capture.mode,
            capture_target_id: snap.capture.target_id,
            capture_target_title: snap.capture.target_title,
            has_gemini_key,
            mode: self.current_mode(),
            planner_state: planner.state,
            planner_detail: planner.detail,
            planner_model: config
                .planner_model
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or("auto")
                .to_string(),
            decision_model: config.decision_model,
            stt_model: Some(stt_model),
            tasks: self.tasks_snapshot(),
            error: snap.error,
        }
    }

    #[must_use]
    pub fn current_mode(&self) -> AssistantMode {
        self.mode
            .read()
            .map(|mode| *mode)
            .unwrap_or(AssistantMode::DryRun)
    }

    #[must_use]
    pub(crate) fn config_snapshot(&self) -> PlannerConfig {
        self.config
            .read()
            .map(|config| config.clone())
            .unwrap_or_default()
    }

    #[must_use]
    pub(crate) fn tasks_snapshot(&self) -> Vec<AssistantTask> {
        self.tasks
            .lock()
            .map(|store| store.tasks())
            .unwrap_or_default()
    }

    #[must_use]
    pub(crate) fn tasks_summary(&self) -> String {
        self.tasks
            .lock()
            .map(|store| store.summary())
            .unwrap_or_default()
    }

    #[must_use]
    pub(crate) fn notes_snapshot(&self) -> Vec<String> {
        self.tasks
            .lock()
            .map(|store| store.notes().to_vec())
            .unwrap_or_default()
    }

    pub(crate) fn add_note(&self, text: String) {
        if let Ok(mut store) = self.tasks.lock() {
            store.add_note(text);
        }
    }

    pub(crate) fn task_add(&self, title: String, activate: bool) -> AssistantTask {
        if let Ok(mut store) = self.tasks.lock() {
            store.add(title, activate)
        } else {
            AssistantTask {
                id: SafeU64::saturating(0),
                title,
                status: AssistantTaskStatus::Queued,
                outcome: None,
            }
        }
    }

    pub(crate) fn task_activate(&self, id: u64) -> Option<AssistantTask> {
        self.tasks.lock().ok()?.activate(id)
    }

    pub(crate) fn task_finish(
        &self,
        id: u64,
        status: AssistantTaskStatus,
        outcome: Option<String>,
    ) -> Option<AssistantTask> {
        self.tasks.lock().ok()?.finish(id, status, outcome)
    }

    pub(crate) fn next_confirm_id(&self) -> String {
        let seq = self.confirm_seq.fetch_add(1, Ordering::SeqCst) + 1;
        format!("confirm-{seq}")
    }

    pub(crate) fn take_stop_reason(&self) -> Option<String> {
        self.stop_reason
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
    }

    /// Answers a pending confirmation request. Returns false when the id is
    /// unknown (already answered, timed out or cancelled).
    pub fn confirm_reply(&self, confirm_id: &str, approved: bool) -> bool {
        let sender = self
            .pending_confirms
            .lock()
            .ok()
            .and_then(|mut pending| pending.remove(confirm_id));
        match sender {
            Some(tx) => {
                let _ = tx.send(approved);
                true
            }
            None => false,
        }
    }

    pub(crate) async fn set_planner_status(
        &self,
        new_state: AssistantPlannerState,
        detail: Option<String>,
    ) {
        if let Ok(mut status) = self.planner_status.write() {
            status.state = new_state;
            status.detail = detail.clone();
        }
        self.emit(AssistantUpdate::PlannerState {
            state: new_state,
            detail,
        })
        .await;
    }

    pub async fn set_mode(&self, mode: AssistantMode) -> AssistantMode {
        if let Ok(mut slot) = self.mode.write() {
            *slot = mode;
        }
        self.emit(AssistantUpdate::ModeChanged { mode }).await;
        mode
    }

    /// Updates planner settings and returns the effective values.
    pub fn set_config(&self, params: AssistantSetConfigParams) -> AssistantSetConfigResult {
        if let Ok(mut config) = self.config.write() {
            if let Some(planner_model) = params.planner_model {
                let trimmed = planner_model.trim().to_string();
                config.planner_model = (!trimmed.is_empty()).then_some(trimmed);
            }
            if let Some(decision_model) = params.decision_model {
                let trimmed = decision_model.trim().to_lowercase();
                if !trimmed.is_empty() {
                    config.decision_model = trimmed;
                }
            }
            if let Some(stt_model) = params.stt_model {
                let trimmed = stt_model.trim().to_string();
                config.stt_model = (!trimmed.is_empty()).then_some(trimmed);
            }
        }
        let config = self.config_snapshot();
        AssistantSetConfigResult {
            planner_model: config.planner_model.unwrap_or_else(|| "auto".to_string()),
            decision_model: config.decision_model,
            stt_model: Some(
                config
                    .stt_model
                    .unwrap_or_else(|| DEFAULT_ASSISTANT_STT_MODEL.to_string()),
            ),
        }
    }

    pub fn set_context(&self, workspace_id: Option<WorkspaceId>, session_id: Option<SessionId>) {
        if let Ok(mut ctx) = self.context.write() {
            if workspace_id.is_some() {
                ctx.workspace_id = workspace_id;
            }
            if session_id.is_some() {
                ctx.session_id = session_id;
            }
        }
    }

    pub(crate) fn settle(&self, state: AssistantState, error: Option<String>) {
        if let Ok(mut snap) = self.snapshot.write() {
            snap.state = state;
            snap.error = error;
        }
    }

    /// Gemini has accepted the conversation.
    pub(crate) async fn connected(&self, model: &str, voice: &str) {
        self.settle(AssistantState::Connected, None);
        self.log(
            "assistant_connected",
            json!({ "model": model, "voice": voice }),
        );
        self.emit_state().await;
    }

    pub(crate) fn read_snapshot(&self) -> SnapshotState {
        self.snapshot.read().map(|s| s.clone()).unwrap_or_default()
    }

    /// The workspace and the session the person has open.
    pub(crate) fn context(&self) -> (Option<WorkspaceId>, Option<SessionId>) {
        let context = self.context.read().map(|c| c.clone()).unwrap_or_default();
        (context.workspace_id, context.session_id)
    }

    pub(crate) fn capture_config(&self) -> CaptureConfig {
        self.read_snapshot().capture
    }

    pub(crate) async fn emit(&self, update: AssistantUpdate) {
        self.deps.events.emit(update).await;
    }

    pub(crate) fn log(&self, event: &str, fields: Value) {
        self.deps.log.log(event, fields);
    }

    pub(crate) async fn emit_state(&self) {
        let snap = self.read_snapshot();
        self.emit(AssistantUpdate::StateChanged {
            state: snap.state,
            model_id: snap.model_id,
            voice_name: snap.voice_name,
            capture_mode: snap.capture.mode,
            capture_target_id: snap.capture.target_id,
            capture_target_title: snap.capture.target_title,
            error: snap.error,
        })
        .await;
    }
}
