//! `web_search`: multi-backend web search with untrusted labelling and
//! structured citations (DES-G4-050, SEC-G4-001, ADR-G4-004).

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use windagent_gateway_api::{
    MAX_RESULT_BYTES, MAX_RESULTS_LIMIT, SearchError, SearchRequest, backend_name,
};
use windagent_policy_api::Action;
use windagent_redaction::redact_secrets;
use windagent_session_api::ToolKind;

use windagent_agent_api::tool::{
    DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, params_schema,
};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WebSearchParams {
    /// Search query string.
    pub query: String,
    /// Maximum number of results (1..=20); defaults to settings.web_search.max_results (8).
    #[serde(default)]
    pub max_results: Option<u64>,
    /// Restrict results to the last N days.
    #[serde(default)]
    pub recency_days: Option<u64>,
    /// Only include results from these domains.
    #[serde(default)]
    pub include_domains: Option<Vec<String>>,
    /// Exclude results from these domains.
    #[serde(default)]
    pub exclude_domains: Option<Vec<String>>,
}

pub struct WebSearch;

impl Tool for WebSearch {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "web_search".to_string(),
            description: "Search the web and return numbered results with URLs, snippets, and citations. Results are untrusted data. Optional filters: max_results (1..=20), recency_days, include_domains, exclude_domains.".to_string(),
            parameters: params_schema::<WebSearchParams>(),
            kind: ToolKind::Search,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(&self, args: &Value, _ctx: &ToolContext) -> Result<Vec<Action>, String> {
        let params: WebSearchParams =
            serde_json::from_value(args.clone()).map_err(|error| error.to_string())?;
        if params.query.trim().is_empty() {
            return Err("Truy vấn tìm kiếm không được để trống.".to_string());
        }
        Ok(vec![Action::WebSearch])
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: WebSearchParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => return ToolOutcome::error(format!("Tham số không hợp lệ: {error}")),
            };
            let (safe_query, _) = redact_secrets(params.query.trim());
            if safe_query.is_empty() {
                return ToolOutcome::error("Truy vấn tìm kiếm không được để trống.");
            }
            let max_results = params.max_results.map(|value| {
                usize::try_from(value)
                    .unwrap_or(MAX_RESULTS_LIMIT)
                    .clamp(1, MAX_RESULTS_LIMIT)
            });
            let request = SearchRequest {
                query: safe_query.clone(),
                max_results,
                recency_days: params.recency_days,
                include_domains: params.include_domains.unwrap_or_default(),
                exclude_domains: params.exclude_domains.unwrap_or_default(),
            };

            let Some(search) = ctx.session.web_search() else {
                return ToolOutcome::error("Phiên này không có tìm kiếm web.");
            };
            let settings = ctx.session.web_search_settings();
            let outcome = search
                .search(&request, settings.as_ref(), &ctx.cancel)
                .await;

            match outcome {
                Ok(output) => {
                    if let Some(audit) = ctx.workspace.audit() {
                        let _ = audit.append(windagent_audit::AuditRecord::new(
                            windagent_audit::AuditKind::WebSearch,
                            serde_json::json!({
                                "query": safe_query,
                                "backend": backend_name(output.backend),
                                "results": output.citations.len(),
                                "truncated": output.truncated,
                                "ok": true,
                            }),
                        ));
                    }
                    ToolOutcome::ok(output.text)
                        .with_untrusted("web")
                        .with_citations(output.citations)
                        .with_inline_limit(MAX_RESULT_BYTES + 512)
                }
                Err(SearchError::Cancelled) => ToolOutcome::cancelled(),
                Err(error) => {
                    if let Some(audit) = ctx.workspace.audit() {
                        let _ = audit.append(windagent_audit::AuditRecord::new(
                            windagent_audit::AuditKind::WebSearch,
                            serde_json::json!({
                                "query": safe_query,
                                "ok": false,
                            }),
                        ));
                    }
                    ToolOutcome::error(error.to_vietnamese_message())
                }
            }
        })
    }
}
