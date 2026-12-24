//! PH21 (TASK-ORCH-021): host-owned maintenance sessions, schedule helpers and
//! the two automatic jobs (Look around read-only, memory upkeep tool-free).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use windagent_toolset::BuiltinTools as _;

use futures_util::future::BoxFuture;
use windagent_agent::session::permission::{BackgroundGuard, BackgroundOptions, BackgroundVerdict};
use windagent_agent::session::{Session, SessionParams};
use windagent_agent_api::sink::NoopWorkspaceSink;
use windagent_agent_api::tool::ToolProfile;
use windagent_agent_api::tool::ToolRegistry;
use windagent_clock::now_ms;
use windagent_policy::Decision;
use windagent_session_api::log::SessionKind;
use windagent_session_api::{ContentBlock, SessionMode};
use windagent_types::{ErrorCode, ModelRef, SafeU64};
use windagent_workspace::Workspace;

use windagent_host_base::models::Models;
use windagent_scm::CatalogChoice;
use windagent_scm::ai::select_default_git_model;

/// Locks for the two automatic jobs + the shared employee docs helper state.
#[derive(Default)]
pub struct MaintenanceService {
    look_around_running: AtomicBool,
}

impl MaintenanceService {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn try_lock_look_around(&self) -> bool {
        self.look_around_running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    pub fn unlock_look_around(&self) {
        self.look_around_running.store(false, Ordering::SeqCst);
    }
}

pub fn now_ms_i64() -> i64 {
    now_ms()
}

/// Background guard for maintenance sessions: read-only sessions may read
/// (`Decision::Allow`) but never ask for approval; any Ask becomes a Deny.
struct MaintenanceGuard;

impl BackgroundGuard for MaintenanceGuard {
    fn on_decision<'a>(
        &'a self,
        _session: &'a Session,
        _action: &'a windagent_policy::Action,
        decision: &'a Decision,
        _args: &'a serde_json::Value,
        _tool: &'a str,
    ) -> BoxFuture<'a, BackgroundVerdict> {
        Box::pin(async move {
            match decision {
                Decision::Allow => BackgroundVerdict::Allow,
                Decision::Deny { reason } => BackgroundVerdict::Deny(reason.clone()),
                Decision::Ask { .. } => {
                    BackgroundVerdict::Deny("Phiên bảo trì không được hỏi phê duyệt.".to_string())
                }
            }
        })
    }
}

/// Creates an empty workspace directory under `<profile>/maintenance/<name>`.
pub fn maintenance_workspace(
    state: &windagent_host_sessions::sessions::Sessions,
    name: &str,
) -> Result<Arc<Workspace>, ErrorCode> {
    let dir = state.profile_root.root().join("maintenance").join(name);
    std::fs::create_dir_all(&dir).map_err(|_| ErrorCode::Internal)?;
    state.registry.open(&dir).map_err(|_| ErrorCode::Internal)
}

/// Resolves the model for an automatic job: explicit configured model (validated
/// like settings) → `default_model` if free/local → local → free with key →
/// free; never a paid model on its own.
pub async fn resolve_maintenance_model(
    state: &Models,
    configured: Option<&ModelRef>,
) -> Result<ModelRef, ErrorCode> {
    if let Some(model) = configured {
        windagent_host_base::models::validate_model(state, model)
            .await
            .map_err(|_| ErrorCode::InvalidParams)?;
        return Ok(model.clone());
    }
    let settings = state.settings_snapshot();
    let choices: Vec<CatalogChoice> = state
        .gateway
        .list_async()
        .await
        .into_iter()
        .map(|entry| CatalogChoice {
            model: ModelRef {
                provider_id: entry.provider_id,
                model_id: entry.model_id,
            },
            free: entry.free,
            local: entry.local,
            has_key: entry.has_key,
        })
        .collect();
    select_default_git_model(
        settings.default_model.as_ref(),
        &choices,
        &settings.disabled_models,
    )
    .map_err(|_| ErrorCode::PolicyDenied)
}

/// Creates a host-owned maintenance session with the forced profile:
/// `ReadOnly` (six read tools only) or `None` (empty registry, zero tools).
/// It never wires MCP, subagents, orchestration services, safety or hooks.
pub async fn create_maintenance_session(
    state: &crate::vm::Machines,
    workspace: Arc<Workspace>,
    model: ModelRef,
    profile: ToolProfile,
    title: &str,
) -> Result<Arc<Session>, ErrorCode> {
    let settings = state.settings_snapshot();
    let sink = Arc::new(windagent_host_sessions::sessions::HostUpdateSink {
        state: Arc::clone(state),
    });
    let session = Session::create(SessionParams {
        services: windagent_host_sessions::sessions::services(),
        workspace,
        model_ref: model.clone(),
        title: Some(title.to_string()),
        kind: SessionKind::Subagent,
        parent_session_id: None,
        sink,
        workspace_sink: Arc::new(NoopWorkspaceSink),
        log_path: None,
        log_dir: None,
        record_workspace_id: None,
        context_window: Some(windagent_host_base::models::context_window_of(
            state, &model,
        )),
        max_steps: Some(settings.max_steps.get() as usize),
        summary_model: settings.summary_model.clone(),
        mode: Some(SessionMode::Normal),
        context: settings.context.clone(),
    })
    .await
    .map_err(|error| error.code())?;
    if let Some(protocol) = windagent_host_base::models::protocol_of(state, &model) {
        let _ = session.set_protocol(protocol);
    }
    session.set_web_search(Arc::clone(&state.web_search));
    session.set_web_search_settings(settings.web_search.clone());
    session.set_models(Arc::clone(&state.gateway) as _);
    session.set_memory_enabled(false);
    session.force_tool_profile(profile);
    let registry = if profile == ToolProfile::None {
        ToolRegistry::empty()
    } else {
        ToolRegistry::m1().filtered(profile)
    };
    session.set_tools(registry).map_err(|error| error.code())?;
    let background = settings.background.clone().unwrap_or_default();
    session.set_background_options(BackgroundOptions {
        guard: Arc::new(MaintenanceGuard),
        step_limit: usize::try_from(background.per_run_max_turns.get())
            .unwrap_or(usize::MAX)
            .max(1),
        token_limit: background.per_run_max_tokens.get(),
        usage: Arc::default(),
    });
    Ok(session)
}

/// Runs one prompt in a host-owned maintenance session and returns the final
/// assistant text. Tool calls outside the forced profile fail at the host.
pub async fn run_maintenance_prompt(
    state: &crate::vm::Machines,
    workspace: Arc<Workspace>,
    model: ModelRef,
    profile: ToolProfile,
    title: &str,
    prompt: String,
    timeout_secs: u64,
) -> Result<String, ErrorCode> {
    let session = create_maintenance_session(state, workspace, model, profile, title).await?;
    let turn = session
        .prompt(vec![ContentBlock::Text { text: prompt }], None)
        .await
        .map_err(|error| error.code())?;
    let drive = session.run_turn(&turn, Arc::clone(&state.gateway));
    match tokio::time::timeout(Duration::from_secs(timeout_secs.max(1)), drive).await {
        Ok(Ok(_outcome)) => {
            let text = session
                .final_assistant_message()
                .map_err(|error| error.code())?
                .map(|(_, text)| text)
                .unwrap_or_default();
            Ok(text)
        }
        Ok(Err(error)) => Err(error.code()),
        Err(_) => {
            let _ = session.cancel(Some(&turn)).await;
            Err(ErrorCode::Timeout)
        }
    }
}

/// Runs a tool-free model call by opening a throwaway maintenance session; the
/// provider request has no tools. Used by memory upkeep (F21/U21).
pub async fn run_tool_free_prompt(
    state: &crate::vm::Machines,
    name: &str,
    title: &str,
    model: ModelRef,
    prompt: String,
    timeout_secs: u64,
) -> Result<String, ErrorCode> {
    let workspace = maintenance_workspace(state, name)?;
    run_maintenance_prompt(
        state,
        workspace,
        model,
        ToolProfile::None,
        title,
        prompt,
        timeout_secs,
    )
    .await
}

/// Formats a `SafeU64` timestamp from milliseconds.
#[must_use]
pub fn safe_ts(ms: i64) -> SafeU64 {
    SafeU64::saturating(u64::try_from(ms.max(0)).unwrap_or(0))
}
