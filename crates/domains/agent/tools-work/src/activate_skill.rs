//! `activate_skill`: progressive-disclosure loader for enabled Agent Skills
//! and their supporting files (DES-G5-104, DES-G5-014, SEC-G5-005).

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use windagent_extension_api::SkillSource;
use windagent_session_api::{SessionUpdate, ToolKind};

use windagent_agent_api::tool::{
    DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, params_schema,
};

/// Large enough that a 32 KiB JSON-escaped chunk plus up to 100 file names and
/// `<untrusted>` wrapper usually fit without spilling; anything above still
/// spills through the loop's `fit_inline` CAS path like other tools (CT1).
const ACTIVATE_SKILL_INLINE_LIMIT: usize = 96 * 1024;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ActivateSkillParams {
    /// Exact name of an enabled skill from the skills catalog.
    pub name: String,
    /// Optional relative path to a supporting file inside the skill directory.
    #[serde(default)]
    pub path: Option<String>,
    /// Optional UTF-8 byte offset for 32 KiB chunked pagination (use `next_offset`).
    #[serde(default)]
    pub offset: Option<u64>,
}

pub struct ActivateSkill;

impl Tool for ActivateSkill {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "activate_skill".to_string(),
            description: "Load an enabled Agent Skill's SKILL.md instructions (without `path`) along with its root directory and up to 100 supporting files, or read a specific supporting text file inside that skill folder (with `path`). Text is returned in 32 KiB chunks with `next_offset` when more remains.".to_string(),
            parameters: params_schema::<ActivateSkillParams>(),
            kind: ToolKind::Read,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: ActivateSkillParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => return ToolOutcome::error(format!("Invalid parameters: {error}")),
            };
            let skill_name = params.name.trim();
            if skill_name.is_empty() {
                return ToolOutcome::error("Skill name must not be empty.");
            }
            let discovery = match ctx.session.skills() {
                Ok(discovery) => discovery,
                Err(error) => {
                    return ToolOutcome::error(format!("Failed to load skills catalog: {error}"));
                }
            };
            let Some(skill) = discovery.find_enabled(skill_name).cloned() else {
                return ToolOutcome::error(format!(
                    "Skill '{skill_name}' is not available (not found, disabled, shadowed, or invalid)."
                ));
            };
            let offset = params.offset.unwrap_or(0);
            let library = ctx.session.skill_library();
            let (mut payload, next_offset) = if let Some(path) = params.path {
                let chunk = match library.read_file(&skill, &path, offset) {
                    Ok(chunk) => chunk,
                    Err(error) => return ToolOutcome::error(error),
                };
                let payload = json!({
                    "name": skill.name,
                    "description": skill.description,
                    "path": path.trim().replace('\\', "/"),
                    "content": chunk.text,
                });
                (payload, chunk.next_offset)
            } else {
                let text = match library.read(&skill, offset) {
                    Ok(text) => text,
                    Err(error) => return ToolOutcome::error(error),
                };
                if offset == 0 {
                    ctx.emit(SessionUpdate::SkillActivated {
                        skill_name: skill.name.clone(),
                        source: skill.source,
                        path: skill.path.clone(),
                    })
                    .await;
                }
                let payload = json!({
                    "name": skill.name,
                    "description": text.description,
                    "root": text.root,
                    "body": text.body.text,
                    "files": text.files,
                    "truncated": text.truncated,
                });
                (payload, text.body.next_offset)
            };
            if let Some(next) = next_offset {
                payload["next_offset"] = json!(next);
            }
            with_skill_trust(
                ToolOutcome::ok(payload.to_string()).with_inline_limit(ACTIVATE_SKILL_INLINE_LIMIT),
                skill.source,
                &skill.name,
            )
        })
    }
}

/// Trust tier: workspace skills are repo-supplied (the real injection
/// surface), so their text stays wrapped as `<untrusted>`; bundled and
/// profile skills are returned unwrapped as instructions to follow.
fn with_skill_trust(outcome: ToolOutcome, source: SkillSource, name: &str) -> ToolOutcome {
    match source {
        SkillSource::WorkspaceAgents | SkillSource::WorkspaceClaude => {
            outcome.with_untrusted(format!("skill:{name}"))
        }
        SkillSource::Bundled | SkillSource::Profile => outcome.without_untrusted(),
    }
}
