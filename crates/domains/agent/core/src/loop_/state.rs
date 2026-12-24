//! Trạng thái một lượt và bước kế tiếp giữa các bước của `drive_turn`.

use std::sync::atomic::Ordering;

use windagent_gateway_api::Protocol;
use windagent_gateway_api::{Message, ModelRequest};
use windagent_types::ModelRef;

use crate::session::Session;
use windagent_agent_api::error::SessionError;
use windagent_agent_api::item::PersistedToolCall;
use windagent_agent_context::progress::{NoNewsStreak, NoProgressDetector};
use windagent_agent_context::prompt::PromptSnapshot;
use windagent_agent_context::repeat_guard::RepeatGuard;
use windagent_agent_context::window::Thresholds;
use windagent_agent_context::workflow::FinishGateState;

use super::types::{LoopEnd, StepRouting, StreamEnd};

/// Bước kế tiếp của vòng lượt; `drive_turn` là mục lục các bước này.
pub(super) enum TurnStep {
    Prepare,
    EnterStep,
    BuildRequest,
    CallModel,
    HandleResponse,
    RunTools,
    AdvanceStep,
    Finish(LoopEnd),
}

/// Số liệu của bước hiện tại do `enter_step` ghi, các bước sau chỉ đọc.
pub(super) struct StepFacts {
    pub(super) max_steps: usize,
    pub(super) is_last_step: bool,
    pub(super) tokens: u64,
    pub(super) thresholds: Thresholds,
}

/// Trạng thái lượt đi qua các bước. Chú thích ở từng field nói
/// bước nào ghi, bước nào đọc.
pub(super) struct TurnState {
    pub(super) step: usize,
    pub(super) empty_streak: usize,
    pub(super) finish_gate_fired_for: Option<Vec<String>>,
    pub(super) autonomous: bool,
    pub(super) finish_gate: FinishGateState,
    pub(super) review_fired_key: Option<String>,
    pub(super) submit_nudged: bool,
    pub(super) hard_bounce_total: u8,
    pub(super) soft_bounce_total: u8,
    pub(super) repeat_guard: RepeatGuard,
    pub(super) no_news: NoNewsStreak,
    pub(super) no_progress: Option<NoProgressDetector>,
    pub(super) post_batch_compact_tried: bool,
    pub(super) turn_started: tokio::time::Instant,
    pub(super) pinned_model: Option<ModelRef>,
    pub(super) pinned_protocol: Option<Protocol>,
    /// `enter_step` ghi; `build_request`/`handle_response`/`run_tools` đọc.
    pub(super) facts: Option<StepFacts>,
    /// `build_request` ghi; `call_model` lấy ra dùng.
    pub(super) request: Option<ModelRequest>,
    pub(super) snapshot: Option<PromptSnapshot>,
    pub(super) ephemeral: Vec<Message>,
    pub(super) tools_bytes: u64,
    pub(super) routing: StepRouting,
    pub(super) protocol: Option<Protocol>,
    /// `call_model` ghi; `handle_response` lấy ra dùng.
    pub(super) response: Option<StreamEnd>,
    /// `handle_response` ghi; `run_tools` lấy ra dùng.
    pub(super) tool_calls: Option<Vec<(PersistedToolCall, Option<String>)>>,
}

impl TurnState {
    pub(super) fn new(session: &Session) -> Self {
        session.safety_blocks.store(0, Ordering::SeqCst);
        let autonomous = matches!(
            session.mode(),
            Ok(windagent_session_api::SessionMode::Autonomous)
        );
        let no_progress_policy = session.context_policy().unwrap_or_default();
        let no_progress = no_progress_policy
            .no_progress_detector
            .then(|| NoProgressDetector::new(no_progress_policy.no_progress_steps));
        Self {
            step: 1,
            empty_streak: 0,
            finish_gate_fired_for: None,
            autonomous,
            finish_gate: FinishGateState::default(),
            review_fired_key: None,
            submit_nudged: false,
            hard_bounce_total: 0,
            soft_bounce_total: 0,
            repeat_guard: RepeatGuard::from_env(),
            no_news: NoNewsStreak::default(),
            no_progress,
            post_batch_compact_tried: false,
            turn_started: tokio::time::Instant::now(),
            pinned_model: None,
            pinned_protocol: None,
            facts: None,
            request: None,
            snapshot: None,
            ephemeral: Vec::new(),
            tools_bytes: 0,
            routing: StepRouting::default(),
            protocol: None,
            response: None,
            tool_calls: None,
        }
    }

    pub(super) fn facts(&self) -> Result<&StepFacts, SessionError> {
        self.facts.as_ref().ok_or_else(|| {
            SessionError::Internal("loop state: step facts missing before request step".to_string())
        })
    }
}
