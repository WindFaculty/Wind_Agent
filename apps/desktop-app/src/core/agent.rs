//! Agent workspace: sessions, messages, sub-agents, tools, logs, usage and the
//! durable event poll, over the control plane.
//!
//! Everything here is a thin pass-through to the host except one thing: the
//! session `title`/`model` the UI asks for at creation have no durable column in
//! the runtime, so this module persists them in `agent.json` beside
//! `desktop-app.json` and overlays them on the runtime's answer. That is app
//! state (a display label), not a second source of truth for the session: the
//! durable session id, state, turns, messages and usage all come from the host.
//!
//! `agent_todos_list` deliberately propagates the host's
//! `CapabilityUnsupported` refusal instead of returning `[]`: the feature's
//! Todo tab renders it as UNAVAILABLE, which is the honest reading.

use std::collections::BTreeMap;
use std::fs;

use serde::{Deserialize, Serialize};

use wind_runtime::control::{
    AgentMessagePageView, AgentSessionDetailView, AgentSessionSummaryView, AgentUsageView,
    CancelledView, DeletedView, DesktopEventView, LogEntryView, SentTurnView, SubAgentDetailView,
    SubAgentNodeView, ToolInvocationView,
};

use super::*;

/// App-owned display metadata for sessions the runtime cannot name.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
struct AgentMeta {
    #[serde(default)]
    titles: BTreeMap<String, String>,
    #[serde(default)]
    models: BTreeMap<String, String>,
}

impl AppCore {
    fn agent_meta_path(&self) -> std::path::PathBuf {
        self.app_data_dir.join("agent.json")
    }

    /// Display metadata, or the default when absent/unreadable. A corrupt file
    /// costs a title, never the session list.
    fn agent_meta(&self) -> AgentMeta {
        match fs::read_to_string(self.agent_meta_path()) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(_) => AgentMeta::default(),
        }
    }

    fn save_agent_meta(&self, meta: &AgentMeta) -> Result<(), AppError> {
        let encoded = serde_json::to_string_pretty(meta)
            .map_err(|error| AppError::State(error.to_string()))?;
        fs::write(self.agent_meta_path(), encoded)?;
        Ok(())
    }

    fn agent_client(&mut self) -> Result<&mut ControlClient<PipeTransport>, AppError> {
        self.ensure_host()?;
        self.client
            .as_mut()
            .ok_or_else(|| AppError::State("host client is not connected".to_string()))
    }

    fn overlay_summary(&self, summary: &mut AgentSessionSummaryView, meta: &AgentMeta) {
        if let Some(title) = meta.titles.get(&summary.id) {
            summary.title = title.clone();
        }
        if summary.model.is_none() {
            if let Some(model) = meta.models.get(&summary.id) {
                summary.model = Some(model.clone());
            }
        }
    }

    fn overlay_detail(
        &self,
        mut detail: AgentSessionDetailView,
        meta: &AgentMeta,
    ) -> AgentSessionDetailView {
        self.overlay_summary(&mut detail.summary, meta);
        detail
    }

    // -- reads -------------------------------------------------------------

    pub fn agent_sessions(&mut self) -> Result<Vec<AgentSessionSummaryView>, AppError> {
        let mut sessions = {
            let client = self.agent_client()?;
            client.agent_sessions_list()?
        };
        let meta = self.agent_meta();
        for summary in sessions.iter_mut() {
            self.overlay_summary(summary, &meta);
        }
        Ok(sessions)
    }

    pub fn agent_session(&mut self, session_id: &str) -> Result<AgentSessionDetailView, AppError> {
        let detail = {
            let client = self.agent_client()?;
            client.agent_session_get(session_id)?
        };
        Ok(self.overlay_detail(detail, &self.agent_meta()))
    }

    pub fn agent_messages(
        &mut self,
        session_id: &str,
        before: Option<&str>,
        limit: Option<u64>,
    ) -> Result<AgentMessagePageView, AppError> {
        let client = self.agent_client()?;
        Ok(client.agent_messages_list(session_id, before, limit)?)
    }

    pub fn agent_subagents(&mut self, session_id: &str) -> Result<Vec<SubAgentNodeView>, AppError> {
        let client = self.agent_client()?;
        Ok(client.agent_subagents_list(session_id)?)
    }

    pub fn agent_subagent(
        &mut self,
        session_id: &str,
        subagent_id: &str,
    ) -> Result<SubAgentDetailView, AppError> {
        let client = self.agent_client()?;
        Ok(client.agent_subagent_get(session_id, subagent_id)?)
    }

    pub fn agent_tools(&mut self, session_id: &str) -> Result<Vec<ToolInvocationView>, AppError> {
        let client = self.agent_client()?;
        Ok(client.agent_tools_list(session_id)?)
    }

    /// Propagates the host's `CapabilityUnsupported` refusal unchanged; there is
    /// no `TodoItem` DTO because the runtime never produces one.
    pub fn agent_todos(&mut self, session_id: &str) -> Result<serde_json::Value, AppError> {
        let client = self.agent_client()?;
        Ok(client.agent_todos_list(session_id)?)
    }

    pub fn agent_logs(
        &mut self,
        session_id: &str,
        after_seq: Option<u64>,
        limit: Option<u64>,
    ) -> Result<Vec<LogEntryView>, AppError> {
        let client = self.agent_client()?;
        Ok(client.agent_logs_list(session_id, after_seq, limit)?)
    }

    pub fn agent_usage(&mut self, session_id: &str) -> Result<AgentUsageView, AppError> {
        let client = self.agent_client()?;
        Ok(client.agent_usage_get(session_id)?)
    }

    pub fn agent_events(
        &mut self,
        session_id: &str,
        after_seq: Option<u64>,
    ) -> Result<Vec<DesktopEventView>, AppError> {
        let client = self.agent_client()?;
        Ok(client.agent_events_poll(session_id, after_seq)?)
    }

    // -- writes ------------------------------------------------------------

    /// Create a durable session. The requested `title`/`model` are persisted
    /// app-side (see the module note) and overlaid on the host's answer.
    pub fn agent_session_create(
        &mut self,
        title: Option<String>,
        model: Option<String>,
        workspace_root: Option<String>,
    ) -> Result<AgentSessionDetailView, AppError> {
        let workspace = match workspace_root {
            Some(root) => root,
            None => self.workspace_root()?,
        };
        let title = title.filter(|title| !title.trim().is_empty());
        let key = self.next_key("agent-create");
        let created = {
            let client = self.agent_client()?;
            client.agent_session_create(
                Some(&workspace),
                title.as_deref(),
                model.as_deref(),
                &key,
            )?
        };
        let session_id = created.summary.id.clone();
        if title.is_some() || model.is_some() {
            let mut meta = self.agent_meta();
            if let Some(title) = title {
                meta.titles.insert(session_id.clone(), title);
            }
            if let Some(model) = model {
                meta.models.insert(session_id.clone(), model);
            }
            self.save_agent_meta(&meta)?;
        }
        Ok(self.overlay_detail(created, &self.agent_meta()))
    }

    pub fn agent_message_send(
        &mut self,
        session_id: &str,
        text: &str,
    ) -> Result<SentTurnView, AppError> {
        let key = self.next_key("agent-send");
        let client = self.agent_client()?;
        Ok(client.agent_message_send(session_id, text, &key)?)
    }

    pub fn agent_turn_cancel(
        &mut self,
        session_id: &str,
        turn_id: Option<&str>,
    ) -> Result<CancelledView, AppError> {
        let key = self.next_key("agent-cancel");
        let client = self.agent_client()?;
        Ok(client.agent_turn_cancel(
            session_id,
            turn_id,
            Some("cancelled from the desktop agent workspace"),
            &key,
        )?)
    }

    /// Archive (soft delete) a session and forget its app-side display metadata.
    pub fn agent_session_delete(&mut self, session_id: &str) -> Result<DeletedView, AppError> {
        let key = self.next_key("agent-delete");
        let deleted = {
            let client = self.agent_client()?;
            client.agent_session_delete(session_id, &key)?
        };
        let mut meta = self.agent_meta();
        meta.titles.remove(session_id);
        meta.models.remove(session_id);
        self.save_agent_meta(&meta)?;
        Ok(deleted)
    }
}
