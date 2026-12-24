//! Tool-facing session capabilities, split by job.

use std::collections::HashMap;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use windagent_agent_api::GuiStep;
use windagent_desktop_api::BrowserSettings;
use windagent_extension_api::{SkillDiscovery, Skills};
use windagent_gateway_api::WebSearchSettings;
use windagent_gateway_api::{DecisionClient, ModelService, WebSearch};
use windagent_memory_api::Memories;
use windagent_policy_api::{Action, Policy, Rules};
use windagent_session_api::{SessionMode, SessionUpdate};
use windagent_types::{ModelRef, SessionId, ToolCallId, TurnId, VersionToken};
use windagent_workspace_api::ChangeSource;

use crate::error::SessionError;
use crate::gui_screen::GuiScreen;
use crate::item::Item;
use crate::plan_record::ProposedPlanRecord;

use super::subagent::SubagentService;

/// Result of a per-action policy evaluation (web_fetch hops, ACP fs calls).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApproveOutcome {
    Allow,
    Deny(String),
    Cancelled,
}

/// History and configuration reads over one session.
pub trait SessionHistory {
    fn id(&self) -> &SessionId;
    fn mode(&self) -> Result<SessionMode, SessionError>;
    fn items(&self) -> Result<Vec<(u64, Item)>, SessionError>;
    fn title(&self) -> Result<String, SessionError>;
    fn model_ref(&self) -> Result<ModelRef, SessionError>;
    fn is_background(&self) -> bool;
    fn is_guest_mode(&self) -> bool;
    fn change_source(&self) -> Result<ChangeSource, SessionError>;
    fn context_policy(&self) -> Result<crate::context_policy::ContextPolicy, SessionError>;
    fn version(&self, display: &str) -> Option<VersionToken>;
    fn version_map(&self) -> HashMap<String, VersionToken>;
}

/// Session log, draft, marker and plan writes.
pub trait SessionRecorder {
    fn emit_internal<'a>(
        &'a self,
        update: SessionUpdate,
        turn_id: Option<&'a TurnId>,
    ) -> BoxFuture<'a, Result<u64, SessionError>>;
    fn record_changeset<'a>(
        &'a self,
        changeset: &'a windagent_workspace_api::ChangeSet,
    ) -> BoxFuture<'a, Result<(), SessionError>>;
    fn remember_version(&self, display: &str, version: &VersionToken);
    fn forget_versions(&self, paths: &[String]);
    fn record_turn_plan(&self, turn_id: &TurnId, plan: ProposedPlanRecord);
    fn mark_turn_write_plan_called(&self, turn_id: &TurnId);
    fn mark_submit_review_called(&self);
    fn request_hook_stop(&self, turn_id: &TurnId, reason: String);
    fn add_code_graph_edits(&self, paths: Vec<String>);
    fn take_code_graph_edits(&self) -> Vec<String>;
}

/// Policy approval and safety gate access for a tool action.
pub trait ApprovalGate {
    fn approve_action<'a>(
        &'a self,
        tool: &'a str,
        args: &'a Value,
        tool_call_id: &'a ToolCallId,
        turn_id: &'a TurnId,
        action: &'a Action,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ApproveOutcome, SessionError>>;
    fn rules(&self) -> Result<Rules, SessionError>;
    fn has_safety_guard(&self) -> bool;
}

/// Command execution environment of a session.
pub trait CommandHost {
    fn command_env(&self) -> Vec<(String, String)>;
    fn command_timeout_s(&self) -> u64;
}

/// Sub-agent service and external-agent claim markers.
pub trait SubagentHost {
    fn subagent_service(&self) -> Result<Option<Arc<dyn SubagentService>>, SessionError>;
    fn claim_external_agent(&self, name: &str) -> bool;
    fn mark_external_agent_used(&self, name: &str);
}

/// Coordinator/worker orchestration services bound to a session.
pub trait OrchestrationHost {
    fn orchestration_service(
        &self,
    ) -> Result<Option<Arc<dyn crate::orchestration::OrchestrationService>>, SessionError>;
    fn worker_orchestration_service(
        &self,
    ) -> Result<Option<Arc<dyn crate::orchestration::OrchestrationWorkerService>>, SessionError>;
    fn worker_context(
        &self,
    ) -> Result<Option<crate::orchestration::OrchestrationWorkerContext>, SessionError>;
    fn mark_worker_waiting(&self);
    fn mark_worker_done_called(&self);
}

/// Capability services attached to a session.
pub trait ToolServices {
    fn policy(&self) -> &dyn Policy;
    fn memories(&self) -> &dyn Memories;
    fn skill_library(&self) -> &dyn Skills;
    /// The skills this session may use.
    fn skills(&self) -> Result<SkillDiscovery, SessionError>;
    fn lsp_service(&self) -> Option<Arc<dyn crate::lsp::LspService>>;
    fn browser(&self) -> Option<Arc<dyn windagent_desktop_api::Browser>>;
    fn browser_settings(&self) -> Option<BrowserSettings>;
    fn web_search(&self) -> Option<Arc<dyn WebSearch>>;
    fn browser_decision_client(&self) -> Option<Arc<dyn DecisionClient>>;
    fn code_graph_service(&self) -> Option<Arc<dyn crate::code_graph::CodeGraphService>>;
    fn models(&self) -> Option<Arc<dyn ModelService>>;
    fn web_search_settings(&self) -> Option<WebSearchSettings>;
    fn gui_driver(&self) -> Option<(String, String)>;
    fn gui_input_blocked(&self) -> Option<String>;
    /// What the GUI tools last read of the desktop.
    fn gui_screen(&self) -> &std::sync::Mutex<GuiScreen>;
    /// Who keeps the log of what was done on the desktop.
    fn gui_recorder(&self) -> Option<Arc<dyn GuiRecorder>>;
    fn company_review_service(
        &self,
    ) -> Result<Option<Arc<dyn crate::company_review::CompanyReviewService>>, SessionError>;
}

/// Keeps the log of what the agent did on a desktop.
pub trait GuiRecorder: Send + Sync {
    /// Must return at once; called on the async runtime.
    fn record(&self, step: GuiStep);
}

/// Aggregate of every narrow session view a tool context can expose.
pub trait ToolSession:
    SessionHistory
    + SessionRecorder
    + ApprovalGate
    + CommandHost
    + SubagentHost
    + OrchestrationHost
    + ToolServices
    + Send
    + Sync
{
}
