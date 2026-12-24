//! `repo_map`: ranked signature map on demand (M4 P1.3, A1 §3.6).
//!
//! Recomputes the workspace map freshly on every call (so edits since the
//! turn snapshot show up) while the system-prompt segment stays the turn
//! snapshot. Defaults: query = the pinned task text, budget = the session
//! policy's `repo_map_tokens` (autonomous default 2,000). Autonomous-only:
//! the tool is hidden from interactive profiles and refused outside
//! Autonomous sessions, mirroring `submit`.

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use windagent_policy_api::Action;
use windagent_session_api::{SessionMode, ToolKind};
use windagent_workspace_api::RepoMapOptions;

use windagent_agent_api::tool::{
    DefaultPolicy, FileActionKind, Tool, ToolContext, ToolManifest, ToolOutcome, ToolSummary,
    file_action, params_schema,
};

/// Default token budget when the session policy carries none (autonomous
/// sessions resolve 2,000 from `ContextPolicy`; this is the floor).
pub const DEFAULT_MAX_TOKENS: u64 = 2_000;
/// Hard cap for an explicit `max_tokens` (the loop's inline limit would
/// otherwise truncate the footer away; the rendered text sets its own limit).
pub const MAX_MAX_TOKENS: u64 = 8_000;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RepoMapParams {
    /// Identifiers to rank by; defaults to the task text of this session.
    #[serde(default)]
    pub query: Option<String>,
    /// Optional workspace path (file or directory) narrowing the map.
    #[serde(default)]
    pub path: Option<String>,
    /// Token budget override (default: session policy, else 2,000; max 8,000).
    #[serde(default)]
    pub max_tokens: Option<u64>,
}

pub struct RepoMapTool;

impl Tool for RepoMapTool {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "repo_map".to_string(),
            description: "Show a ranked, budgeted map of the repository: paths, line counts and top-level signatures, ranked by identifiers in query (defaults to the task text). Use it once at the start, and again with a narrower query, instead of shell find/grep. Signatures only: never edit from the map; read_file the exact range.".to_string(),
            parameters: params_schema::<RepoMapParams>(),
            kind: ToolKind::Read,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(&self, args: &Value, ctx: &ToolContext) -> Result<Vec<Action>, String> {
        let params: RepoMapParams =
            serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
        let path = params
            .path
            .as_deref()
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(|path| normalize_vm_path(ctx, path))
            .unwrap_or_else(|| ".".to_string());
        Ok(vec![file_action(
            &*ctx.workspace,
            &path,
            FileActionKind::Read,
        )?])
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: RepoMapParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => {
                    return ToolOutcome::error(format!(
                        "Invalid parameters: {error}. repo_map takes \
                         {{\"query\"?: string, \"path\"?: string, \"max_tokens\"?: number}}."
                    ));
                }
            };
            let mode = match ctx.session.mode() {
                Ok(mode) => mode,
                Err(error) => {
                    return ToolOutcome::error(format!("Cannot read session mode: {error}"));
                }
            };
            if mode != SessionMode::Autonomous {
                return ToolOutcome::error(
                    "repo_map is only available in an Autonomous session; \
                     use list_dir/glob/grep to orient in this session instead.",
                );
            }
            let items = match ctx.session.items() {
                Ok(items) => items,
                Err(error) => {
                    return ToolOutcome::error(format!("Cannot read session history: {error}"));
                }
            };
            let query = params
                .query
                .filter(|query| !query.trim().is_empty())
                .unwrap_or_else(|| {
                    windagent_agent_context::window::pinned_state(&items)
                        .task
                        .unwrap_or_default()
                });

            let prefix = match params
                .path
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty())
            {
                None | Some(".") => None,
                Some(raw) => {
                    let normalized = normalize_vm_path(ctx, raw);
                    match ctx.resolve(&normalized) {
                        Ok(resolved) if resolved.display.is_empty() => None,
                        Ok(resolved) => Some(resolved.display),
                        Err(error) => {
                            return ToolOutcome::error(format!(
                                "repo_map path `{raw}` is invalid: {error}. \
                                 Pass a workspace-relative file or directory path, \
                                 or omit `path` to map the whole workspace."
                            ));
                        }
                    }
                }
            };

            let policy_tokens = ctx
                .session
                .context_policy()
                .map_or(0, |policy| policy.repo_map_tokens);
            let budget_tokens = params
                .max_tokens
                .unwrap_or(if policy_tokens > 0 {
                    policy_tokens
                } else {
                    DEFAULT_MAX_TOKENS
                })
                .clamp(1, MAX_MAX_TOKENS);

            let (already_read, edited) = windagent_agent_api::item::repo_map_marker_paths(&items);
            let map = match ctx.workspace.as_ref().repo_map(&RepoMapOptions {
                query: &query,
                budget_tokens,
                path_prefix: prefix.as_deref(),
                already_read: &already_read,
                edited: &edited,
            }) {
                Ok(map) => map,
                Err(error) => {
                    return ToolOutcome::error(format!(
                        "Cannot build the repository map: {error}. \
                         Retry with a `path` narrowing the workspace, \
                         or use list_dir/glob instead."
                    ));
                }
            };

            // +1 KiB cho khung <untrusted> vòng ngoài mà loop bọc thêm, để
            // fit_inline không cắt mất footer của bản đồ đã vừa ngân sách.
            let mut outcome =
                ToolOutcome::ok(map.text.clone()).with_inline_limit(map.text.len() + 1024);
            outcome.summary = Some(ToolSummary {
                target: format!(
                    "repo_map: {} shown, {} omitted",
                    map.shown_files, map.omitted_files
                ),
                exit_code: None,
                total_bytes: map.text.len() as u64,
                omitted_bytes: 0,
                artifact: None,
            });
            outcome
        })
    }
}

/// VM sessions address the workspace as `/tmp/work/...`; map that prefix to a
/// host-relative path before resolving (mirrors `workspace_args` for the
/// other read tools, kept local because `tools/mod.rs` registration is the
/// only change this phase makes there).
fn normalize_vm_path(ctx: &ToolContext, raw: &str) -> String {
    if ctx.vm.is_none() {
        return raw.to_string();
    }
    if raw == "/tmp/work" {
        return ".".to_string();
    }
    raw.strip_prefix("/tmp/work/").unwrap_or(raw).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_agent_api::tool::{Tool, ToolRegistry};
    use windagent_toolset::BuiltinTools as _;

    #[test]
    fn manifest_schema_exposes_query_path_max_tokens() {
        let schema = RepoMapTool.manifest().parameters.clone();
        for key in ["query", "path", "max_tokens"] {
            assert!(
                schema["properties"].get(key).is_some(),
                "schema must expose `{key}`: {schema}"
            );
        }
        assert_eq!(RepoMapTool.manifest().name, "repo_map");
        assert!(
            RepoMapTool
                .manifest()
                .description
                .contains("instead of shell find/grep")
        );
    }

    #[test]
    fn registry_offers_repo_map_only_to_autonomous_profile() {
        use windagent_agent_api::tool::ToolProfile;

        let registry = ToolRegistry::m1();
        assert!(
            registry.get("repo_map").is_some(),
            "tool must be registered"
        );
        assert!(
            ToolProfile::Autonomous.allows("repo_map"),
            "autonomous profile must offer repo_map"
        );
        assert!(
            !ToolProfile::Interactive.allows("repo_map"),
            "interactive profile must hide repo_map (autonomous-only)"
        );
        assert!(
            !ToolProfile::Review.allows("repo_map"),
            "review profile must hide repo_map"
        );
        let autonomous_specs = registry.specs_for(ToolProfile::Autonomous);
        assert!(
            autonomous_specs.iter().any(|spec| spec.name == "repo_map"),
            "autonomous specs must include repo_map"
        );
        let interactive_specs = registry.specs_for(ToolProfile::Interactive);
        assert!(
            !interactive_specs.iter().any(|spec| spec.name == "repo_map"),
            "interactive specs must not include repo_map"
        );
    }
}
