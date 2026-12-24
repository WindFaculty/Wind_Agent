//! `windagent-runtime-host --mcp-orch`: the `windagent-orch` MCP server child
//! process (DOC-AUTO-005 · DES-ORCH-014, TASK-ORCH-012).
//!
//! The child speaks MCP over stdio (rmcp) and exposes exactly three tools:
//! `ask`, `note` and `done`. It reads only `WINDAGENT_ORCH_URL` (loopback HTTP)
//! and `WINDAGENT_ORCH_TOKEN` (per-dispatch bearer token) from its environment
//! and forwards every call to the host's loopback bridge. It never opens a
//! listener, reads files/DB or spawns processes.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    InitializeResult, ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig,
    Tool,
};
use rmcp::service::{RequestContext, RoleServer, serve_server};
use rmcp::{ErrorData as McpError, transport::stdio};
use serde_json::{Map, Value, json};
use windagent_agent_api::orchestration::{OrchAskParams, OrchDoneParams, OrchNoteParams};
use windagent_orchestration_api::OrchOutcome;

use crate::orchestration::tokens::WorkerToken;

const ORCH_URL_ENV: &str = "WINDAGENT_ORCH_URL";
const ORCH_TOKEN_ENV: &str = "WINDAGENT_ORCH_TOKEN";

const MAX_QUESTION_CHARS: usize = 4000;
const MAX_OPTIONS: usize = 20;
const MAX_OPTION_CHARS: usize = 200;
const MAX_NOTE_CHARS: usize = 500;
const MAX_SUMMARY_CHARS: usize = 4000;
const MAX_FILES_MODIFIED: usize = 200;
const MAX_FILE_PATH_CHARS: usize = 500;
const MAX_MCP_REQUEST_ID_CHARS: usize = 64;

const ASK_TIMEOUT: Duration = Duration::from_secs(30);
const NOTE_TIMEOUT: Duration = Duration::from_secs(30);
const DONE_TIMEOUT: Duration = Duration::from_secs(120);

/// Error returned by one bridge call: `<code>: <message>` for the MCP tool
/// result text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeCallError {
    pub code: String,
    pub message: String,
}

impl BridgeCallError {
    fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for BridgeCallError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

/// HTTP client for the host's loopback worker bridge. The token is sent only
/// in the `Authorization` header to the validated loopback URL; redirects and
/// proxies are disabled so it cannot leave loopback.
pub struct BridgeClient {
    endpoint: String,
    token: WorkerToken,
    http: reqwest::Client,
}

impl BridgeClient {
    pub fn new(endpoint: String, token: WorkerToken) -> Self {
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            endpoint,
            token,
            http,
        }
    }

    pub async fn call(
        &self,
        tool: &str,
        call_id: &str,
        arguments: Value,
    ) -> Result<Value, BridgeCallError> {
        let timeout = match tool {
            "done" => DONE_TIMEOUT,
            _ => ASK_TIMEOUT.min(NOTE_TIMEOUT),
        };
        let response = self
            .http
            .post(format!("{}/v1/worker/call", self.endpoint))
            .bearer_auth(self.token.expose())
            .timeout(timeout)
            .json(&json!({
                "tool": tool,
                "call_id": call_id,
                "arguments": arguments,
            }))
            .send()
            .await
            .map_err(|_| BridgeCallError::new("internal", "worker bridge unavailable"))?;
        let status = response.status();
        let body: Value = response.json::<Value>().await.unwrap_or(Value::Null);
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(BridgeCallError::new(
                "policy_denied",
                "invalid or revoked worker token",
            ));
        }
        if status == reqwest::StatusCode::OK {
            if body.get("ok").and_then(Value::as_bool) == Some(true) {
                return Ok(body.get("result").cloned().unwrap_or(Value::Null));
            }
            let code = body["error"]["code"]
                .as_str()
                .unwrap_or("internal")
                .to_string();
            let message = body["error"]["message"]
                .as_str()
                .unwrap_or("worker bridge error")
                .to_string();
            return Err(BridgeCallError::new(code, message));
        }
        match status {
            reqwest::StatusCode::BAD_REQUEST | reqwest::StatusCode::PAYLOAD_TOO_LARGE => Err(
                BridgeCallError::new("invalid_params", "worker bridge rejected the request"),
            ),
            _ => Err(BridgeCallError::new(
                "internal",
                "worker bridge unavailable",
            )),
        }
    }
}

/// Validates `WINDAGENT_ORCH_URL`: plain `http://` to `127.0.0.1`, `[::1]` or
/// `localhost` with an explicit port and no credentials/path/query/fragment.
/// Returns the normalized endpoint `http://<host>:<port>`.
pub(crate) fn validate_loopback_url(raw: &str) -> Result<String, String> {
    let url = url::Url::parse(raw).map_err(|_| format!("{ORCH_URL_ENV} is not a valid URL"))?;
    if url.scheme() != "http" {
        return Err(format!("{ORCH_URL_ENV} must use http on loopback"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(format!("{ORCH_URL_ENV} must not contain credentials"));
    }
    let Some(port) = url.port() else {
        return Err(format!("{ORCH_URL_ENV} must include an explicit port"));
    };
    if url.query().is_some() || url.fragment().is_some() {
        return Err(format!(
            "{ORCH_URL_ENV} must not contain a query or fragment"
        ));
    }
    let path = url.path();
    if !(path.is_empty() || path == "/") {
        return Err(format!("{ORCH_URL_ENV} must not contain a path"));
    }
    let host = match url.host() {
        Some(url::Host::Ipv4(ip)) if ip == std::net::Ipv4Addr::LOCALHOST => "127.0.0.1".to_string(),
        Some(url::Host::Ipv6(ip)) if ip == std::net::Ipv6Addr::LOCALHOST => "[::1]".to_string(),
        Some(url::Host::Domain(domain)) if domain.eq_ignore_ascii_case("localhost") => {
            "localhost".to_string()
        }
        _ => return Err(format!("{ORCH_URL_ENV} must target a loopback address")),
    };
    Ok(format!("http://{host}:{port}"))
}

/// Validates `WINDAGENT_ORCH_TOKEN` (non-empty printable ASCII, ≤256 chars).
/// Error messages never include the value.
pub(crate) fn validate_token(raw: String) -> Result<WorkerToken, String> {
    if raw.is_empty() || raw.len() > 256 || !raw.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(format!("{ORCH_TOKEN_ENV} is invalid"));
    }
    Ok(WorkerToken::from_raw(raw))
}

/// 16 CSPRNG bytes as 32 lowercase hex characters; identifies this child
/// process in `request_id` so MCP request ids restarted by a new child never
/// collide with an earlier process.
pub(crate) fn generate_nonce() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| "nonce generation failed".to_string())?;
    let mut hex = String::with_capacity(32);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    Ok(hex)
}

fn schema(value: Value) -> Arc<Map<String, Value>> {
    Arc::new(value.as_object().cloned().unwrap_or_default())
}

/// Tool catalog exposed by `tools/list`: exactly `ask`, `note`, `done`.
#[must_use]
pub fn tool_definitions() -> Vec<Tool> {
    vec![
        Tool::new(
            "ask",
            "Ask the coordinator a question (optionally with options) and then end your turn.",
            schema(json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "question": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": MAX_QUESTION_CHARS
                    },
                    "options": {
                        "type": "array",
                        "maxItems": MAX_OPTIONS,
                        "items": {
                            "type": "string",
                            "minLength": 1,
                            "maxLength": MAX_OPTION_CHARS
                        }
                    }
                },
                "required": ["question"]
            })),
        ),
        Tool::new(
            "note",
            "Record passive progress on your task (up to 500 characters; an empty note clears it). Does not wake anyone.",
            schema(json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "note": {
                        "type": "string",
                        "maxLength": MAX_NOTE_CHARS
                    }
                },
                "required": ["note"]
            })),
        ),
        Tool::new(
            "done",
            "Report the task finished exactly once (succeeded or failed) with a summary and optional modified files. If any requirement or given example is knowingly not met, start the summary with `NOT MET:` and say what is missing.",
            schema(json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "outcome": {
                        "type": "string",
                        "enum": ["succeeded", "failed"]
                    },
                    "summary": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": MAX_SUMMARY_CHARS
                    },
                    "files_modified": {
                        "type": "array",
                        "maxItems": MAX_FILES_MODIFIED,
                        "items": {
                            "type": "string",
                            "minLength": 1,
                            "maxLength": MAX_FILE_PATH_CHARS
                        }
                    }
                },
                "required": ["outcome", "summary"]
            })),
        ),
    ]
}

fn invalid(message: impl Into<String>) -> String {
    format!("invalid_params: {}", message.into())
}

fn validate_ask(params: &OrchAskParams) -> Result<(), String> {
    if params.question.trim().is_empty() {
        return Err(invalid("question must not be empty"));
    }
    if params.question.chars().count() > MAX_QUESTION_CHARS {
        return Err(invalid(format!(
            "question must be at most {MAX_QUESTION_CHARS} characters"
        )));
    }
    if let Some(options) = &params.options {
        if options.is_empty() {
            return Err(invalid("options must contain non-empty entries"));
        }
        if options.len() > MAX_OPTIONS {
            return Err(invalid(format!(
                "options must contain at most {MAX_OPTIONS} entries"
            )));
        }
        for option in options {
            if option.trim().is_empty() {
                return Err(invalid("options must contain non-empty entries"));
            }
            if option.chars().count() > MAX_OPTION_CHARS {
                return Err(invalid(format!(
                    "each option must be at most {MAX_OPTION_CHARS} characters"
                )));
            }
        }
    }
    Ok(())
}

fn validate_note(params: &OrchNoteParams) -> Result<(), String> {
    if params.note.chars().count() > MAX_NOTE_CHARS {
        return Err(invalid(format!(
            "note must be at most {MAX_NOTE_CHARS} characters"
        )));
    }
    Ok(())
}

fn validate_done(params: &OrchDoneParams) -> Result<(), String> {
    if params.summary.trim().is_empty() {
        return Err(invalid("summary must not be empty"));
    }
    if params.summary.chars().count() > MAX_SUMMARY_CHARS {
        return Err(invalid(format!(
            "summary must be at most {MAX_SUMMARY_CHARS} characters"
        )));
    }
    if params.files_modified.len() > MAX_FILES_MODIFIED {
        return Err(invalid(format!(
            "files_modified must contain at most {MAX_FILES_MODIFIED} entries"
        )));
    }
    for path in &params.files_modified {
        if path.trim().is_empty() {
            return Err(invalid("files_modified entries must not be empty"));
        }
        if path.chars().count() > MAX_FILE_PATH_CHARS {
            return Err(invalid(format!(
                "each files_modified entry must be at most {MAX_FILE_PATH_CHARS} characters"
            )));
        }
    }
    Ok(())
}

/// Child-side validation before calling the host (the host validates again).
pub(crate) fn validate_arguments(tool: &str, arguments: &Value) -> Result<(), String> {
    if !arguments.is_object() {
        return Err(invalid("arguments must be an object"));
    }
    match tool {
        "ask" => {
            let params: OrchAskParams = serde_json::from_value(arguments.clone())
                .map_err(|error| invalid(format!("invalid arguments: {error}")))?;
            validate_ask(&params)
        }
        "note" => {
            let params: OrchNoteParams = serde_json::from_value(arguments.clone())
                .map_err(|error| invalid(format!("invalid arguments: {error}")))?;
            validate_note(&params)
        }
        "done" => {
            let params: OrchDoneParams = serde_json::from_value(arguments.clone())
                .map_err(|error| invalid(format!("invalid arguments: {error}")))?;
            validate_done(&params)
        }
        other => Err(invalid(format!("unknown tool: {other}"))),
    }
}

/// The `windagent-orch` MCP server handler.
#[derive(Clone)]
pub struct OrchMcpServer {
    client: Arc<BridgeClient>,
    nonce: String,
}

impl OrchMcpServer {
    #[must_use]
    pub fn new(client: BridgeClient, nonce: String) -> Self {
        Self {
            client: Arc::new(client),
            nonce,
        }
    }

    #[must_use]
    pub fn nonce(&self) -> &str {
        &self.nonce
    }
}

impl ServerHandler for OrchMcpServer {
    fn get_info(&self) -> ServerConfig {
        let mut info = InitializeResult::new(ServerCapabilities::builder().enable_tools().build());
        info.server_info = Implementation::new("windagent-orch", env!("CARGO_PKG_VERSION"));
        info
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(tool_definitions()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let name = request.name.as_ref();
        if !matches!(name, "ask" | "note" | "done") {
            return Err(McpError::invalid_params(
                format!("unknown tool: {name}"),
                None,
            ));
        }
        let request_id = context.id.to_string();
        if request_id.is_empty() || request_id.chars().count() > MAX_MCP_REQUEST_ID_CHARS {
            return Ok(CallToolResult::error(vec![ContentBlock::text(invalid(
                "request id must be 1..=64 characters",
            ))])
            .into());
        }
        let arguments = request
            .arguments
            .map(Value::Object)
            .unwrap_or_else(|| Value::Object(Map::new()));
        if let Err(message) = validate_arguments(name, &arguments) {
            return Ok(CallToolResult::error(vec![ContentBlock::text(message)]).into());
        }
        let call_id = format!("{}:{request_id}", self.nonce);
        match self.client.call(name, &call_id, arguments).await {
            Ok(result) => {
                Ok(CallToolResult::success(vec![ContentBlock::text(result.to_string())]).into())
            }
            Err(error) => {
                Ok(CallToolResult::error(vec![ContentBlock::text(error.to_string())]).into())
            }
        }
    }
}

/// Entry point for `windagent-runtime-host --mcp-orch`.
pub async fn run() -> Result<(), String> {
    let raw_url = std::env::var(ORCH_URL_ENV).map_err(|_| format!("{ORCH_URL_ENV} is not set"))?;
    let endpoint = validate_loopback_url(&raw_url)?;
    let raw_token =
        std::env::var(ORCH_TOKEN_ENV).map_err(|_| format!("{ORCH_TOKEN_ENV} is not set"))?;
    let token = validate_token(raw_token)?;
    let nonce = generate_nonce()?;
    let server = OrchMcpServer::new(BridgeClient::new(endpoint, token), nonce);
    let running = serve_server(server, stdio())
        .await
        .map_err(|_| "MCP server failed to start".to_string())?;
    let _ = running.waiting().await;
    Ok(())
}

/// Exhaustive outcome mapping used by tests: outcome enum values accepted by
/// the `done` schema.
#[must_use]
pub fn done_outcomes() -> [OrchOutcome; 2] {
    [OrchOutcome::Succeeded, OrchOutcome::Failed]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_url_validation_accepts_only_plain_loopback_http() {
        assert_eq!(
            validate_loopback_url("http://127.0.0.1:4567").unwrap(),
            "http://127.0.0.1:4567"
        );
        assert_eq!(
            validate_loopback_url("http://localhost:9000/").unwrap(),
            "http://localhost:9000"
        );
        assert_eq!(
            validate_loopback_url("http://[::1]:1234").unwrap(),
            "http://[::1]:1234"
        );
        for bad in [
            "http://example.com:80",
            "https://127.0.0.1:443",
            "http://127.0.0.1",
            "http://127.0.0.1:80/path",
            "http://user:pass@127.0.0.1:80",
            "http://127.0.0.1:80?x=1",
            "http://127.0.0.1:80#frag",
            "not a url",
        ] {
            assert!(validate_loopback_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn token_validation_rejects_empty_and_non_printable_without_echoing_value() {
        assert!(validate_token("wao_abc".to_string()).is_ok());
        let secret = "wao_bad\nvalue";
        let error = validate_token(secret.to_string()).unwrap_err();
        assert!(!error.contains(secret), "{error}");
        assert!(validate_token(String::new()).is_err());
        assert!(validate_token("x".repeat(257)).is_err());
        assert!(validate_token("wao_has space".to_string()).is_err());
    }

    #[test]
    fn nonce_is_32_lowercase_hex_and_differs() {
        let first = generate_nonce().unwrap();
        let second = generate_nonce().unwrap();
        assert_eq!(first.len(), 32);
        assert!(
            first
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
        );
        assert_ne!(first, second);
    }

    #[test]
    fn tool_definitions_are_exactly_ask_note_done_with_strict_schemas() {
        let tools = tool_definitions();
        let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_ref()).collect();
        assert_eq!(names, vec!["ask", "note", "done"]);
        for tool in &tools {
            assert_eq!(
                tool.input_schema.get("additionalProperties"),
                Some(&Value::Bool(false)),
                "{}",
                tool.name
            );
            assert!(tool.description.is_some());
        }
        let ask = &tools[0];
        assert_eq!(ask.input_schema.get("required"), Some(&json!(["question"])));
        let done = &tools[2];
        assert_eq!(
            done.input_schema.get("required"),
            Some(&json!(["outcome", "summary"]))
        );
        assert_eq!(done_outcomes().len(), 2);
    }

    #[test]
    fn child_argument_validation_rejects_extra_fields_and_limits() {
        assert!(validate_arguments("note", &json!({ "note": "ok" })).is_ok());
        assert!(validate_arguments("note", &json!({ "note": "x".repeat(501) })).is_err());
        assert!(validate_arguments("note", &json!({ "note": "ok", "task_id": "t" })).is_err());
        assert!(validate_arguments("ask", &json!({ "question": "?" })).is_ok());
        assert!(validate_arguments("ask", &json!({ "question": "" })).is_err());
        assert!(validate_arguments("ask", &json!({ "question": "q", "options": [] })).is_err());
        assert!(
            validate_arguments("ask", &json!({ "question": "q", "options": vec!["a"; 21] }))
                .is_err()
        );
        assert!(
            validate_arguments(
                "done",
                &json!({ "outcome": "succeeded", "summary": "ok", "files_modified": ["a"] })
            )
            .is_ok()
        );
        assert!(
            validate_arguments(
                "done",
                &json!({ "outcome": "succeeded", "summary": "ok", "dispatch_id": "disp_1" })
            )
            .is_err()
        );
        assert!(
            validate_arguments("done", &json!({ "outcome": "other", "summary": "ok" })).is_err()
        );
        assert!(validate_arguments("read_file", &json!({})).is_err());
    }

    #[test]
    fn server_info_advertises_tools_only_with_windagent_orch_name() {
        let client = BridgeClient::new(
            "http://127.0.0.1:1".to_string(),
            WorkerToken::from_raw("wao_test".to_string()),
        );
        let server = OrchMcpServer::new(client, "0".repeat(32));
        let info = server.get_info();
        assert_eq!(info.server_info.name, "windagent-orch");
        assert!(info.capabilities.tools.is_some());
        assert!(info.capabilities.resources.is_none());
        assert!(info.capabilities.prompts.is_none());
        assert_eq!(server.nonce().len(), 32);
    }
}
