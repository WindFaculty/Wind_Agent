//! The trigger service: its commands, the poll loop and the webhook listener.

use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tokio::sync::{Mutex as AsyncMutex, Notify};
use tokio_util::sync::CancellationToken;
use windagent_log::HostLog;
use windagent_schedule_api::{
    OrchTrigger, OrchTriggerListResult, OrchTriggerPollResult, OrchTriggerRemoveResult,
    OrchTriggerUpsertParams, OrchTriggerUpsertResult, TriggerKind,
};
use windagent_types::{ErrorCode, Failure, Profile, SafeU64, TriggerId, WorkspaceId};

use crate::claim::{CiFixClaim, external_workers_off};
use crate::core::Core;
use crate::error::{internal, invalid};
use crate::host::TriggerHost;
use crate::store::{self, TriggerStore};
use crate::webhook::{self, WebhookRateLimiter, WebhookServer};
use crate::{github, template};

/// The address a webhook listener may bind: this machine only.
pub fn parse_webhook_bind(bind: &str) -> Result<IpAddr, String> {
    let ip: IpAddr = bind
        .trim()
        .parse()
        .map_err(|_| "webhook_bind phải là IP loopback 127.0.0.1 hoặc ::1".to_string())?;
    if !windagent_net::is_loopback_address(ip) {
        return Err("webhook_bind chỉ được là 127.0.0.1 hoặc ::1".to_string());
    }
    Ok(ip)
}

pub struct TriggerService {
    core: Arc<Core>,
    limiter: Arc<WebhookRateLimiter>,
    notify: Notify,
    webhook: AsyncMutex<Option<WebhookServer>>,
    poll_lock: AsyncMutex<()>,
}

impl TriggerService {
    #[must_use]
    pub fn new(
        store: TriggerStore,
        host: Arc<dyn TriggerHost>,
        log: Arc<HostLog>,
        profile: Profile,
        home: PathBuf,
        shutdown: CancellationToken,
    ) -> Self {
        Self {
            core: Arc::new(Core {
                store,
                host,
                log,
                profile,
                home,
                shutdown,
            }),
            limiter: Arc::new(WebhookRateLimiter::new()),
            notify: Notify::new(),
            webhook: AsyncMutex::new(None),
            poll_lock: AsyncMutex::new(()),
        }
    }

    #[must_use]
    pub fn store(&self) -> &TriggerStore {
        &self.core.store
    }

    /// Claims the fix of a failed CI run for a request made by hand. It
    /// shares the `dedup_key` with triggers, so the same CI run is fixed once.
    pub fn claim_ci_fix(
        &self,
        workspace_id: &WorkspaceId,
        run_id: &str,
    ) -> Result<CiFixClaim, Failure> {
        self.core.claim_ci_fix(workspace_id, run_id)
    }

    /// The run of a claimed fix did not start; the next request may try again.
    pub fn fail_ci_fix(&self, event_id: &str, error: &str) -> Result<(), Failure> {
        self.core.fail_ci_fix(event_id, error)
    }

    /// Starts the webhook listener and the poll loop. Called once, inside the
    /// runtime.
    pub fn start(self: &Arc<Self>) {
        let service = Arc::clone(self);
        tokio::spawn(async move {
            service.reconfigure().await;
            service.poll_loop().await;
        });
    }

    /// Applies changed settings: starts, moves or stops the webhook listener
    /// and lets the poll loop look again.
    pub async fn reconfigure(&self) {
        let mut slot = self.webhook.lock().await;
        let wanted = self.wanted_address();
        if wanted
            != slot
                .as_ref()
                .map(|server| (server.addr.ip(), server.addr.port()))
        {
            if let Some(server) = slot.take() {
                server.stop().await;
            }
            if let Some((bind, port)) = wanted {
                *slot = self.listen(bind, port).await;
            }
        }
        self.notify.notify_one();
    }

    fn wanted_address(&self) -> Option<(IpAddr, u16)> {
        let config = self.core.host.config();
        let port = config.settings.webhook_port.get();
        if !config.enabled || port == 0 {
            return None;
        }
        let address = parse_webhook_bind(&config.settings.webhook_bind).and_then(|bind| {
            u16::try_from(port)
                .map(|port| (bind, port))
                .map_err(|_| "webhook_port out of range".to_string())
        });
        address.inspect_err(|error| self.bind_failed(error)).ok()
    }

    async fn listen(&self, bind: IpAddr, port: u16) -> Option<WebhookServer> {
        let server = webhook::start_webhook_server(
            Arc::clone(&self.core),
            Arc::clone(&self.limiter),
            bind,
            port,
        )
        .await
        .inspect_err(|error| self.bind_failed(error))
        .ok()?;
        self.core.log.log(
            "trigger_webhook_started",
            json!({ "addr": server.addr.to_string() }),
        );
        Some(server)
    }

    fn bind_failed(&self, error: &str) {
        self.core
            .log
            .log("trigger_webhook_bind_failed", json!({ "error": error }));
    }

    /// Stops the webhook listener (host shutdown).
    pub async fn stop(&self) {
        if let Some(server) = self.webhook.lock().await.take() {
            server.stop().await;
        }
    }

    async fn poll_loop(&self) {
        while !self.core.shutdown.is_cancelled() {
            let next = if self.core.host.config().enabled {
                self.poll_times().into_iter().next()
            } else {
                None
            };
            let wait_ms = next
                .map_or(60_000, |(due, _)| {
                    due.saturating_sub(windagent_clock::now_ms())
                })
                .clamp(50, 60_000);
            tokio::select! {
                () = self.core.shutdown.cancelled() => break,
                () = self.notify.notified() => {}
                () = tokio::time::sleep(Duration::from_millis(wait_ms.unsigned_abs())) => {}
            }
            let now = windagent_clock::now_ms();
            for (due, trigger_id) in self.poll_times() {
                if due > now
                    || self.core.shutdown.is_cancelled()
                    || !self.core.host.config().enabled
                {
                    break;
                }
                let _poll_guard = self.poll_lock.lock().await;
                let _ = github::poll_trigger(&self.core, &trigger_id, false).await;
            }
        }
    }

    /// When each enabled GitHub trigger wants its next poll, soonest first.
    fn poll_times(&self) -> Vec<(i64, TriggerId)> {
        let now = windagent_clock::now_ms();
        let times = self.core.store.with_conn(|conn| {
            let mut times = Vec::new();
            for trigger in store::list_triggers(conn)? {
                if !trigger.enabled || trigger.kind != TriggerKind::GithubPoll {
                    continue;
                }
                let state = store::load_state_or_default(conn, &trigger.id, now)?;
                let due = state
                    .next_poll_at_ms
                    .unwrap_or(now)
                    .max(state.backoff_until_ms.unwrap_or(now));
                times.push((due, trigger.id));
            }
            Ok(times)
        });
        let mut times = times.unwrap_or_else(|error| {
            self.core
                .log
                .log("trigger_list_failed", json!({ "error": error.to_string() }));
            Vec::new()
        });
        times.sort_by(|a, b| (a.0, a.1.as_str()).cmp(&(b.0, b.1.as_str())));
        times
    }

    /// Triggers with the state of their polling and whether a secret is kept.
    pub fn list(&self) -> Result<OrchTriggerListResult, Failure> {
        let now = windagent_clock::now_ms();
        let (mut triggers, states) = self
            .core
            .store
            .with_conn(|conn| {
                let triggers = store::list_triggers(conn)?;
                let mut states = Vec::with_capacity(triggers.len());
                for trigger in &triggers {
                    let mut state = store::load_state_or_default(conn, &trigger.id, now)?.to_dto();
                    state.runs_created = Some(SafeU64::saturating(store::count_created(
                        conn,
                        &trigger.id,
                    )?));
                    states.push(state);
                }
                Ok((triggers, states))
            })
            .map_err(internal)?;
        for trigger in &mut triggers {
            trigger.has_secret =
                trigger.kind == TriggerKind::Webhook && self.core.has_secret(&trigger.id);
        }
        Ok(OrchTriggerListResult { triggers, states })
    }

    /// Validates and saves a trigger, stores or replaces its webhook secret
    /// (write-only) and starts polling afresh when the poll settings change.
    pub async fn upsert(
        &self,
        params: OrchTriggerUpsertParams,
    ) -> Result<OrchTriggerUpsertResult, Failure> {
        let mut input = params.trigger;
        template::validate_trigger_input(&mut input).map_err(invalid)?;
        let config = self.core.host.config();
        // Other agents read `model_ref` as a model of their own; only the
        // internal one takes it from the catalogue.
        if input.template.agent != "internal" {
            if !config.external_workers {
                return Err(external_workers_off());
            }
        } else if let Some(model) = &input.template.model_ref {
            self.core.host.check_model(model).await.map_err(|code| {
                invalid(format!(
                    "model_ref không có trong catalog ({})",
                    code.as_str()
                ))
            })?;
        }
        if self.core.host.workspace_root(&input.workspace_id).is_none() {
            return Err(Failure::new(
                ErrorCode::NotFound,
                format!(
                    "workspace {} không có trong registry",
                    input.workspace_id.as_str()
                ),
            ));
        }
        let id = input
            .id
            .clone()
            .unwrap_or_else(|| TriggerId::from(format!("trg_{}", uuid::Uuid::new_v4().simple())));
        let existing = self
            .core
            .store
            .with_conn(|conn| store::get_trigger(conn, &id))
            .map_err(internal)?;
        match (input.kind, params.webhook_secret.as_deref()) {
            (TriggerKind::Webhook, Some(secret)) => self.core.write_secret(&id, secret)?,
            (TriggerKind::Webhook, None) if !self.core.has_secret(&id) => {
                return Err(invalid(
                    "trigger webhook cần webhook_secret (16..=256 ký tự ASCII in được)",
                ));
            }
            (TriggerKind::GithubPoll, Some(_)) => {
                return Err(invalid("webhook_secret chỉ dùng cho trigger webhook"));
            }
            (TriggerKind::Webhook | TriggerKind::GithubPoll, None) => {}
        }
        let now_ms = windagent_clock::now_ms();
        let now = SafeU64::saturating(now_ms.unsigned_abs());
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
            has_secret: input.kind == TriggerKind::Webhook,
            created_ms: existing.as_ref().map_or(now, |trigger| trigger.created_ms),
            updated_ms: now,
        };
        let poll_changed = existing
            .as_ref()
            .is_none_or(|previous| previous.github_poll != trigger.github_poll);
        let state = self
            .core
            .store
            .with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                if existing.is_some() {
                    store::update_trigger(&tx, &trigger)?;
                } else {
                    store::insert_trigger(&tx, &trigger)?;
                }
                store::ensure_state(&tx, &trigger.id, now_ms)?;
                if let Some(poll) = trigger.github_poll.as_ref().filter(|_| poll_changed) {
                    let interval_ms = github::interval_ms(poll, &config.settings);
                    store::restart_polling(&tx, &trigger.id, now_ms, now_ms + interval_ms)?;
                }
                let state = store::get_state(&tx, &trigger.id)?;
                tx.commit()?;
                Ok(state)
            })
            .map_err(internal)?;
        if trigger.kind != TriggerKind::Webhook
            && existing.is_some_and(|previous| previous.kind == TriggerKind::Webhook)
        {
            self.core.delete_secret(&id);
        }
        self.notify.notify_one();
        Ok(OrchTriggerUpsertResult {
            trigger,
            state: state.map(|row| row.to_dto()),
        })
    }

    /// Removes a trigger with the state of its polling and its secret. Its
    /// events stay, so that a new trigger does not repeat them.
    pub fn remove(&self, trigger_id: &TriggerId) -> Result<OrchTriggerRemoveResult, Failure> {
        let (existing, removed) = self
            .core
            .store
            .with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                let existing = store::get_trigger(&tx, trigger_id)?;
                let removed = store::delete_trigger(&tx, trigger_id)?;
                tx.commit()?;
                Ok((existing, removed))
            })
            .map_err(internal)?;
        if existing.is_some_and(|trigger| trigger.kind == TriggerKind::Webhook) {
            self.core.delete_secret(trigger_id);
        }
        self.notify.notify_one();
        Ok(OrchTriggerRemoveResult { removed })
    }

    /// Polls once now, whatever the timetable says.
    pub async fn poll(&self, trigger_id: &TriggerId) -> Result<OrchTriggerPollResult, Failure> {
        if !self.core.host.config().enabled {
            return Err(Failure::new(
                ErrorCode::PolicyDenied,
                "triggers đang tắt (orchestration.triggers.enabled=false)",
            ));
        }
        let trigger = self
            .core
            .store
            .with_conn(|conn| store::get_trigger(conn, trigger_id))
            .map_err(internal)?;
        if trigger.is_none() {
            return Err(Failure::new(
                ErrorCode::NotFound,
                format!("trigger {trigger_id} not found"),
            ));
        }
        let _poll_guard = self.poll_lock.lock().await;
        Ok(github::poll_trigger(&self.core, trigger_id, true).await)
    }
}
