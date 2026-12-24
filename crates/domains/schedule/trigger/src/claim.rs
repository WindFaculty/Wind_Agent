//! Claiming an event, so that it starts at most one run.

use windagent_schedule_api::{OrchTrigger, TriggerKind};
use windagent_types::{
    ErrorCode, Failure, OrchDispatchId, OrchRunId, OrchTaskId, SessionId, TriggerId, WorkspaceId,
};

use crate::core::Core;
use crate::error::internal;
use crate::host::RunRequest;
use crate::store::{self, TriggerEventRow};
use crate::template::{self, RawEvent};

/// Stands for the trigger of a CI fix that the user asked for by hand.
pub const MANUAL_CI_FIX_TRIGGER_ID: &str = "manual:git_ci_fix";

/// Outcome of claiming one trigger event for processing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClaimOutcome {
    Claimed,
    Duplicate,
    Denied,
    RateLimited,
}

pub(crate) fn ci_fix_dedup_key(workspace_id: &WorkspaceId, run_id: &str) -> String {
    format!("ci_fix:{}:{run_id}", workspace_id.as_str())
}

/// Outcome of claiming the fix of a failed CI run by hand.
#[derive(Debug, Clone)]
pub enum CiFixClaim {
    Claimed {
        event_id: String,
    },
    /// A trigger or an earlier request already started the run.
    Existing {
        session_id: SessionId,
        run_id: OrchRunId,
        task_id: OrchTaskId,
        dispatch_id: OrchDispatchId,
    },
    InProgress,
}

impl Core {
    /// Claims `(trigger_id, event_id)` after checking duplicates, the list of
    /// allowed actors and the hourly and cooldown limits. Denied and
    /// rate-limited events are recorded without a `dedup_key`, so repeated
    /// deliveries do not fill the log; duplicates are ignored silently.
    pub(crate) fn claim_event(
        &self,
        trigger: &OrchTrigger,
        raw: &RawEvent,
    ) -> Result<ClaimOutcome, Failure> {
        let now = windagent_clock::now_ms();
        let actor = raw.actor.trim().to_ascii_lowercase();
        let row = |status: &str, dedup_key: Option<String>| TriggerEventRow {
            trigger_id: trigger.id.clone(),
            event_id: raw.event_id.clone(),
            kind: match trigger.kind {
                TriggerKind::GithubPoll => "github_poll",
                TriggerKind::Webhook => "webhook",
            }
            .to_string(),
            event_type: raw.event_type.clone(),
            actor: Some(actor.clone()),
            status: status.to_string(),
            dedup_key,
            run_id: None,
            task_id: None,
            dispatch_id: None,
            session_id: None,
            detail: Some(template::sanitize_line(&raw.title, 200)),
            created_ms: now,
        };
        let outcome = self
            .store
            .with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                if store::find_event(&tx, &trigger.id, &raw.event_id)?.is_some() {
                    return Ok(ClaimOutcome::Duplicate);
                }
                if let Some(dedup_key) = &raw.dedup_key
                    && store::find_event_by_dedup(&tx, dedup_key)?.is_some()
                {
                    return Ok(ClaimOutcome::Duplicate);
                }
                let (outcome, event) = if !trigger.allowed_actors.contains(&actor) {
                    (ClaimOutcome::Denied, row("denied", None))
                } else if over_limit(&tx, trigger, now)? {
                    (ClaimOutcome::RateLimited, row("rate_limited", None))
                } else {
                    (ClaimOutcome::Claimed, row("claimed", raw.dedup_key.clone()))
                };
                store::insert_event(&tx, &event)?;
                tx.commit()?;
                Ok(outcome)
            })
            .map_err(internal)?;
        match outcome {
            ClaimOutcome::Denied => self.log.log(
                "trigger_actor_denied",
                serde_json::json!({
                    "trigger_id": trigger.id.as_str(),
                    "event_id": raw.event_id,
                    "actor": actor,
                }),
            ),
            ClaimOutcome::RateLimited => self.log.log(
                "trigger_rate_limited",
                serde_json::json!({
                    "trigger_id": trigger.id.as_str(),
                    "event_id": raw.event_id,
                }),
            ),
            ClaimOutcome::Claimed | ClaimOutcome::Duplicate => {}
        }
        Ok(outcome)
    }

    /// Starts the run of a claimed event. An event whose run cannot start is
    /// marked failed, which frees its `dedup_key` for another try.
    pub(crate) async fn start_run(
        &self,
        trigger: &OrchTrigger,
        raw: &RawEvent,
    ) -> Result<OrchRunId, String> {
        let result = self.try_start_run(trigger, raw).await;
        if let Err(error) = &result {
            if let Err(store_error) = self
                .store
                .with_conn(|conn| store::mark_event_failed(conn, &trigger.id, &raw.event_id, error))
            {
                self.log.log(
                    "trigger_event_fail_update_failed",
                    serde_json::json!({ "error": store_error.to_string() }),
                );
            }
            self.log.log(
                "trigger_run_create_failed",
                serde_json::json!({
                    "trigger_id": trigger.id.as_str(),
                    "event_id": raw.event_id,
                    "error": error,
                }),
            );
        }
        result
    }

    async fn try_start_run(
        &self,
        trigger: &OrchTrigger,
        raw: &RawEvent,
    ) -> Result<OrchRunId, String> {
        if trigger.template.agent.trim() != "internal" && !self.host.config().external_workers {
            return Err(external_workers_off().to_string());
        }
        let mut event = raw.clone();
        if raw.event_type == "check_failed"
            && let Some(run_id) = &raw.ci_run_id
        {
            event.details = self.fetch_ci_log(&trigger.workspace_id, run_id).await;
        }
        let text = template::render_event(trigger, &event);
        self.host
            .start_run(RunRequest {
                trigger,
                event: &event,
                text: &text,
            })
            .await
    }

    /// The log of a failed CI run. Never fails the event: an error becomes
    /// the text that the worker reads.
    async fn fetch_ci_log(&self, workspace_id: &WorkspaceId, run_id: &str) -> String {
        if !template::valid_run_id(run_id) {
            return format!("CI log unavailable: invalid run id {run_id:?}");
        }
        let root = self.workspace_root(workspace_id);
        let args = ["run", "view", run_id, "--log-failed"].map(str::to_string);
        match self.host.gh(&root, &args).await {
            Ok(output) if output.ok => output.output,
            Ok(output) => format!(
                "CI log unavailable: gh run view {run_id} --log-failed failed: {}",
                template::sanitize_line(&output.output, 500)
            ),
            Err(error) => format!(
                "CI log unavailable: {}",
                template::sanitize_line(&error, 500)
            ),
        }
    }

    pub(crate) fn claim_ci_fix(
        &self,
        workspace_id: &WorkspaceId,
        run_id: &str,
    ) -> Result<CiFixClaim, Failure> {
        let dedup_key = ci_fix_dedup_key(workspace_id, run_id);
        let event_id = format!("ci_fix:{run_id}");
        self.store.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            if let Some(existing) = store::find_event_by_dedup(&tx, &dedup_key)? {
                if existing.status == "created"
                    && let (Some(session_id), Some(run_id), Some(task_id), Some(dispatch_id)) = (
                        existing.session_id,
                        existing.run_id,
                        existing.task_id,
                        existing.dispatch_id,
                    )
                {
                    return Ok(CiFixClaim::Existing {
                        session_id: SessionId::from(session_id),
                        run_id: OrchRunId::from(run_id),
                        task_id: OrchTaskId::from(task_id),
                        dispatch_id: OrchDispatchId::from(dispatch_id),
                    });
                }
                return Ok(CiFixClaim::InProgress);
            }
            store::insert_event(
                &tx,
                &TriggerEventRow {
                    trigger_id: TriggerId::from(MANUAL_CI_FIX_TRIGGER_ID),
                    event_id: event_id.clone(),
                    kind: "manual".to_string(),
                    event_type: "check_failed".to_string(),
                    actor: None,
                    status: "claimed".to_string(),
                    dedup_key: Some(dedup_key),
                    run_id: None,
                    task_id: None,
                    dispatch_id: None,
                    session_id: None,
                    detail: Some(format!("manual git/ci_fix_task run {run_id}")),
                    created_ms: windagent_clock::now_ms(),
                },
            )?;
            tx.commit()?;
            Ok(CiFixClaim::Claimed { event_id })
        }).map_err(internal)
    }

    pub(crate) fn fail_ci_fix(&self, event_id: &str, error: &str) -> Result<(), Failure> {
        let trigger_id = TriggerId::from(MANUAL_CI_FIX_TRIGGER_ID);
        self.store
            .with_conn(|conn| store::mark_event_failed(conn, &trigger_id, event_id, error))
            .map_err(internal)
    }
}

pub(crate) fn external_workers_off() -> Failure {
    Failure::new(
        ErrorCode::PolicyDenied,
        "external workers are disabled (orchestration.external_workers_enabled=false)",
    )
}

fn over_limit(
    conn: &rusqlite::Connection,
    trigger: &OrchTrigger,
    now: i64,
) -> windagent_db::DbResult<bool> {
    let max_runs = trigger.template.max_runs_per_hour.get();
    let created = store::count_created_since(conn, &trigger.id, now.saturating_sub(3_600_000))?;
    if max_runs > 0 && u64::try_from(created).unwrap_or(0) >= max_runs {
        return Ok(true);
    }
    let cooldown_ms = i64::try_from(trigger.template.cooldown_secs.get().saturating_mul(1000))
        .unwrap_or(i64::MAX);
    let last = store::last_created_ms(conn, &trigger.id)?;
    Ok(cooldown_ms > 0 && last.is_some_and(|last| now.saturating_sub(last) < cooldown_ms))
}
