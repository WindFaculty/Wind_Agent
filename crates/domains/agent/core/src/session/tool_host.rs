//! `Session` implementations of the narrow tool-facing traits in `tool_api`.

use std::collections::HashMap;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use windagent_desktop_api::BrowserSettings;
use windagent_extension_api::{SkillDiscovery, Skills};
use windagent_gateway_api::WebSearchSettings;
use windagent_gateway_api::{DecisionClient, ModelService, WebSearch};
use windagent_memory_api::Memories;
use windagent_policy_api::{Action, Policy, Rules};
use windagent_session_api::{SessionMode, SessionUpdate};
use windagent_types::{ModelRef, SessionId, ToolCallId, TurnId, VersionToken};
use windagent_workspace_api::ChangeSource;

use crate::session::Session;
use windagent_agent_api::error::SessionError;
use windagent_agent_api::gui_screen::GuiScreen;
use windagent_agent_api::item::Item;
use windagent_agent_api::plan::ProposedPlanRecord;
use windagent_agent_api::tool::session::{
    ApprovalGate, ApproveOutcome, CommandHost, GuiRecorder, OrchestrationHost, SessionHistory,
    SessionRecorder, SubagentHost, ToolServices, ToolSession,
};
use windagent_agent_api::tool::subagent::SubagentService;

impl SessionHistory for Session {
    fn id(&self) -> &SessionId {
        Session::id(self)
    }

    fn mode(&self) -> Result<SessionMode, SessionError> {
        Session::mode(self)
    }

    fn items(&self) -> Result<Vec<(u64, Item)>, SessionError> {
        Session::items(self)
    }

    fn title(&self) -> Result<String, SessionError> {
        Session::title(self)
    }

    fn model_ref(&self) -> Result<ModelRef, SessionError> {
        Session::model_ref(self)
    }

    fn is_background(&self) -> bool {
        Session::is_background(self)
    }

    fn is_guest_mode(&self) -> bool {
        Session::is_guest_mode(self)
    }

    fn change_source(&self) -> Result<ChangeSource, SessionError> {
        Session::change_source(self)
    }

    fn context_policy(
        &self,
    ) -> Result<windagent_agent_api::context_policy::ContextPolicy, SessionError> {
        Session::context_policy(self)
    }

    fn version(&self, display: &str) -> Option<VersionToken> {
        Session::version(self, display)
    }

    fn version_map(&self) -> HashMap<String, VersionToken> {
        Session::version_map(self)
    }
}

impl SessionRecorder for Session {
    fn emit_internal<'a>(
        &'a self,
        update: SessionUpdate,
        turn_id: Option<&'a TurnId>,
    ) -> BoxFuture<'a, Result<u64, SessionError>> {
        Box::pin(async move { Session::emit_internal(self, update, turn_id).await })
    }

    fn record_changeset<'a>(
        &'a self,
        changeset: &'a windagent_workspace_api::ChangeSet,
    ) -> BoxFuture<'a, Result<(), SessionError>> {
        Box::pin(async move { Session::record_changeset(self, changeset).await })
    }

    fn remember_version(&self, display: &str, version: &VersionToken) {
        Session::remember_version(self, display, version);
    }

    fn forget_versions(&self, paths: &[String]) {
        Session::forget_versions(self, paths.iter().map(String::as_str));
    }

    fn record_turn_plan(&self, turn_id: &TurnId, plan: ProposedPlanRecord) {
        Session::record_turn_plan(self, turn_id, plan);
    }

    fn mark_turn_write_plan_called(&self, turn_id: &TurnId) {
        Session::mark_turn_write_plan_called(self, turn_id);
    }

    fn mark_submit_review_called(&self) {
        Session::mark_submit_review_called(self);
    }

    fn request_hook_stop(&self, turn_id: &TurnId, reason: String) {
        Session::request_hook_stop(self, turn_id, reason);
    }

    fn add_code_graph_edits(&self, paths: Vec<String>) {
        Session::add_code_graph_edits(self, paths);
    }

    fn take_code_graph_edits(&self) -> Vec<String> {
        Session::take_code_graph_edits(self)
    }
}

impl ApprovalGate for Session {
    fn approve_action<'a>(
        &'a self,
        tool: &'a str,
        args: &'a Value,
        tool_call_id: &'a ToolCallId,
        turn_id: &'a TurnId,
        action: &'a Action,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ApproveOutcome, SessionError>> {
        Box::pin(async move {
            Session::approve_action(self, tool, args, tool_call_id, turn_id, action, cancel).await
        })
    }

    fn rules(&self) -> Result<Rules, SessionError> {
        Session::rules(self)
    }

    fn has_safety_guard(&self) -> bool {
        Session::safety_guard(self).is_some()
    }
}

impl CommandHost for Session {
    fn command_env(&self) -> Vec<(String, String)> {
        Session::command_env(self)
    }

    fn command_timeout_s(&self) -> u64 {
        Session::command_timeout_s(self)
    }
}

impl SubagentHost for Session {
    fn subagent_service(&self) -> Result<Option<Arc<dyn SubagentService>>, SessionError> {
        Session::subagent_service(self)
    }

    fn claim_external_agent(&self, name: &str) -> bool {
        Session::claim_external_agent(self, name)
    }

    fn mark_external_agent_used(&self, name: &str) {
        Session::mark_external_agent_used(self, name);
    }
}

impl OrchestrationHost for Session {
    fn orchestration_service(
        &self,
    ) -> Result<
        Option<Arc<dyn windagent_agent_api::orchestration::OrchestrationService>>,
        SessionError,
    > {
        Session::orchestration_service(self)
    }

    fn worker_orchestration_service(
        &self,
    ) -> Result<
        Option<Arc<dyn windagent_agent_api::orchestration::OrchestrationWorkerService>>,
        SessionError,
    > {
        Session::worker_orchestration_service(self)
    }

    fn worker_context(
        &self,
    ) -> Result<Option<windagent_agent_api::orchestration::OrchestrationWorkerContext>, SessionError>
    {
        Session::worker_context(self)
    }

    fn mark_worker_waiting(&self) {
        Session::mark_worker_waiting(self);
    }

    fn mark_worker_done_called(&self) {
        Session::mark_worker_done_called(self);
    }
}

impl ToolServices for Session {
    fn policy(&self) -> &dyn Policy {
        &*self.services.policy
    }

    fn memories(&self) -> &dyn Memories {
        &*self.services.memories
    }

    fn skill_library(&self) -> &dyn Skills {
        &*self.services.skills
    }

    fn skills(&self) -> Result<SkillDiscovery, SessionError> {
        Session::skills(self)
    }

    fn lsp_service(&self) -> Option<Arc<dyn windagent_agent_api::lsp::LspService>> {
        Session::lsp_service(self)
    }

    fn browser(&self) -> Option<Arc<dyn windagent_desktop_api::Browser>> {
        Session::browser(self)
    }

    fn browser_settings(&self) -> Option<BrowserSettings> {
        Session::browser_settings(self)
    }

    fn web_search(&self) -> Option<Arc<dyn WebSearch>> {
        Session::web_search(self)
    }

    fn browser_decision_client(&self) -> Option<Arc<dyn DecisionClient>> {
        Session::browser_decision_client(self)
    }

    fn code_graph_service(
        &self,
    ) -> Option<Arc<dyn windagent_agent_api::code_graph::CodeGraphService>> {
        Session::code_graph_service(self)
    }

    fn models(&self) -> Option<Arc<dyn ModelService>> {
        Session::models(self)
    }

    fn web_search_settings(&self) -> Option<WebSearchSettings> {
        Session::web_search_settings(self)
    }

    fn gui_driver(&self) -> Option<(String, String)> {
        Session::gui_driver(self)
    }

    fn gui_input_blocked(&self) -> Option<String> {
        Session::gui_input_blocked(self)
    }

    fn gui_screen(&self) -> &std::sync::Mutex<GuiScreen> {
        &self.gui_screen
    }

    fn gui_recorder(&self) -> Option<Arc<dyn GuiRecorder>> {
        Session::gui_recorder(self)
    }

    fn company_review_service(
        &self,
    ) -> Result<
        Option<Arc<dyn windagent_agent_api::company_review::CompanyReviewService>>,
        SessionError,
    > {
        Session::company_review_service(self)
    }
}

impl ToolSession for Session {}
