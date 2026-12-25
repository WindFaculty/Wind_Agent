//! The host side of the memory domain.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use windagent_agent::summary::collect_summary;
use windagent_agent_api::item::Item;
use windagent_audit::{AuditKind, AuditRecord};
use windagent_gateway_api::{
    AutoResolveInput, CallerKind as AutoCaller, Message, ModelGateway, ModelRequest, Part, Role,
    ToolChoice,
};
use windagent_memory::{
    FinishedSession, MemoryChange, MemoryConfig, MemoryHost, ModelCall, Said, TranscriptLine,
};
use windagent_memory_api::MemoryScope;
use windagent_session_api::ContentBlock;
use windagent_types::{ErrorCode, ModelRef, SessionId, WorkspaceId};

use crate::maintenance::{resolve_maintenance_model, run_tool_free_prompt};
use crate::vm::Machines;
use windagent_host_sessions::sessions::SessionActor;

pub struct MemoryPort(pub Arc<Machines>);

impl MemoryHost for MemoryPort {
    fn config(&self) -> MemoryConfig {
        let settings = self.0.settings_snapshot();
        let timeout = settings
            .background
            .unwrap_or_default()
            .per_run_timeout_secs
            .get()
            .clamp(10, 300);
        MemoryConfig {
            memory: settings.memory.unwrap_or_default(),
            summary_model: settings.summary_model,
            upkeep_timeout: Duration::from_secs(timeout),
        }
    }

    fn workspace_root(&self, workspace: &WorkspaceId) -> Option<PathBuf> {
        if let Some(actor) = self.0.workspace(workspace) {
            return Some(actor.workspace.root().to_path_buf());
        }
        let record = self.0.record(workspace)?;
        Some(Path::new(&record.root).to_path_buf())
    }

    fn workspaces(&self) -> Vec<(WorkspaceId, PathBuf)> {
        self.0
            .records()
            .into_iter()
            .map(|record| (record.workspace_id, PathBuf::from(record.root)))
            .collect()
    }

    fn reading_model(&self, model: ModelRef) -> BoxFuture<'_, Result<ModelRef, String>> {
        Box::pin(async move {
            if !model.is_auto() {
                return Ok(model);
            }
            let resolved = self
                .0
                .gateway
                .resolve_auto(AutoResolveInput {
                    caller: AutoCaller::Main,
                    user_prompt: "Extract durable user preferences and conventions.".to_string(),
                    context_summary: String::new(),
                    has_tools: false,
                    estimated_tokens: 1000,
                })
                .await
                .map_err(|error| error.to_string())?;
            Ok(resolved.chosen)
        })
    }

    fn complete<'a>(
        &'a self,
        call: ModelCall,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<String, String>> {
        let request = ModelRequest {
            call_id: windagent_agent_api::item::new_call_id(),
            model: call.model,
            system: call.system,
            messages: vec![Message {
                role: Role::User,
                parts: vec![Part::Text(call.prompt)],
            }],
            tools: Vec::new(),
            tool_choice: ToolChoice::None,
            max_output_tokens: Some(call.max_output_tokens),
            temperature: Some(0.0),
            reasoning_effort: None,
            stop: Vec::new(),
            background: call.background,
            spend_scope: None,
            budget_exemptions: Vec::new(),
        };
        Box::pin(collect_summary(self.0.gateway.as_ref(), request, cancel))
    }

    fn upkeep_model<'a>(
        &'a self,
        chosen: Option<&'a ModelRef>,
    ) -> BoxFuture<'a, Result<ModelRef, ErrorCode>> {
        Box::pin(resolve_maintenance_model(&self.0, chosen))
    }

    fn run_upkeep_prompt(
        &self,
        model: ModelRef,
        prompt: String,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<String, ErrorCode>> {
        Box::pin(run_tool_free_prompt(
            &self.0,
            "memory-upkeep",
            "Memory upkeep",
            model,
            prompt,
            timeout.as_secs(),
        ))
    }

    fn changed<'a>(
        &'a self,
        workspace: Option<&'a WorkspaceId>,
        change: MemoryChange,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let sessions: Vec<Arc<SessionActor>> = self
                .0
                .sessions
                .read()
                .map(|sessions| sessions.values().cloned().collect())
                .unwrap_or_default();
            for actor in sessions {
                let sees_it = match change.scope {
                    MemoryScope::User => true,
                    MemoryScope::Workspace => workspace == Some(&actor.workspace_id),
                };
                if sees_it {
                    publish(&actor, change.clone()).await;
                    actor.index_now().await;
                }
            }
        })
    }

    fn log(&self, event: &str, data: Value) {
        self.0.log.log(event, data);
    }

    fn audit(&self, data: Value) {
        let _ = self
            .0
            .audit
            .append(AuditRecord::new(AuditKind::Memory, data));
    }
}

async fn publish(actor: &SessionActor, change: MemoryChange) {
    let _ = actor
        .session
        .emit_memory_updated(
            change.memory_id,
            change.scope,
            change.action,
            change.is_new,
            change.batch_id,
        )
        .await;
}

/// A session after its turn, as memory reads it.
pub struct ReadableSession(pub Arc<SessionActor>);

impl FinishedSession for ReadableSession {
    fn id(&self) -> &SessionId {
        self.0.session.id()
    }

    fn workspace_root(&self) -> PathBuf {
        self.0.session.workspace().root().to_path_buf()
    }

    fn is_background(&self) -> bool {
        self.0.session.is_background()
    }

    fn is_idle(&self) -> bool {
        let session = &self.0.session;
        let Ok(Some(turn)) = session.active_turn() else {
            return true;
        };
        let turn = session.turn(&turn).ok().flatten();
        turn.is_none_or(|turn| turn.is_terminal())
    }

    fn transcript(&self) -> Option<Vec<TranscriptLine>> {
        let items = self.0.session.items().ok()?;
        let lines = items.into_iter().filter_map(|(seq, item)| {
            Some(TranscriptLine {
                seq,
                said: said(item)?,
            })
        });
        Some(lines.collect())
    }

    fn publish(&self, changes: Vec<MemoryChange>) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            for change in changes {
                publish(&self.0, change).await;
            }
            self.0.index_now().await;
        })
    }
}

fn said(item: Item) -> Option<Said> {
    match item {
        Item::UserMessage {
            content,
            system: false,
            ..
        } => {
            let texts: Vec<String> = content
                .into_iter()
                .filter_map(|block| match block {
                    ContentBlock::Text { text } => Some(text),
                    _ => None,
                })
                .collect();
            Some(Said::User(texts.join("\n")))
        }
        Item::AssistantMessage {
            text, tool_calls, ..
        } => Some(Said::Assistant {
            text,
            tools: tool_calls.into_iter().map(|call| call.tool).collect(),
        }),
        Item::ToolResult {
            tool,
            text,
            is_error,
            ..
        } => Some(Said::ToolResult {
            tool,
            text,
            is_error,
        }),
        _ => None,
    }
}
