//! GitHub polling and local loopback webhook triggers (DOC-AUTO-004 ·
//! TASK-ORCH-020). A trigger turns a deduplicated GitHub event into one
//! orchestration Run using the PH08/PH10 worker path; scheduler cron and
//! background runs are independent and keep running when triggers are off.

pub(crate) mod attention;
pub(crate) mod github;
pub(crate) mod hmac;
pub(crate) mod run;
pub(crate) mod store;
pub(crate) mod template;
pub(crate) mod webhook;

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tokio::sync::{Mutex as AsyncMutex, Notify};
use windagent_protocol::v3::{
    OrchTrigger, OrchTriggerListResult, OrchTriggerPollResult, OrchTriggerRemoveResult,
    OrchTriggerState, OrchTriggerUpsertParams, OrchTriggerUpsertResult, SafeU64, TriggerId,
    TriggerKind,
};
use windagent_store::eventlog::now_ms;

use self::webhook::{WebhookRateLimiter, WebhookServer};
use crate::state::HostState;

fn now_safe() -> SafeU64 {
    SafeU64::new(u64::try_from(now_ms().max(0)).unwrap_or(0))
}

fn now_i64() -> i64 {
    now_ms().max(0)
}

/// Host-wide trigger service: owns the webhook listener handle, the webhook
/// rate limiter and the GitHub poll loop notification.
pub struct TriggerService {
    notify: Notify,
    webhook: AsyncMutex<Option<WebhookServer>>,
    limiter: Arc<WebhookRateLimiter>,
    poll_lock: AsyncMutex<()>,
}

impl Default for TriggerService {
    fn default() -> Self {
        Self::new()
    }
}

impl TriggerService {
    #[must_use]
    pub fn new() -> Self {
        Self {
            notify: Notify::new(),
            webhook: AsyncMutex::new(None),
            limiter: Arc::new(WebhookRateLimiter::new()),
            poll_lock: AsyncMutex::new(()),
        }
    }

    /// Wakes the poll loop (after settings/trigger changes).
    pub fn notify(&self) {
        self.notify.notify_one();
    }

    /// Starts the poll loop (and initial webhook listener) on the current
    /// Tokio runtime. Called once from `HostState::new`.
    pub fn start(self: &Arc<Self>, state: Arc<HostState>) {
        let service = Arc::clone(self);
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        handle.spawn(async move {
            service.reconfigure(&state).await;
            trigger_loop(state, service).await;
        });
    }

    /// Applies `HostSettings.orchestration.triggers`: stops/starts the
    /// webhook listener according to the kill switch, bind and port.
    pub async fn reconfigure(&self, state: &Arc<HostState>) {
        let settings = state.settings_snapshot();
        let trigger_settings = settings.effective_trigger_settings();
        let want = settings.effective_triggers_enabled() && trigger_settings.webhook_port.get() > 0;
        let mut slot = self.webhook.lock().await;
        if !want {
            if let Some(server) = slot.take() {
                server.stop().await;
            }
            self.notify();
            return;
        }
        let bind = match crate::settings_check::parse_webhook_bind(&trigger_settings.webhook_bind) {
            Ok(ip) => ip,
            Err(error) => {
                if let Some(server) = slot.take() {
                    server.stop().await;
                }
                state
                    .log
                    .log("trigger_webhook_bind_failed", json!({ "error": error }));
                return;
            }
        };
        let Ok(port) = u16::try_from(trigger_settings.webhook_port.get()) else {
            if let Some(server) = slot.take() {
                server.stop().await;
            }
            state.log.log(
                "trigger_webhook_bind_failed",
                json!({ "error": "webhook_port out of range" }),
            );
            return;
        };
        if port == 0 {
            if let Some(server) = slot.take() {
                server.stop().await;
            }
            return;
        }
        if let Some(existing) = slot.as_ref()
            && existing.addr.ip() == bind
            && existing.addr.port() == port
        {
            self.notify();
            return;
        }
        if let Some(server) = slot.take() {
            server.stop().await;
        }
        match webhook::start_webhook_server(
            Arc::clone(state),
            bind,
            port,
            Arc::clone(&self.limiter),
            &state.shutdown,
        )
        .await
        {
            Ok(server) => {
                state.log.log(
                    "trigger_webhook_started",
                    json!({ "addr": server.addr.to_string() }),
                );
                *slot = Some(server);
            }
            Err(error) => {
                state
                    .log
                    .log("trigger_webhook_bind_failed", json!({ "error": error }));
            }
        }
        self.notify();
    }

    /// Stops the webhook listener (host shutdown).
    pub async fn stop(&self) {
        if let Some(server) = self.webhook.lock().await.take() {
            server.stop().await;
        }
    }
}

async fn trigger_loop(state: Arc<HostState>, service: Arc<TriggerService>) {
    loop {
        if state.shutdown.is_cancelled() {
            break;
        }
        let now = now_i64();
        let next_due = next_due_ms(&state, now);
        let wait_ms = next_due
            .map(|due| u64::try_from(due.saturating_sub(now).clamp(0, 60_000)).unwrap_or(60_000))
            .unwrap_or(60_000)
            .max(50);
        tokio::select! {
            () = state.shutdown.cancelled() => break,
            () = service.notify.notified() => {}
            () = tokio::time::sleep(Duration::from_millis(wait_ms)) => {}
        }
        if state.shutdown.is_cancelled() {
            break;
        }
        if !state.settings_snapshot().effective_triggers_enabled() {
            continue;
        }
        let due = due_poll_trigger_ids(&state, now_i64());
        for trigger_id in due {
            if state.shutdown.is_cancelled() {
                break;
            }
            if !state.settings_snapshot().effective_triggers_enabled() {
                break;
            }
            let _poll_guard = service.poll_lock.lock().await;
            let _ = github::poll_trigger(&state, &trigger_id, false).await;
        }
    }
}

fn poll_trigger_rows(state: &HostState) -> Vec<(OrchTrigger, i64)> {
    let store = state.scheduler.store();
    let now = now_i64();
    let triggers = match store.with_conn(store::list_triggers) {
        Ok(triggers) => triggers,
        Err(error) => {
            state
                .log
                .log("trigger_list_failed", json!({ "error": error.to_string() }));
            return Vec::new();
        }
    };
    triggers
        .into_iter()
        .filter(|trigger| trigger.enabled && trigger.kind == TriggerKind::GithubPoll)
        .filter_map(|trigger| {
            let state_row = store
                .with_conn(|conn| store::load_state_or_default(conn, &trigger.id, now))
                .ok()?;
            let due = state_row
                .next_poll_at_ms
                .unwrap_or(now)
                .max(state_row.backoff_until_ms.unwrap_or(now));
            Some((trigger, due))
        })
        .collect()
}

fn next_due_ms(state: &HostState, _now: i64) -> Option<i64> {
    poll_trigger_rows(state)
        .into_iter()
        .map(|(_, due)| due)
        .min()
}

fn due_poll_trigger_ids(state: &HostState, now: i64) -> Vec<TriggerId> {
    let mut rows: Vec<(TriggerId, i64)> = poll_trigger_rows(state)
        .into_iter()
        .filter(|(_, due)| *due <= now)
        .map(|(trigger, due)| (trigger.id, due))
        .collect();
    rows.sort_by_key(|(id, due)| (*due, id.as_str().to_string()));
    rows.into_iter().map(|(id, _)| id).collect()
}

/// `orch/trigger.list`: triggers with computed `has_secret` and poll state.
pub fn list(state: &Arc<HostState>) -> Result<OrchTriggerListResult, String> {
    let store = state.scheduler.store();
    let now = now_i64();
    let (mut triggers, states) = store
        .with_conn(|conn| {
            let triggers = store::list_triggers(conn)?;
            let mut states = Vec::with_capacity(triggers.len());
            for trigger in &triggers {
                let mut state = store::load_state_or_default(conn, &trigger.id, now)?.to_dto();
                state.runs_created =
                    Some(SafeU64::new(store::count_trigger_runs(conn, &trigger.id)?));
                states.push(state);
            }
            Ok((triggers, states))
        })
        .map_err(|error| format!("internal: {error}"))?;
    for trigger in &mut triggers {
        trigger.has_secret =
            trigger.kind == TriggerKind::Webhook && run::has_trigger_secret(state, &trigger.id);
    }
    Ok(OrchTriggerListResult { triggers, states })
}

fn generate_trigger_id(
    store: &crate::scheduler::store::SchedulerStore,
) -> Result<TriggerId, String> {
    for _ in 0..16 {
        let raw = format!("trg_{}", uuid::Uuid::new_v4().simple());
        let id = TriggerId::from(raw);
        if store
            .with_conn(|conn| store::get_trigger(conn, &id))
            .map_err(|error| format!("internal: {error}"))?
            .is_none()
        {
            return Ok(id);
        }
    }
    Err("internal: cannot allocate trigger id".to_string())
}

/// `orch/trigger.upsert`: validates, persists, stores/rotates the webhook
/// secret (write-only) and resets poll state when the poll config changes.
pub async fn upsert(
    state: &Arc<HostState>,
    params: OrchTriggerUpsertParams,
) -> Result<OrchTriggerUpsertResult, String> {
    let mut input = params.trigger;
    template::validate_trigger_input(&mut input)?;
    if input.template.agent != "internal"
        && !state
            .settings_snapshot()
            .effective_orchestration_external_workers_enabled()
    {
        return Err(
            "policy_denied: external workers are disabled (orchestration.external_workers_enabled=false)"
                .to_string(),
        );
    }
    // External agents interpret model_ref as the agent's own model id (PH13);
    // only internal workers use a WindAgent catalog model.
    if input.template.agent == "internal"
        && let Some(model) = &input.template.model_ref
    {
        crate::rpc::handlers::validate_model(state, model)
            .await
            .map_err(|code| {
                format!(
                    "invalid_params: model_ref không có trong catalog ({})",
                    code.as_str()
                )
            })?;
    }
    if state.record(&input.workspace_id).is_none() {
        return Err(format!(
            "not_found: workspace {} không có trong registry",
            input.workspace_id.as_str()
        ));
    }
    let store_ref = state.scheduler.store();
    let id = match input.id.clone() {
        Some(id) => id,
        None => generate_trigger_id(store_ref)?,
    };
    let existing = store_ref
        .with_conn(|conn| store::get_trigger(conn, &id))
        .map_err(|error| format!("internal: {error}"))?;
    match input.kind {
        TriggerKind::Webhook => {
            if let Some(secret) = params.webhook_secret.as_deref() {
                run::write_trigger_secret(state, &id, secret)?;
            } else if !run::has_trigger_secret(state, &id) {
                return Err(
                    "invalid_params: trigger webhook cần webhook_secret (16..=256 ký tự ASCII in được)"
                        .to_string(),
                );
            }
        }
        TriggerKind::GithubPoll => {
            if params.webhook_secret.is_some() {
                return Err(
                    "invalid_params: webhook_secret chỉ dùng cho trigger webhook".to_string(),
                );
            }
        }
    }
    let now = now_safe();
    let created_ms = existing.as_ref().map_or(now, |trigger| trigger.created_ms);
    let has_secret = input.kind == TriggerKind::Webhook && run::has_trigger_secret(state, &id);
    let trigger = OrchTrigger {
        id: id.clone(),
        name: input.name,
        enabled: input.enabled,
        kind: input.kind,
        workspace_id: input.workspace_id,
        github_poll: input.github_poll,
        webhook: input.webhook,
        template: input.template,
        allowed_actors: input.allowed_actors,
        has_secret,
        created_ms,
        updated_ms: now,
    };
    let poll_config_changed = existing
        .as_ref()
        .is_none_or(|previous| previous.github_poll != trigger.github_poll);
    store_ref
        .with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            if existing.is_some() {
                store::update_trigger(&tx, &trigger)?;
            } else {
                store::insert_trigger(&tx, &trigger)?;
            }
            let now_ms = now_i64();
            store::ensure_state(&tx, &trigger.id, now_ms)?;
            if trigger.kind == TriggerKind::GithubPoll && poll_config_changed {
                let mut row = store::load_state_or_default(&tx, &trigger.id, now_ms)?;
                row.etag_json = "{}".to_string();
                row.cursor_json = "{}".to_string();
                let default_interval = state
                    .settings_snapshot()
                    .effective_trigger_settings()
                    .default_poll_interval_secs
                    .get();
                let interval_secs = trigger
                    .github_poll
                    .as_ref()
                    .map(|config| config.poll_interval_secs.get())
                    .filter(|value| *value > 0)
                    .unwrap_or(default_interval)
                    .clamp(1, 3600);
                let next = now_ms.saturating_add(
                    i64::try_from(interval_secs.saturating_mul(1000)).unwrap_or(60_000),
                );
                row.next_poll_at_ms = Some(next);
                row.backoff_until_ms = None;
                row.consecutive_failures = 0;
                row.last_error = None;
                row.auth_required = false;
                row.updated_ms = now_ms;
                store::save_state(&tx, &row)?;
            }
            tx.commit()?;
            Ok(())
        })
        .map_err(|error| format!("internal: {error}"))?;
    if trigger.kind != TriggerKind::Webhook
        && existing
            .as_ref()
            .is_some_and(|previous| previous.kind == TriggerKind::Webhook)
    {
        run::delete_trigger_secret(state, &id);
    }
    state.triggers.notify();
    let state_dto: Option<OrchTriggerState> = store_ref
        .with_conn(|conn| store::get_state(conn, &id))
        .ok()
        .flatten()
        .map(|row| row.to_dto());
    Ok(OrchTriggerUpsertResult {
        trigger,
        state: state_dto,
    })
}

/// `orch/trigger.remove`: removes the trigger, its poll state and trigger-run
/// markers (event dedup rows are kept) and deletes its webhook secret.
pub fn remove(
    state: &Arc<HostState>,
    trigger_id: &TriggerId,
) -> Result<OrchTriggerRemoveResult, String> {
    let store_ref = state.scheduler.store();
    let existing = store_ref
        .with_conn(|conn| store::get_trigger(conn, trigger_id))
        .map_err(|error| format!("internal: {error}"))?;
    let removed = store_ref
        .with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let removed = store::delete_trigger(&tx, trigger_id)?;
            tx.commit()?;
            Ok(removed)
        })
        .map_err(|error| format!("internal: {error}"))?;
    if removed
        && existing
            .as_ref()
            .is_some_and(|trigger| trigger.kind == TriggerKind::Webhook)
    {
        run::delete_trigger_secret(state, trigger_id);
    }
    state.triggers.notify();
    Ok(OrchTriggerRemoveResult { removed })
}

/// `orch/trigger.poll`: runs one poll pass immediately (manual/admin/tests).
pub async fn poll(
    state: &Arc<HostState>,
    trigger_id: &TriggerId,
) -> Result<OrchTriggerPollResult, String> {
    let exists = state
        .scheduler
        .store()
        .with_conn(|conn| store::get_trigger(conn, trigger_id))
        .map_err(|error| format!("internal: {error}"))?
        .is_some();
    if !exists {
        return Err(format!("not_found: trigger {trigger_id} not found"));
    }
    let _poll_guard = state.triggers.poll_lock.lock().await;
    Ok(github::poll_trigger(state, trigger_id, true).await)
}

/// Ensures the trigger schema exists in the scheduler store.
pub(crate) fn ensure_schema(
    conn: &rusqlite::Connection,
) -> crate::scheduler::store::StoreResult<()> {
    store::ensure_schema(conn)
}
