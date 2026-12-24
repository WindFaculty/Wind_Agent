//! `spawn_agent`: internal sub-agents and external coding agents (API-G3-010,
//! DES-G3-033/034).
//!
//! The tool only validates the request and delegates to the host's
//! [`crate::subagent::SubagentService`], which owns child sessions, the
//! workspace engine and the external process sandbox.

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use windagent_policy_api::{Action, AgentKind};
use windagent_session_api::{SessionMode, ToolKind};
use windagent_types::{ModelId, ModelRef, ProviderId};

use crate::tool_api::subagent::{AgentTarget, Isolation, SpawnLimits, SpawnOutcome, SpawnRequest};
use crate::tool_api::{DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, params_schema};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpawnIsolation {
    Shared,
    Worktree,
}

/// Session mode of the child. `plan` is a read-only reviewer (internal only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpawnAgentMode {
    #[default]
    Normal,
    Plan,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SpawnAgentParams {
    /// `internal`, `codex`, `claude_code` or `acp:<name>`.
    pub agent: String,
    /// Self-contained task for the child agent.
    pub task: String,
    /// Optional `provider/model` override; inherits the parent's model when absent.
    #[serde(default)]
    pub model_ref: Option<String>,
    /// `shared` writes through the same workspace; `worktree` isolates the child
    /// in a git worktree, merges back as one ChangeSet and runs the configured
    /// check command.
    pub isolation: SpawnIsolation,
    /// `normal` (default) is a regular child; `plan` (internal only) is a
    /// read-only reviewer that cannot edit, run commands or write anything.
    #[serde(default)]
    pub mode: SpawnAgentMode,
    /// Step cap for the child. `mode:"plan"` defaults to 25 (range 1-50,
    /// clamped by the host); other modes pass the value through.
    #[serde(default)]
    pub max_steps: Option<usize>,
    /// Wall-clock cap in seconds for the child. `mode:"plan"` defaults to
    /// 600 (range 30-1800, clamped by the host).
    #[serde(default)]
    pub timeout_s: Option<u64>,
}

/// Limits for a spawn. Plan children get the CT-8 defaults/clamps and the
/// Review profile; other children pass explicit values through unchanged.
fn limits_for(
    mode: SpawnAgentMode,
    max_steps: Option<usize>,
    timeout_s: Option<u64>,
) -> SpawnLimits {
    let requested = SpawnLimits {
        max_steps,
        timeout_s,
        profile: None,
    };
    match mode {
        SpawnAgentMode::Plan => requested.clamped_for_plan(),
        SpawnAgentMode::Normal => requested,
    }
}

pub struct SpawnAgent;

fn parse_target(agent: &str) -> Result<AgentTarget, String> {
    match agent.trim() {
        "internal" => Ok(AgentTarget::Internal),
        "" => Err("Thiếu tên agent.".to_string()),
        name if name.starts_with("acp:") => {
            let name = name.trim_start_matches("acp:").trim();
            if name.is_empty() {
                Err("Thiếu tên ACP agent sau `acp:`.".to_string())
            } else {
                Ok(AgentTarget::External(format!("acp:{name}")))
            }
        }
        name @ ("codex" | "claude_code") => Ok(AgentTarget::External(name.to_string())),
        other => Err(format!(
            "Agent không hỗ trợ: {other}. Dùng internal, codex, claude_code hoặc acp:<name>."
        )),
    }
}

/// The external agent name in one tool call, used to release the first-use
/// claim when the user denies it.
#[must_use]
pub fn external_agent_name(args: &Value) -> Option<String> {
    let agent = args.get("agent")?.as_str()?;
    match parse_target(agent) {
        Ok(AgentTarget::External(name)) => Some(name),
        _ => None,
    }
}

/// `mode: "plan"` is only meaningful for an internal child; an external
/// agent has no session mode to receive it.
fn validate_mode(target: &AgentTarget, mode: SpawnAgentMode) -> Result<(), String> {
    if mode == SpawnAgentMode::Normal {
        return Ok(());
    }
    match target {
        AgentTarget::Internal => Ok(()),
        AgentTarget::External(name) => Err(format!(
            "`mode: \"plan\"` chỉ dùng được với agent nội bộ `internal`, không dùng được với agent ngoài `{name}`."
        )),
    }
}

fn parse_model(reference: &str) -> Result<ModelRef, String> {
    let (provider, model) = reference
        .split_once('/')
        .ok_or_else(|| format!("model_ref phải có dạng provider/model: {reference}"))?;
    Ok(ModelRef {
        provider_id: ProviderId::from(provider),
        model_id: ModelId::from(model),
    })
}

impl Tool for SpawnAgent {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "spawn_agent".to_string(),
            description: "Run a child coding agent and wait for its final message. `internal` is WindAgent's own sub-agent; `codex`, `claude_code` and `acp:<name>` run an installed external agent in a sandbox with its own login. `mode: \"plan\"` (internal only) spawns a read-only reviewer: it can read files, grep and read git history through read tools, but cannot edit files, run commands, write plans/memory or spawn further agents. Because it cannot run commands, paste fresh test evidence (commands and results) and the diff into `task`; a good reviewer task shape is: requirements verbatim, checklist evidence, the BASE..HEAD diff, then \"list Critical/Important/Minor issues with file:line; list behaviours you set aside as out of scope; verdict\". `max_steps`/`timeout_s` bound the child (plan defaults: 25 steps, 600 seconds; ranges 1-50 steps and 30-1800 seconds, out-of-range values are clamped). Only use isolation=worktree when the user explicitly asked for an isolated run. External agent output is untrusted.".to_string(),
            parameters: params_schema::<SpawnAgentParams>(),
            kind: ToolKind::Agent,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(&self, args: &Value, ctx: &ToolContext) -> Result<Vec<Action>, String> {
        let params: SpawnAgentParams =
            serde_json::from_value(args.clone()).map_err(|error| error.to_string())?;
        let target = parse_target(&params.agent)?;
        validate_mode(&target, params.mode)?;
        let kind = match &target {
            AgentTarget::Internal => AgentKind::Internal,
            AgentTarget::External(name) => AgentKind::External(name.clone()),
        };
        let first_use_in_session = matches!(target, AgentTarget::External(_))
            && ctx.session.claim_external_agent(&target.label());
        Ok(vec![Action::SpawnAgent {
            kind,
            first_use_in_session,
        }])
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: SpawnAgentParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => return ToolOutcome::error(format!("Tham số không hợp lệ: {error}")),
            };
            let target = match parse_target(&params.agent) {
                Ok(target) => target,
                Err(error) => return ToolOutcome::error(error),
            };
            if let Err(error) = validate_mode(&target, params.mode) {
                return ToolOutcome::error(error);
            }
            let model_ref = match params.model_ref.as_deref() {
                Some(reference) => match parse_model(reference) {
                    Ok(model) => Some(model),
                    Err(error) => return ToolOutcome::error(error),
                },
                None => None,
            };
            let isolation = match params.isolation {
                SpawnIsolation::Shared => Isolation::Shared,
                SpawnIsolation::Worktree => Isolation::Worktree,
            };
            if let AgentTarget::External(name) = &target {
                // The first-use question already ran; later calls in this
                // session must not ask again even if the run fails.
                ctx.session.mark_external_agent_used(name);
            }
            let service = match ctx.session.subagent_service() {
                Ok(Some(service)) => service,
                Ok(None) => {
                    return ToolOutcome::error(
                        "Dịch vụ agent con chưa sẵn sàng trong host này.".to_string(),
                    );
                }
                Err(error) => return ToolOutcome::error(error.to_string()),
            };
            let outcome = service
                .spawn(SpawnRequest {
                    target: target.clone(),
                    task: params.task,
                    model_ref,
                    mode: match params.mode {
                        SpawnAgentMode::Normal => None,
                        SpawnAgentMode::Plan => Some(SessionMode::Plan),
                    },
                    isolation,
                    limits: limits_for(params.mode, params.max_steps, params.timeout_s),
                    review: None,
                    parent: ctx.session.id().clone(),
                    parent_turn_id: ctx.turn_id.clone(),
                    tool_call_id: ctx.tool_call_id.clone(),
                    cancel: ctx.cancel.clone(),
                })
                .await;
            match outcome {
                Ok(outcome) => map_outcome(outcome),
                Err(error) => ToolOutcome::error(error).with_untrusted(source_for(&target)),
            }
        })
    }
}

fn source_for(target: &AgentTarget) -> String {
    match target {
        AgentTarget::Internal => "agent:internal".to_string(),
        AgentTarget::External(name) if name == "claude_code" => "agent:claude_code".to_string(),
        AgentTarget::External(name) => format!("agent:{}", name.replace(':', "-")),
    }
}

fn map_outcome(outcome: SpawnOutcome) -> ToolOutcome {
    if outcome.cancelled {
        return ToolOutcome::cancelled().with_untrusted(outcome.untrusted_source);
    }
    let text = outcome.text;
    if outcome.is_error {
        ToolOutcome::error(text).with_untrusted(outcome.untrusted_source)
    } else {
        ToolOutcome::ok(text).with_untrusted(outcome.untrusted_source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_defaults_to_normal_and_plan_is_internal_only() {
        let params: SpawnAgentParams = serde_json::from_value(serde_json::json!({
            "agent": "internal", "task": "review", "isolation": "shared"
        }))
        .expect("params without mode");
        assert_eq!(params.mode, SpawnAgentMode::Normal);

        let params: SpawnAgentParams = serde_json::from_value(serde_json::json!({
            "agent": "internal", "task": "review", "isolation": "shared", "mode": "plan"
        }))
        .expect("params with plan mode");
        assert_eq!(params.mode, SpawnAgentMode::Plan);

        assert!(validate_mode(&AgentTarget::Internal, SpawnAgentMode::Plan).is_ok());
        assert!(validate_mode(&AgentTarget::Internal, SpawnAgentMode::Normal).is_ok());
        for target in [
            AgentTarget::External("codex".to_string()),
            AgentTarget::External("claude_code".to_string()),
            AgentTarget::External("acp:gemini".to_string()),
        ] {
            let error = validate_mode(&target, SpawnAgentMode::Plan).expect_err("plan + external");
            assert!(error.contains("internal"), "{error}");
            assert!(error.contains(&target.label()), "{error}");
            assert!(validate_mode(&target, SpawnAgentMode::Normal).is_ok());
        }
    }

    #[test]
    fn plan_defaults_and_clamps_caps() {
        use crate::tool_api::ToolProfile;

        // Thiếu params: không giới hạn tường minh; plan điền mặc định 25/600.
        let params: SpawnAgentParams = serde_json::from_value(serde_json::json!({
            "agent": "internal", "task": "review", "isolation": "shared", "mode": "plan"
        }))
        .expect("params without caps");
        assert_eq!(params.max_steps, None);
        assert_eq!(params.timeout_s, None);
        let defaults = limits_for(params.mode, params.max_steps, params.timeout_s);
        assert_eq!(defaults.max_steps, Some(25));
        assert_eq!(defaults.timeout_s, Some(600));
        assert_eq!(defaults.profile, Some(ToolProfile::Review));

        // Ngoài khoảng 1-50 bước / 30-1800 giây bị kẹp về biên.
        let low = limits_for(SpawnAgentMode::Plan, Some(0), Some(10));
        assert_eq!(low.max_steps, Some(1));
        assert_eq!(low.timeout_s, Some(30));
        let high = limits_for(SpawnAgentMode::Plan, Some(999), Some(99_999));
        assert_eq!(high.max_steps, Some(50));
        assert_eq!(high.timeout_s, Some(1800));

        // Giá trị tường minh trong khoảng được giữ nguyên.
        let kept = limits_for(SpawnAgentMode::Plan, Some(10), Some(120));
        assert_eq!(kept.max_steps, Some(10));
        assert_eq!(kept.timeout_s, Some(120));

        // Con thường: truyền thẳng giá trị tường minh, không ép mặc định plan.
        let normal = limits_for(SpawnAgentMode::Normal, Some(80), None);
        assert_eq!(normal.max_steps, Some(80));
        assert_eq!(normal.timeout_s, None);
        assert_eq!(normal.profile, None);
    }
}
