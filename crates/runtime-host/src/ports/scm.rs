//! The host side of the Git/worktree domain.

use std::path::Path;
use std::pin::pin;

use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;
use windagent_agent::wire::WireCode as _;
use windagent_gateway::{GatewayError, Message, ModelEvent, ModelRequest, Part, Role, ToolChoice};
use windagent_policy::GitGuard;
use windagent_scm::ai::{CatalogChoice, git_guard_paths};
use windagent_scm::{GitError, ModelCall, ModelFailure, ScmConfig, ScmHost};
use windagent_setting_api::HostSettings;
use windagent_types::{ErrorCode, ModelRef};

use crate::base::Base;
use crate::models::Models;

fn config_from(settings: &HostSettings) -> ScmConfig {
    ScmConfig {
        command_timeout_s: settings.command_timeout_s.get(),
        git_ai: settings.effective_git_ai_settings(),
        disabled_models: settings.disabled_models.clone(),
        default_model: settings.default_model.clone(),
    }
}

impl ScmHost for Models {
    fn config(&self) -> ScmConfig {
        config_from(&self.settings_snapshot())
    }

    fn validate_model<'a>(&'a self, model: &'a ModelRef) -> BoxFuture<'a, Result<(), ErrorCode>> {
        Box::pin(crate::models::validate_model(self, model))
    }

    fn catalog_choices(&self) -> BoxFuture<'_, Vec<CatalogChoice>> {
        Box::pin(async move {
            self.gateway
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
                .collect()
        })
    }

    fn complete<'a>(
        &'a self,
        call: ModelCall,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<String, ModelFailure>> {
        Box::pin(async move {
            let request = ModelRequest {
                call_id: windagent_types::CallId::from(format!("git-ai-{}", uuid::Uuid::new_v4())),
                model: call.model,
                system: call.system,
                messages: vec![Message {
                    role: Role::User,
                    parts: vec![Part::Text(call.prompt)],
                }],
                tools: Vec::new(),
                tool_choice: ToolChoice::None,
                max_output_tokens: Some(call.max_output_tokens),
                temperature: Some(0.2),
                reasoning_effort: None,
                stop: Vec::new(),
                background: call.background,
                spend_scope: None,
                budget_exemptions: Vec::new(),
            };
            let work = async {
                let mut stream = pin!(self.gateway.stream(request, cancel.clone()));
                let mut text = String::new();
                while let Some(item) = stream.next().await {
                    match item {
                        Ok(ModelEvent::TextDelta(delta)) => text.push_str(&delta),
                        Ok(_) => {}
                        Err(error) => return Err(error),
                    }
                }
                Ok::<_, GatewayError>(text)
            };
            work.await.map_err(|error| {
                let code = error.error_code();
                let message = match error {
                    GatewayError::Cancelled => "Đã huỷ gọi model.".to_string(),
                    other => format!("Model Git AI lỗi: {other}"),
                };
                ModelFailure { code, message }
            })
        })
    }
}

/// The Git command timeout from the host settings, clamped like before.
pub(crate) fn git_timeout_s(state: &Base) -> u64 {
    state
        .settings_snapshot()
        .command_timeout_s
        .get()
        .clamp(1, 1800)
}

pub(crate) fn require_git_ai_enabled(settings: &HostSettings) -> Result<(), GitError> {
    windagent_scm::ai::require_git_ai_enabled(&config_from(settings))
}

pub(crate) async fn resolve_git_ai_model(
    state: &Models,
    settings: &HostSettings,
    explicit: Option<&ModelRef>,
) -> Result<ModelRef, GitError> {
    windagent_scm::ai::resolve_git_ai_model(state, &config_from(settings), explicit).await
}

/// Applies a session-scoped Git guard rule set (`HookFix` for PH19 AI Git
/// sessions, `CompanyWorker` for company workers) plus the explicit
/// `git commit` / `git push` deny prefixes (same rules as TASK-ORCH-019).
pub(crate) async fn apply_git_guard(
    session: &windagent_agent::Session,
    root: &Path,
    timeout_s: u64,
    guard: GitGuard,
) {
    let guard_paths = git_guard_paths(root, timeout_s).await;
    if let Ok(mut rules) = session.rules() {
        rules.git_guard = guard;
        rules.git_guard_paths = guard_paths;
        for prefix in ["git commit", "git push"] {
            if !rules
                .deny_command_prefixes
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(prefix))
            {
                rules.deny_command_prefixes.push(prefix.to_string());
            }
        }
        let _ = session.set_rules(rules);
    }
}

pub(crate) mod ops {
    use std::sync::Arc;

    use windagent_scm::{
        CiFailures, CiLog, Commit, Continue, GeneratedCommit, GeneratedPr, GitError,
    };
    use windagent_scm::{Push, Scm, Status, ai, ci};
    use windagent_scm_api::GitPushMode;
    use windagent_types::ModelRef;
    use windagent_workspace::Workspace;

    use super::{Base, Models, git_timeout_s};

    pub(crate) async fn status(service: &Scm, base: &Base, workspace: &Arc<Workspace>) -> Status {
        let timeout_s = git_timeout_s(base);
        windagent_scm::status(
            service,
            workspace.id().clone(),
            workspace.display_root(),
            timeout_s,
        )
        .await
    }

    pub(crate) async fn commit(
        service: &Scm,
        base: &Base,
        workspace: &Arc<Workspace>,
        message: &str,
    ) -> Result<Commit, GitError> {
        let timeout_s = git_timeout_s(base);
        windagent_scm::commit(service, workspace.display_root(), message, timeout_s).await
    }

    pub(crate) async fn push(
        service: &Scm,
        base: &Base,
        workspace: &Arc<Workspace>,
        mode: GitPushMode,
        confirm: bool,
    ) -> Result<Push, GitError> {
        let timeout_s = git_timeout_s(base);
        windagent_scm::push(service, workspace.display_root(), mode, confirm, timeout_s).await
    }

    pub(crate) async fn continue_operation(
        service: &Scm,
        base: &Base,
        workspace: &Arc<Workspace>,
    ) -> Result<Continue, GitError> {
        let timeout_s = git_timeout_s(base);
        windagent_scm::continue_operation(
            service,
            workspace.id().clone(),
            workspace.display_root(),
            timeout_s,
        )
        .await
    }

    pub(crate) async fn generate_commit(
        models: &Models,
        workspace: &Arc<Workspace>,
        template: Option<String>,
        model_ref: Option<&ModelRef>,
    ) -> Result<GeneratedCommit, GitError> {
        ai::generate_commit(models, workspace.display_root(), template, model_ref).await
    }

    pub(crate) async fn generate_pr(
        models: &Models,
        workspace: &Arc<Workspace>,
        base: &str,
        current_title: Option<String>,
        current_body: Option<String>,
        template: Option<String>,
        model_ref: Option<&ModelRef>,
    ) -> Result<GeneratedPr, GitError> {
        ai::generate_pr(
            models,
            workspace.display_root(),
            base,
            current_title,
            current_body,
            template,
            model_ref,
        )
        .await
    }

    pub(crate) async fn ci_failures(
        base: &Base,
        workspace: &Arc<Workspace>,
        limit: Option<u32>,
    ) -> CiFailures {
        let timeout_s = git_timeout_s(base);
        let root = workspace.display_root();
        let branch = windagent_scm::current_branch(root, timeout_s).await;
        let limit = limit.unwrap_or(10);
        ci::ci_failures(root, branch.as_deref(), limit, timeout_s).await
    }

    pub(crate) async fn ci_log(
        base: &Base,
        workspace: &Arc<Workspace>,
        run_id: &str,
    ) -> Result<CiLog, GitError> {
        let timeout_s = git_timeout_s(base);
        ci::ci_log(workspace.display_root(), run_id, timeout_s).await
    }
}
