//! Host-owned background memory extraction scheduler (DES-G5-205, SEC-G5-006).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use tokio_util::sync::CancellationToken;
use windagent_agent::{
    ExtractionOutcome, ScopeExtractionLocks, extract_session_memories, has_new_user_messages,
};
use windagent_gateway::AutoResolveInput;
use windagent_memory_api::{MemoryAction, MemoryScope, MemorySettings};
use windagent_session_api::SessionUpdate;
use windagent_store::{AuditKind, AuditRecord, ProfileRoot};
use windagent_types::{ErrorCode, ModelRef, SessionId, WorkspaceId};

use crate::models::Models;
use crate::sessions::SessionActor;
use crate::sessions::Sessions;

/// Coordinates idle-delayed background memory extraction off the turn hot path,
/// serializing extractions per memory scope and cancelling stale timers when a
/// new turn starts.
pub struct MemoryExtractor {
    pending_timers: Mutex<HashMap<SessionId, Arc<CancellationToken>>>,
    scope_locks: Arc<ScopeExtractionLocks>,
}

impl Default for MemoryExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryExtractor {
    #[must_use]
    pub fn new() -> Self {
        Self {
            pending_timers: Mutex::new(HashMap::new()),
            scope_locks: Arc::new(ScopeExtractionLocks::new()),
        }
    }

    /// Cancels any pending or running extraction for `session_id`.
    pub fn cancel_pending(&self, session_id: &SessionId) {
        if let Ok(timers) = self.pending_timers.lock()
            && let Some(token) = timers.get(session_id)
        {
            token.cancel();
        }
    }

    /// Schedules background extraction after a turn completes, off the hot path
    /// (DES-G5-205). Never delays `TurnCompleted`.
    pub fn schedule_after_turn(self: &Arc<Self>, state: Arc<Sessions>, actor: Arc<SessionActor>) {
        let settings = state.settings_snapshot();
        let mem_settings = settings.memory.clone().unwrap_or_default();
        if !mem_settings.enabled {
            return;
        }
        let session_id = actor.session.id().clone();
        let timer_token = Arc::new(state.shutdown.child_token());
        {
            let Ok(mut timers) = self.pending_timers.lock() else {
                return;
            };
            if let Some(prev) = timers.insert(session_id.clone(), timer_token.clone()) {
                prev.cancel();
            }
        }
        let extractor = Arc::clone(self);
        tokio::spawn(async move {
            extractor
                .run_after_delay(state, actor, mem_settings, &timer_token)
                .await;
            if let Ok(mut timers) = extractor.pending_timers.lock()
                && timers
                    .get(&session_id)
                    .is_some_and(|current| Arc::ptr_eq(current, &timer_token))
            {
                timers.remove(&session_id);
            }
        });
    }

    async fn run_after_delay(
        &self,
        state: Arc<Sessions>,
        actor: Arc<SessionActor>,
        initial_settings: MemorySettings,
        timer_token: &CancellationToken,
    ) {
        let session_id = actor.session.id().clone();
        let delay_secs = initial_settings.idle_after_s.get();
        if delay_secs > 0 {
            tokio::select! {
                () = tokio::time::sleep(Duration::from_secs(delay_secs)) => {}
                () = timer_token.cancelled() => return,
            }
        } else {
            // Yield so TurnCompleted is always observed before extraction begins.
            tokio::task::yield_now().await;
            if timer_token.is_cancelled() {
                return;
            }
        }

        if timer_token.is_cancelled() || state.shutdown.is_cancelled() {
            return;
        }

        // Verify session is still idle (no running turn).
        if let Ok(Some(turn_id)) = actor.session.active_turn()
            && actor
                .session
                .turn(&turn_id)
                .ok()
                .flatten()
                .is_some_and(|turn| !turn.is_terminal())
        {
            return;
        }

        let settings = state.settings_snapshot();
        let mem_settings = settings.memory.clone().unwrap_or_default();
        if !mem_settings.enabled {
            return;
        }

        let Ok(items) = actor.session.items() else {
            return;
        };
        let user_dir = state.profile_root.memory_dir();
        let ws_dir = ProfileRoot::workspace_local(actor.session.workspace().root()).memory_dir();
        if !has_new_user_messages(&ws_dir, &session_id, &items) {
            return;
        }

        let Some(raw_primary) = mem_settings.model.or(settings.summary_model) else {
            state.log.log(
                "memory_extraction_skipped",
                json!({ "session_id": session_id.as_str(), "reason": "no_background_model" }),
            );
            let _ = state.audit.append(AuditRecord::new(
                AuditKind::Memory,
                json!({
                    "session_id": session_id.as_str(),
                    "status": "skipped_no_model",
                }),
            ));
            return;
        };

        let primary_model = match resolve_bg_model(&state, raw_primary).await {
            Ok(model) => model,
            Err(reason) => {
                state.log.log(
                    "memory_extraction_skipped",
                    json!({ "session_id": session_id.as_str(), "reason": reason }),
                );
                let _ = state.audit.append(AuditRecord::new(
                    AuditKind::Memory,
                    json!({
                        "session_id": session_id.as_str(),
                        "status": "skipped_error",
                    }),
                ));
                return;
            }
        };

        let fallback_model = match mem_settings.fallback_model {
            Some(fb) => resolve_bg_model(&state, fb).await.ok(),
            None => None,
        };

        match extract_session_memories(
            &session_id,
            &user_dir,
            &ws_dir,
            &items,
            state.gateway.as_ref(),
            &primary_model,
            fallback_model.as_ref(),
            &self.scope_locks,
            actor.session.is_background(),
            timer_token,
        )
        .await
        {
            Ok(ExtractionOutcome::NoNewMessages) => {}
            Ok(ExtractionOutcome::Applied(report)) => {
                for update in &report.updates {
                    if let SessionUpdate::MemoryUpdated {
                        memory_id,
                        scope,
                        action,
                        is_new,
                        batch_id,
                    } = update
                    {
                        let _ = actor
                            .session
                            .emit_memory_updated(
                                memory_id.clone(),
                                *scope,
                                *action,
                                *is_new,
                                batch_id.clone(),
                            )
                            .await;
                    }
                }
                if !report.updates.is_empty() {
                    actor.index_now().await;
                }
                state.log.log(
                    "memory_extraction_completed",
                    json!({
                        "session_id": session_id.as_str(),
                        "added": report.added_count,
                        "merged": report.merged_count,
                        "conflicts": report.conflicts,
                        "used_fallback": report.used_fallback,
                        "cursor_seq": report.cursor_seq,
                    }),
                );
                let _ = state.audit.append(AuditRecord::new(
                    AuditKind::Memory,
                    json!({
                        "session_id": session_id.as_str(),
                        "status": "completed",
                        "added": report.added_count,
                        "merged": report.merged_count,
                        "conflicts": report.conflicts,
                        "used_fallback": report.used_fallback,
                    }),
                ));
            }
            Err(error) => {
                state.log.log(
                    "memory_extraction_failed",
                    json!({
                        "session_id": session_id.as_str(),
                        "error": error,
                    }),
                );
                let _ = state.audit.append(AuditRecord::new(
                    AuditKind::Memory,
                    json!({
                        "session_id": session_id.as_str(),
                        "status": "skipped_error",
                    }),
                ));
            }
        }
    }
}

async fn resolve_bg_model(state: &Models, model: ModelRef) -> Result<ModelRef, String> {
    if !model.is_auto() {
        return Ok(model);
    }
    let resolved = state
        .gateway
        .resolve_auto(AutoResolveInput {
            caller: windagent_gateway::AutoCaller::Main,
            user_prompt: "Extract durable user preferences and conventions.".to_string(),
            context_summary: String::new(),
            has_tools: false,
            estimated_tokens: 1000,
        })
        .await
        .map_err(|error| error.to_string())?;
    Ok(resolved.chosen)
}

pub(crate) fn workspace_memory_dir(
    state: &Sessions,
    workspace_id: &WorkspaceId,
) -> Option<PathBuf> {
    if let Some(actor) = state.workspace(workspace_id) {
        return Some(ProfileRoot::workspace_local(actor.workspace.root()).memory_dir());
    }
    state
        .record(workspace_id)
        .map(|record| ProfileRoot::workspace_local(Path::new(&record.root)).memory_dir())
}

pub(crate) fn resolve_scope_dir(
    state: &Sessions,
    scope: MemoryScope,
    workspace_id: Option<&WorkspaceId>,
) -> Result<PathBuf, ErrorCode> {
    match scope {
        MemoryScope::User => Ok(state.profile_root.memory_dir()),
        MemoryScope::Workspace => {
            let Some(ws_id) = workspace_id else {
                return Err(ErrorCode::InvalidParams);
            };
            workspace_memory_dir(state, ws_id).ok_or(ErrorCode::NotFound)
        }
    }
}

pub(crate) async fn notify_memory_updated(
    state: &Arc<Sessions>,
    scope: MemoryScope,
    workspace_id: Option<&WorkspaceId>,
    memory_id: &str,
    action: MemoryAction,
    is_new: bool,
    batch_id: Option<String>,
) {
    let sessions: Vec<Arc<SessionActor>> = state
        .sessions
        .read()
        .map(|map| map.values().cloned().collect())
        .unwrap_or_default();
    for actor in sessions {
        let matches = match scope {
            MemoryScope::User => true,
            MemoryScope::Workspace => workspace_id.is_some_and(|id| &actor.workspace_id == id),
        };
        if !matches {
            continue;
        }
        let _ = actor
            .session
            .emit_memory_updated(
                memory_id.to_string(),
                scope,
                action,
                is_new,
                batch_id.clone(),
            )
            .await;
        actor.index_now().await;
    }
}
