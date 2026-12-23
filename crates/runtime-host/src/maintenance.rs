//! PH21 (TASK-ORCH-021): host-owned maintenance sessions, schedule helpers and
//! the two automatic jobs (Look around read-only, memory upkeep tool-free).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures_util::future::BoxFuture;
use rusqlite::{OptionalExtension, params};
use windagent_agent::tools::ToolProfile;
use windagent_agent::{
    BackgroundGuard, BackgroundOptions, BackgroundVerdict, NoopWorkspaceSink, Session,
    SessionParams, ToolRegistry,
};
use windagent_policy::Decision;
use windagent_protocol::v3::{ContentBlock, ErrorCode, ModelRef, SafeU64, SessionMode};
use windagent_store::SessionKind;
use windagent_store::eventlog::now_ms;
use windagent_workspace::Workspace;

use crate::git::ai::{CatalogChoice, select_default_git_model};
use crate::scheduler::cron::{CronExpr, next_after, time_zone};
use crate::state::HostState;

/// Locks for the two automatic jobs + the shared employee docs helper state.
#[derive(Default)]
pub struct MaintenanceService {
    look_around_running: AtomicBool,
    upkeep_running: AtomicBool,
}

impl MaintenanceService {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn try_lock_look_around(&self) -> bool {
        self.look_around_running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    pub(crate) fn unlock_look_around(&self) {
        self.look_around_running.store(false, Ordering::SeqCst);
    }

    pub(crate) fn try_lock_upkeep(&self) -> bool {
        self.upkeep_running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    pub(crate) fn unlock_upkeep(&self) {
        self.upkeep_running.store(false, Ordering::SeqCst);
    }

    /// Called from the existing 15 s scheduler tick (state.rs).
    pub async fn tick(&self, state: &Arc<HostState>) {
        if state.shutdown.is_cancelled() {
            return;
        }
        crate::look_around::tick(state).await;
        crate::memory_upkeep::tick(state).await;
    }
}

/// Validates one cron schedule + timezone pair for settings.
pub fn validate_schedule(expr: &str, timezone: Option<&str>, label: &str) -> Result<(), String> {
    CronExpr::parse(expr).map_err(|error| format!("{label}.schedule không hợp lệ: {error}"))?;
    time_zone(timezone).map_err(|error| format!("{label}.timezone không hợp lệ: {error}"))?;
    Ok(())
}

/// Next fire time strictly after `now_ms` for a validated schedule.
pub(crate) fn next_due_ms(expr: &str, timezone: Option<&str>, now_ms: i64) -> Option<i64> {
    let cron = CronExpr::parse(expr).ok()?;
    let tz = time_zone(timezone).ok()?;
    next_after(&cron, &tz, now_ms)
}

pub(crate) fn now_ms_i64() -> i64 {
    now_ms()
}

fn maintenance_kind(kind: &str) -> &'static str {
    match kind {
        "look_around" => "look_around",
        _ => "memory_upkeep",
    }
}

/// Returns `true` when a job has a due slot, without claiming it; the first
/// observation only schedules the next slot.
pub(crate) fn slot_due(
    state: &HostState,
    kind: &str,
    schedule: &str,
    timezone: Option<&str>,
    now_ms: i64,
) -> bool {
    let kind = maintenance_kind(kind);
    let Ok(result) = state.scheduler.store().with_conn(|conn| {
        let existing: Option<Option<i64>> = conn
            .query_row(
                "SELECT next_run_ms FROM maintenance_state WHERE kind=?1",
                params![kind],
                |row| row.get(0),
            )
            .optional()?;
        match existing {
            None => {
                let next = next_due_ms(schedule, timezone, now_ms)
                    .unwrap_or_else(|| now_ms.saturating_add(86_400_000));
                conn.execute(
                    "INSERT INTO maintenance_state (kind, next_run_ms) VALUES (?1, ?2)",
                    params![kind, next],
                )?;
                Ok(false)
            }
            Some(next) => Ok(next.unwrap_or(0) <= now_ms),
        }
    }) else {
        return false;
    };
    result
}

/// Claims a due slot by advancing `next_run_ms`; nothing changes when the slot
/// is not due.
pub(crate) fn take_due_slot(
    state: &HostState,
    kind: &str,
    schedule: &str,
    timezone: Option<&str>,
    now_ms: i64,
) -> bool {
    let kind = maintenance_kind(kind);
    let Ok(result) = state.scheduler.store().with_conn(|conn| {
        let next: Option<Option<i64>> = conn
            .query_row(
                "SELECT next_run_ms FROM maintenance_state WHERE kind=?1",
                params![kind],
                |row| row.get(0),
            )
            .optional()?;
        let Some(next) = next else {
            return Ok(false);
        };
        if next.unwrap_or(0) > now_ms {
            return Ok(false);
        }
        let next_ms = next_due_ms(schedule, timezone, now_ms)
            .unwrap_or_else(|| now_ms.saturating_add(86_400_000));
        conn.execute(
            "UPDATE maintenance_state SET next_run_ms=?2 WHERE kind=?1",
            params![kind, next_ms],
        )?;
        Ok(true)
    }) else {
        return false;
    };
    result
}

pub(crate) fn last_run_ms(state: &HostState, kind: &str) -> Option<i64> {
    let kind = maintenance_kind(kind);
    state
        .scheduler
        .store()
        .with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT last_run_ms FROM maintenance_state WHERE kind=?1",
                    params![kind],
                    |row| row.get::<_, Option<i64>>(0),
                )
                .optional()?
                .flatten())
        })
        .ok()
        .flatten()
}

pub(crate) fn record_run(
    state: &HostState,
    kind: &str,
    ok: bool,
    error: Option<&str>,
    now_ms: i64,
) {
    let kind = maintenance_kind(kind);
    let _ = state.scheduler.store().with_conn(|conn| {
        let failures: i64 = conn
            .query_row(
                "SELECT consecutive_failures FROM maintenance_state WHERE kind=?1",
                params![kind],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or(0);
        let next_failures = if ok { 0 } else { failures.saturating_add(1) };
        conn.execute(
            "INSERT INTO maintenance_state (kind, last_run_ms, consecutive_failures, last_error) \
             VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT(kind) DO UPDATE SET last_run_ms=?2, consecutive_failures=?3, last_error=?4",
            params![kind, now_ms, next_failures, error],
        )?;
        Ok(())
    });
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
pub(crate) fn maintenance_workspace(
    state: &Arc<HostState>,
    name: &str,
) -> Result<Arc<Workspace>, ErrorCode> {
    let dir = state.profile_root.root().join("maintenance").join(name);
    std::fs::create_dir_all(&dir).map_err(|_| ErrorCode::Internal)?;
    state.registry.open(&dir).map_err(|_| ErrorCode::Internal)
}

/// Resolves the model for an automatic job: explicit configured model (validated
/// like settings) → `default_model` if free/local → local → free with key →
/// free; never a paid model on its own.
pub(crate) async fn resolve_maintenance_model(
    state: &Arc<HostState>,
    configured: Option<&ModelRef>,
) -> Result<ModelRef, ErrorCode> {
    if let Some(model) = configured {
        crate::rpc::handlers::validate_model(state, model)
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
pub(crate) async fn create_maintenance_session(
    state: &Arc<HostState>,
    workspace: Arc<Workspace>,
    model: ModelRef,
    profile: ToolProfile,
    title: &str,
) -> Result<Arc<Session>, ErrorCode> {
    let settings = state.settings_snapshot();
    let sink = Arc::new(crate::actors::HostUpdateSink {
        state: Arc::clone(state),
    });
    let session = Session::create(SessionParams {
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
        context_window: Some(crate::state::context_window_of(state, &model)),
        max_steps: Some(settings.max_steps.get() as usize),
        summary_model: settings.summary_model.clone(),
        mode: Some(SessionMode::Normal),
        context: settings.context.clone(),
    })
    .await
    .map_err(|error| error.code())?;
    if let Some(protocol) = crate::state::protocol_of(state, &model) {
        let _ = session.set_protocol(protocol);
    }
    session.set_credentials(Arc::clone(&state.credentials));
    session.set_web_search_settings(settings.web_search.clone());
    session.set_gateway(Arc::clone(&state.gateway));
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
pub(crate) async fn run_maintenance_prompt(
    state: &Arc<HostState>,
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
pub(crate) async fn run_tool_free_prompt(
    state: &Arc<HostState>,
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

/// Extracts the first JSON array from a model reply: prefers fenced code
/// blocks (```` ```json ```` / ```` ``` ````) and falls back to scanning for a
/// balanced top-level array, respecting strings and escapes. Tolerant of text
/// around the block; returns `None` when no valid array exists.
pub(crate) fn extract_json_array(text: &str) -> Option<Vec<serde_json::Value>> {
    let mut candidates: Vec<String> = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("```") {
        let after = &rest[start + 3..];
        let end = after.find("```")?;
        let block = &after[..end];
        let trimmed = block.trim_start();
        let body = trimmed
            .strip_prefix("json")
            .or_else(|| trimmed.strip_prefix("JSON"))
            .unwrap_or(trimmed)
            .trim();
        candidates.push(body.to_string());
        rest = &after[end + 3..];
    }
    candidates.push(text.to_string());
    for candidate in candidates {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(candidate.trim())
            && let serde_json::Value::Array(items) = value
        {
            return Some(items);
        }
    }
    // Scan for a balanced top-level array inside free text.
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'[' {
            let mut depth = 0i32;
            let mut in_string = false;
            let mut escaped = false;
            let mut end = None;
            for (offset, &byte) in bytes[index..].iter().enumerate() {
                if in_string {
                    if escaped {
                        escaped = false;
                    } else if byte == b'\\' {
                        escaped = true;
                    } else if byte == b'"' {
                        in_string = false;
                    }
                    continue;
                }
                match byte {
                    b'"' => in_string = true,
                    b'[' => depth += 1,
                    b']' => {
                        depth -= 1;
                        if depth == 0 {
                            end = Some(index + offset + 1);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            if let Some(end) = end
                && let Ok(value) = serde_json::from_str::<serde_json::Value>(&text[index..end])
                && let serde_json::Value::Array(items) = value
            {
                return Some(items);
            }
        }
        index += 1;
    }
    None
}

/// Truncates to at most `max` characters (Unicode scalar values) with an
/// ellipsis marker when clipped.
pub(crate) fn clip_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_schedule_accepts_and_rejects_cron_and_timezone() {
        assert!(validate_schedule("0 8-20/4 * * 1-5", None, "look_around").is_ok());
        assert!(validate_schedule("0 3 * * *", Some("Asia/Ho_Chi_Minh"), "upkeep").is_ok());
        assert!(validate_schedule("not a cron", None, "look_around").is_err());
        assert!(validate_schedule("0 3 * * *", Some("Not/AZone"), "upkeep").is_err());
    }

    #[test]
    fn next_due_is_strictly_after_now_for_valid_schedules() {
        let now = 1_700_000_000_000i64;
        let next = next_due_ms("0 3 * * *", None, now).expect("next fire");
        assert!(next > now);
        assert!(next - now <= 86_400_000 + 3_600_000);
        assert!(next_due_ms("bad", None, now).is_none());
    }

    #[test]
    fn extract_json_array_prefers_fences_and_scans_free_text() {
        assert_eq!(
            extract_json_array("note\n```json\n[{\"a\":1}]\n```").map(|items| items.len()),
            Some(1)
        );
        assert_eq!(
            extract_json_array("prefix [1, 2] suffix").map(|items| items.len()),
            Some(2)
        );
        assert!(extract_json_array("no array here").is_none());
        assert!(extract_json_array("```json\n{\"not\":\"array\"}\n```").is_none());
        assert_eq!(extract_json_array("[]").map(|items| items.len()), Some(0));
    }

    #[test]
    fn clip_chars_respects_char_boundaries() {
        assert_eq!(clip_chars("abc", 5), "abc");
        assert_eq!(clip_chars("abcdef", 4), "abc…");
        assert_eq!(clip_chars("ngắn gọn", 4), "ngắ…");
    }
}
