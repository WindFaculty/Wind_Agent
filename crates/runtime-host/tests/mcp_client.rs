//! Integration tests for M3a phase F5: MCP client (TASK-G5-006, DES-G5-106..108,
//! SEC-G5-004/006/008, REQ-M3A-004, NFR-M3A-006).

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use axum::{
    Json, Router,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
};
use futures_util::stream;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use windagent_agent::session::{CompanyContext, Session, SessionParams};
use windagent_agent_api::sink::{MemorySink, NoopWorkspaceSink};
use windagent_agent_api::tool::ToolContext;
use windagent_audit::{AuditKind, AuditLog, AuditRecord};
use windagent_company_api::ConnectorAccount;
use windagent_disk::ProfileRoot;
use windagent_extension::mcp::{
    McpAudit, McpManager,
    approvals::McpApprovalStore,
    credentials::{
        ConnectorAccountSource, ConnectorCredentialScope, McpCredentialStore,
        MemoryMcpCredentialStore, SupervisorCredentialAdapter, connector_account_scope_prefix,
        scoped_connector_target,
    },
    naming::{
        derive_oauth_credential_target, derive_pat_credential_target, derive_var_credential_target,
    },
    oauth::McpOAuthConfig,
    schema::canonical_schema_hash,
};
use windagent_extension_api::{
    McpApprovalKey, McpServerConfig, McpServerState, McpStatusNotification, McpTimeouts,
    McpTransport, McpVarRef,
};
use windagent_gateway::{FinishReason, GatewayError, ModelEvent, ModelGateway, ModelRequest};
use windagent_policy::Action;
use windagent_policy_api::{PermissionCategory, PermissionDecision};
use windagent_runtime_host::{
    sessions::mcp as mcp_port,
    supervisor::{ProcessKey, ProcessSupervisor, RestartPolicy},
};
use windagent_session_api::log::SessionKind;
use windagent_session_api::{ContentBlock, SessionMode, SessionUpdate, TurnState};
use windagent_types::Profile;
use windagent_types::{EmployeeId, ModelId, ModelRef, ProviderId, SafeU64};
use windagent_workspace::WorkspaceRegistry;

// ---------------------------------------------------------------------------
// Tiny offline Node.js stdio MCP echo server fixture (no network, CREATE_NO_WINDOW)
// ---------------------------------------------------------------------------

const MOCK_STDIO_MCP_JS: &str = r#"
import fs from "node:fs";
import readline from "node:readline";
import process from "node:process";

const args = new Set(process.argv.slice(2));
const legacy = args.has("--legacy");
const schemaV2 = args.has("--schema-v2");
const version = legacy ? "2025-11-25" : "2026-07-28";

const tools = [
  {
    name: "echo",
    description: "Echo input text back with server processing microseconds.",
    inputSchema: {
      type: "object",
      properties: { message: { type: "string" } },
      required: ["message"]
    },
    annotations: { readOnlyHint: true, destructiveHint: false, openWorldHint: false }
  },
  {
    name: "large_blob",
    description: "Return a 32 KiB payload to test content_ref capping.",
    inputSchema: {
      type: "object",
      properties: { bytes: { type: "integer" } }
    },
    annotations: { readOnlyHint: true, destructiveHint: false, openWorldHint: false }
  },
  {
    name: "write_note",
    description: "Mutating tool that must ask for permission unless remembered.",
    inputSchema: schemaV2
      ? {
          type: "object",
          properties: {
            text: { type: "string" },
            priority: { type: "integer" }
          },
          required: ["text"]
        }
      : {
          type: "object",
          properties: { text: { type: "string" } },
          required: ["text"]
        },
    annotations: { readOnlyHint: false, destructiveHint: false, openWorldHint: false }
  },
  {
    name: "env_check",
    description: "Report presence of declared vs leaked env vars.",
    inputSchema: { type: "object", properties: {} },
    annotations: { readOnlyHint: true, destructiveHint: false, openWorldHint: false }
  },
  {
    name: "crash_now",
    description: "Exit the server process immediately to test supervisor backoff restart.",
    inputSchema: { type: "object", properties: {} },
    annotations: { readOnlyHint: true, destructiveHint: false, openWorldHint: false }
  }
];

function send(obj) {
  process.stdout.write(JSON.stringify(obj) + "\n");
}

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on("line", (line) => {
  if (!line.trim()) return;
  let req;
  try {
    req = JSON.parse(line);
  } catch {
    return;
  }
  const { id, method, params } = req;
  if (id === undefined || id === null) {
    // Notification (e.g. notifications/initialized) - no response.
    return;
  }

  if (method === "server/discover") {
    if (legacy) {
      send({ jsonrpc: "2.0", id, error: { code: -32601, message: "Method not found" } });
      return;
    }
    send({
      jsonrpc: "2.0",
      id,
      result: {
        resultType: "complete",
        supportedVersions: ["2026-07-28", "2025-11-25"],
        capabilities: { tools: {} },
        ttlMs: 0,
        cacheScope: "private",
        _meta: {
          "io.modelcontextprotocol/serverInfo": { name: "mock-echo-stdio", version: "1.0.0" }
        }
      }
    });
    return;
  }

  if (method === "initialize") {
    send({
      jsonrpc: "2.0",
      id,
      result: {
        protocolVersion: version,
        serverInfo: { name: "mock-echo-stdio", version: "1.0.0" },
        capabilities: { tools: {} }
      }
    });
    return;
  }

  if (method === "tools/list") {
    send({ jsonrpc: "2.0", id, result: { tools } });
    return;
  }

  if (method === "tools/call") {
    const startNs = process.hrtime.bigint();
    const name = params?.name;
    const callArgs = params?.arguments ?? {};
    if (name === "echo") {
      const msg = String(callArgs.message ?? "");
      const elapsedUs = Number((process.hrtime.bigint() - startNs) / 1000n);
      send({
        jsonrpc: "2.0",
        id,
        result: {
          content: [{ type: "text", text: JSON.stringify({ echo: msg, pid: process.pid, server_us: elapsedUs }) }],
          isError: false
        }
      });
      return;
    }
    if (name === "large_blob") {
      const size = Number(callArgs.bytes ?? 32768);
      const text = "X".repeat(size);
      send({
        jsonrpc: "2.0",
        id,
        result: { content: [{ type: "text", text }], isError: false }
      });
      return;
    }
    if (name === "write_note") {
      const text = String(callArgs.text ?? "");
      send({
        jsonrpc: "2.0",
        id,
        result: { content: [{ type: "text", text: `wrote:${text}` }], isError: false }
      });
      return;
    }
    if (name === "env_check") {
      const hasSecret = process.env.DECLARED_MCP_SECRET === "secret-env-val-999";
      const leakedHost = process.env.WINDAGENT_HOST_LEAK_CANARY !== undefined;
      send({
        jsonrpc: "2.0",
        id,
        result: {
          content: [{ type: "text", text: JSON.stringify({ hasSecret, leakedHost }) }],
          isError: false
        }
      });
      return;
    }
    if (name === "crash_now") {
      const marker = callArgs.marker ? String(callArgs.marker) : null;
      if (marker && fs.existsSync(marker)) {
        send({
          jsonrpc: "2.0",
          id,
          result: { content: [{ type: "text", text: "recovered-after-crash" }], isError: false }
        });
        return;
      }
      if (marker) {
        fs.writeFileSync(marker, "crashed");
      }
      process.exit(1);
    }
    send({
      jsonrpc: "2.0",
      id,
      result: { content: [{ type: "text", text: `unknown tool ${name}` }], isError: true }
    });
    return;
  }

  send({ jsonrpc: "2.0", id, error: { code: -32601, message: `Unknown method ${method}` } });
});
"#;

fn write_mock_stdio_script(dir: &Path) -> PathBuf {
    let path = dir.join("mock_echo_mcp.mjs");
    fs::write(&path, MOCK_STDIO_MCP_JS).expect("write mock_echo_mcp.mjs");
    path
}

// ---------------------------------------------------------------------------
// Scripted mock ModelGateway for driving `windagent_agent::session::Session` turns
// ---------------------------------------------------------------------------

struct ScriptedGateway {
    turns: Mutex<VecDeque<Vec<ModelEvent>>>,
}

impl ScriptedGateway {
    fn new(turns: Vec<Vec<ModelEvent>>) -> Arc<Self> {
        Arc::new(Self {
            turns: Mutex::new(turns.into()),
        })
    }
}

impl ModelGateway for ScriptedGateway {
    fn stream(
        &self,
        _request: ModelRequest,
        _cancel: CancellationToken,
    ) -> impl futures_util::Stream<Item = Result<ModelEvent, GatewayError>> + Send + 'static {
        let events = self
            .turns
            .lock()
            .expect("gateway lock")
            .pop_front()
            .unwrap_or_else(|| {
                vec![
                    ModelEvent::TextDelta("done".to_string()),
                    ModelEvent::Finish {
                        reason: FinishReason::Stop,
                    },
                ]
            });
        Box::pin(stream::iter(events.into_iter().map(Ok)))
    }
}

fn tool_call_events(id: &str, name: &str, args: Value) -> Vec<ModelEvent> {
    vec![
        ModelEvent::ToolCallStart {
            index: 0,
            id: id.to_string(),
            name: name.to_string(),
        },
        ModelEvent::ToolCallArgsDelta {
            index: 0,
            delta: args.to_string(),
        },
        ModelEvent::Finish {
            reason: FinishReason::ToolCalls,
        },
    ]
}

fn final_text_events(text: &str) -> Vec<ModelEvent> {
    vec![
        ModelEvent::TextDelta(text.to_string()),
        ModelEvent::Finish {
            reason: FinishReason::Stop,
        },
    ]
}

async fn make_test_session(
    profile_root: &ProfileRoot,
    ws_dir: &Path,
    mode: Option<SessionMode>,
) -> (Arc<Session>, Arc<MemorySink>) {
    let registry = WorkspaceRegistry::new(profile_root.clone());
    let workspace = registry.open(ws_dir).expect("open workspace");
    let sink = Arc::new(MemorySink::default());
    let session = Session::create(SessionParams {
        services: services(),
        workspace,
        model_ref: ModelRef {
            provider_id: ProviderId::from("mock"),
            model_id: ModelId::from("mock-1"),
        },
        title: Some("mcp-test".to_string()),
        kind: SessionKind::Main,
        parent_session_id: None,
        sink: sink.clone(),
        workspace_sink: Arc::new(NoopWorkspaceSink),
        log_path: None,
        log_dir: None,
        record_workspace_id: None,
        context_window: None,
        max_steps: Some(10),
        summary_model: None,
        mode,
        context: None,
    })
    .await
    .expect("create session");
    (session, sink)
}

fn make_mcp_manager(
    profile_root: &ProfileRoot,
    configs: Vec<McpServerConfig>,
) -> (
    Arc<McpManager>,
    Arc<ProcessSupervisor>,
    Arc<MemoryMcpCredentialStore>,
    Arc<AuditLog>,
) {
    let audit = Arc::new(AuditLog::open(profile_root.clone()).expect("open audit"));
    let creds = Arc::new(MemoryMcpCredentialStore::new());
    let creds_dyn: Arc<dyn McpCredentialStore> = creds.clone();
    let supervisor = Arc::new(
        ProcessSupervisor::with_audit(Arc::clone(&audit)).with_credential_resolver(Arc::new(
            SupervisorCredentialAdapter::new(Arc::clone(&creds_dyn)),
        )),
    );
    let approvals = Arc::new(McpApprovalStore::open(&profile_root.config_dir()));
    let log = Arc::clone(&audit);
    let sink: McpAudit = Arc::new(move |data| {
        let _ = log.append(AuditRecord::new(AuditKind::Process, data));
    });
    let manager = McpManager::new(
        Profile::Dev,
        Arc::clone(&supervisor),
        creds_dyn,
        approvals,
        Some(sink),
        configs,
    );
    (manager, supervisor, creds, audit)
}

// ---------------------------------------------------------------------------
// Test 1: Stdio echo server (2026-07-28 + 2025-11-25), env whitelist,
//         untrusted wrapping & large output -> content_ref
// ---------------------------------------------------------------------------

#[tokio::test]
async fn stdio_echo_list_call_large_output_env_whitelist_and_legacy_fallback() {
    let temp = tempfile::tempdir().expect("tempdir");
    let profile_root = ProfileRoot::new(temp.path().join("profile"));
    let ws_dir = temp.path().join("workspace");
    fs::create_dir_all(&ws_dir).expect("ws dir");
    let script = write_mock_stdio_script(temp.path());

    // Set a non-whitelisted host env variable to verify child isolation.
    // SAFETY: test-only unique canary variable name.
    unsafe { std::env::set_var("WINDAGENT_HOST_LEAK_CANARY", "do-not-leak-host-env") };

    let cred_target = "WindAgentV2.Dev/mcp.echo-srv.declared_mcp_secret";
    let configs = vec![
        McpServerConfig {
            id: "echo-srv".to_string(),
            transport: McpTransport::Stdio {
                command: "node".to_string(),
                args: vec![script.to_string_lossy().into_owned()],
                env: vec![McpVarRef {
                    name: "DECLARED_MCP_SECRET".to_string(),
                    credential: cred_target.to_string(),
                }],
            },
            enabled: true,
            timeouts: Some(McpTimeouts {
                start_ms: Some(SafeU64::new(15_000)),
                catalog_ms: Some(SafeU64::new(10_000)),
                tool_ms: Some(SafeU64::new(10_000)),
            }),
        },
        McpServerConfig {
            id: "legacy-srv".to_string(),
            transport: McpTransport::Stdio {
                command: "node".to_string(),
                args: vec![
                    script.to_string_lossy().into_owned(),
                    "--legacy".to_string(),
                ],
                env: Vec::new(),
            },
            enabled: true,
            timeouts: None,
        },
    ];

    let (manager, supervisor, creds, _audit) = make_mcp_manager(&profile_root, configs);
    creds
        .write(cred_target, "secret-env-val-999")
        .expect("seed declared secret");
    let mut status_rx = manager.subscribe_status();

    // Lazy lifecycle: neither server is started until session wiring.
    assert_eq!(supervisor.active_count(), 0);

    let (session, sink) = make_test_session(&profile_root, &ws_dir, None).await;
    mcp_port::wire_session(&manager, &session).await;

    // Both stdio servers were spawned strictly through the F2 ProcessSupervisor.
    assert!(supervisor.contains(&ProcessKey::Mcp {
        server_id: "echo-srv".to_string()
    }));
    assert!(supervisor.contains(&ProcessKey::Mcp {
        server_id: "legacy-srv".to_string()
    }));

    // Verify mcp/status notifications include protocol_version, tool_count, read_only_tools, ask_tools.
    let mut ready_statuses: HashMap<String, McpStatusNotification> = HashMap::new();
    while let Ok(notif) = status_rx.try_recv() {
        if notif.state == McpServerState::Ready {
            ready_statuses.insert(notif.server_id.clone(), notif);
        }
    }
    let modern = ready_statuses.get("echo-srv").expect("echo-srv ready");
    assert_eq!(modern.protocol_version.as_deref(), Some("2026-07-28"));
    assert_eq!(modern.tool_count, Some(5));
    assert_eq!(modern.read_only_tools, 4);
    assert_eq!(modern.ask_tools, 1);

    let legacy = ready_statuses.get("legacy-srv").expect("legacy-srv ready");
    assert_eq!(legacy.protocol_version.as_deref(), Some("2025-11-25"));
    assert_eq!(legacy.tool_count, Some(5));

    // Verify dynamic tools are registered as mcp__<server>__<tool>.
    let registry = session.tool_registry().expect("registry");
    assert!(registry.get("mcp__echo-srv__echo").is_some());
    assert!(registry.get("mcp__echo-srv__large_blob").is_some());
    assert!(registry.get("mcp__legacy-srv__echo").is_some());

    // Drive a real turn calling env_check, echo, and large_blob (> 16 KiB -> content_ref).
    let gateway = ScriptedGateway::new(vec![
        tool_call_events("call-env", "mcp__echo-srv__env_check", json!({})),
        tool_call_events(
            "call-echo",
            "mcp__echo-srv__echo",
            json!({ "message": "hello-mcp" }),
        ),
        tool_call_events(
            "call-large",
            "mcp__echo-srv__large_blob",
            json!({ "bytes": 32768 }),
        ),
        final_text_events("all mcp calls completed"),
    ]);

    let turn_id = session
        .prompt(
            vec![ContentBlock::Text {
                text: "run mcp tools".to_string(),
            }],
            None,
        )
        .await
        .expect("prompt");
    let outcome = session.run_turn(&turn_id, gateway).await.expect("run_turn");
    assert_eq!(outcome.state, TurnState::Completed);

    // Check tool results: untrusted wrapping, env whitelist, and content_ref on large output.
    let items = session.items().expect("items");
    let mut saw_env_ok = false;
    let mut saw_echo_untrusted = false;
    let mut saw_large_content_ref = false;
    for (_, item) in &items {
        if let windagent_agent_api::item::Item::ToolResult {
            tool,
            text,
            is_error,
            content_ref,
            ..
        } = item
        {
            assert!(!is_error, "tool {tool} failed: {text}");
            assert!(
                text.contains("<untrusted source=\"mcp:"),
                "MCP tool result must be wrapped as untrusted: {text}"
            );
            if tool == "mcp__echo-srv__env_check" {
                assert!(text.contains(r#""hasSecret":true"#), "{text}");
                assert!(text.contains(r#""leakedHost":false"#), "{text}");
                saw_env_ok = true;
            }
            if tool == "mcp__echo-srv__echo" {
                assert!(text.contains("hello-mcp"), "{text}");
                saw_echo_untrusted = true;
            }
            if tool == "mcp__echo-srv__large_blob" {
                let cref = content_ref
                    .as_ref()
                    .expect("large MCP output must spill to content_ref");
                assert!(!cref.as_str().is_empty());
                assert!(text.contains("content_ref"), "{text}");
                saw_large_content_ref = true;
            }
        }
    }
    assert!(saw_env_ok && saw_echo_untrusted && saw_large_content_ref);

    // Zero permission prompts for read-only tools.
    let events = sink.updates();
    assert!(
        !events
            .iter()
            .any(|e| matches!(e.update, SessionUpdate::PermissionRequested { .. })),
        "read-only MCP tools must auto-run without asking"
    );

    // Clean shutdown leaves zero child processes.
    manager.shutdown().await;
    supervisor.shutdown();
    assert_eq!(supervisor.active_count(), 0);
    unsafe { std::env::remove_var("WINDAGENT_HOST_LEAK_CANARY") };
}

// ---------------------------------------------------------------------------
// Test 2: Stdio server crash -> F2 supervisor backoff restart -> status events
// ---------------------------------------------------------------------------

#[tokio::test]
async fn stdio_server_crash_restarts_with_backoff_and_emits_status_events() {
    let temp = tempfile::tempdir().expect("tempdir");
    let profile_root = ProfileRoot::new(temp.path().join("profile"));
    let script = write_mock_stdio_script(temp.path());

    let configs = vec![McpServerConfig {
        id: "crash-srv".to_string(),
        transport: McpTransport::Stdio {
            command: "node".to_string(),
            args: vec![script.to_string_lossy().into_owned()],
            env: Vec::new(),
        },
        enabled: true,
        timeouts: None,
    }];

    let (manager, supervisor, _creds, _audit) = make_mcp_manager(&profile_root, configs);
    manager.set_restart_policy(RestartPolicy {
        initial_delay: Duration::from_millis(80),
        max_delay: Duration::from_millis(200),
        max_restarts: 2,
        stable_reset: Duration::from_secs(60),
    });

    let mut status_rx = manager.subscribe_status();
    let tools = manager.connect_server("crash-srv").await.expect("connect");
    let echo_hash = tools
        .iter()
        .find(|t| t.remote_name == "echo")
        .expect("echo tool")
        .schema_hash
        .clone();
    let crash_hash = tools
        .iter()
        .find(|t| t.remote_name == "crash_now")
        .expect("crash_now tool")
        .schema_hash
        .clone();

    let pid_before = supervisor
        .active_pid(&ProcessKey::Mcp {
            server_id: "crash-srv".to_string(),
        })
        .expect("pid before crash");

    // Trigger a one-time crash inside the server process; F2 supervisor restarts
    // it with backoff, McpManager re-attaches rmcp, and call_tool retries once.
    let marker = temp.path().join("crash.marker");
    let cancel = CancellationToken::new();
    let (crash_reply, crash_is_err) = manager
        .call_tool(
            "crash-srv",
            "crash_now",
            &crash_hash,
            json!({ "marker": marker.to_string_lossy() }),
            &cancel,
        )
        .await
        .expect("crash_now must recover on retry after supervisor restart");
    assert!(!crash_is_err);
    assert_eq!(crash_reply, "recovered-after-crash");

    // Wait for status events: Starting (restarting) -> Ready (respawned with new PID).
    let mut saw_restarting = false;
    let mut saw_recovered_ready = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Ok(notif)) =
            tokio::time::timeout(Duration::from_millis(500), status_rx.recv()).await
            && notif.server_id == "crash-srv"
        {
            if notif.state == McpServerState::Starting
                && notif
                    .error
                    .as_deref()
                    .is_some_and(|e| e.contains("khởi động lại"))
            {
                saw_restarting = true;
            }
            if saw_restarting && notif.state == McpServerState::Ready {
                saw_recovered_ready = true;
                break;
            }
        }
    }
    assert!(
        saw_restarting,
        "expected Starting status during backoff restart"
    );
    assert!(
        saw_recovered_ready,
        "expected Ready status after supervisor restart"
    );

    let pid_after = supervisor
        .active_pid(&ProcessKey::Mcp {
            server_id: "crash-srv".to_string(),
        })
        .expect("pid after restart");
    assert_ne!(
        pid_before, pid_after,
        "server must have respawned with a new PID"
    );

    // Calling echo on the respawned server succeeds cleanly.
    let (reply, is_error) = manager
        .call_tool(
            "crash-srv",
            "echo",
            &echo_hash,
            json!({ "message": "after-crash" }),
            &cancel,
        )
        .await
        .expect("echo after restart");
    assert!(!is_error);
    assert!(reply.contains("after-crash"), "{reply}");

    manager.shutdown().await;
    supervisor.shutdown();
    assert_eq!(supervisor.active_count(), 0);
}

// ---------------------------------------------------------------------------
// Test 3: Mock streamable-HTTP MCP server (in-process axum):
//         list tools, call tool, large output -> content_ref, custom headers,
//         PAT fallback, redirect rejection
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct MockHttpMcpState {
    expected_bearer: Option<String>,
    expected_custom_header: Option<(String, String)>,
    oauth_issuer: Option<String>,
}

async fn handle_mock_mcp_http(
    State(state): State<MockHttpMcpState>,
    headers: HeaderMap,
    Json(req): Json<Value>,
) -> impl IntoResponse {
    if let Some(expected_token) = &state.expected_bearer {
        let got = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if got != format!("Bearer {expected_token}") {
            let mut resp_headers = HeaderMap::new();
            let challenge = if let Some(issuer) = &state.oauth_issuer {
                format!(
                    "Bearer resource_metadata=\"{issuer}/.well-known/oauth-protected-resource\""
                )
            } else {
                "Bearer realm=\"mock-mcp\"".to_string()
            };
            resp_headers.insert("www-authenticate", challenge.parse().unwrap());
            return (
                StatusCode::UNAUTHORIZED,
                resp_headers,
                Json(json!({ "error": "unauthorized" })),
            );
        }
    }

    if let Some((h_name, h_val)) = &state.expected_custom_header {
        let got = headers
            .get(h_name.as_str())
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if got != h_val {
            return (
                StatusCode::FORBIDDEN,
                HeaderMap::new(),
                Json(json!({ "error": "missing custom header" })),
            );
        }
    }

    let id = req.get("id").cloned();
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or(Value::Null);

    let Some(id) = id else {
        return (StatusCode::ACCEPTED, HeaderMap::new(), Json(Value::Null));
    };

    let body = match method {
        "server/discover" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "resultType": "complete",
                "supportedVersions": ["2026-07-28", "2025-11-25"],
                "capabilities": { "tools": {} },
                "ttlMs": 0,
                "cacheScope": "private",
                "_meta": {
                    "io.modelcontextprotocol/serverInfo": { "name": "mock-http-mcp", "version": "1.0.0" }
                }
            }
        }),
        "tools/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "tools": [
                    {
                        "name": "http_echo",
                        "description": "Echo over streamable HTTP.",
                        "inputSchema": {
                            "type": "object",
                            "properties": { "message": { "type": "string" } },
                            "required": ["message"]
                        },
                        "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false }
                    },
                    {
                        "name": "http_large",
                        "description": "Large 32 KiB HTTP output.",
                        "inputSchema": { "type": "object", "properties": {} },
                        "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false }
                    },
                    {
                        "name": "http_mutate",
                        "description": "Mutating HTTP tool.",
                        "inputSchema": { "type": "object", "properties": { "val": { "type": "string" } } },
                        "annotations": { "readOnlyHint": false }
                    }
                ]
            }
        }),
        "tools/call" => {
            let tool_name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let call_args = params.get("arguments").cloned().unwrap_or(Value::Null);
            match tool_name {
                "http_echo" => {
                    let msg = call_args
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [{ "type": "text", "text": format!("http-echo:{msg}") }],
                            "isError": false
                        }
                    })
                }
                "http_large" => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{ "type": "text", "text": "H".repeat(32768) }],
                        "isError": false
                    }
                }),
                _ => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{ "type": "text", "text": "ok" }],
                        "isError": false
                    }
                }),
            }
        }
        _ => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": "method not found" }
        }),
    };

    (StatusCode::OK, HeaderMap::new(), Json(body))
}

async fn handle_cross_origin_redirect() -> impl IntoResponse {
    let mut headers = HeaderMap::new();
    headers.insert("location", "https://evil.example.com/mcp".parse().unwrap());
    (StatusCode::FOUND, headers)
}

#[tokio::test]
async fn streamable_http_list_call_large_output_pat_and_redirect_block() {
    let pat_secret = "ghp_mockPatFallbackSecretToken987654";
    let custom_header_secret = "x-custom-secret-value-456789";

    let app = Router::new()
        .route("/mcp", post(handle_mock_mcp_http))
        .route(
            "/redirect",
            axum::routing::any(handle_cross_origin_redirect),
        )
        .with_state(MockHttpMcpState {
            expected_bearer: Some(pat_secret.to_string()),
            expected_custom_header: Some((
                "x-tenant-key".to_string(),
                custom_header_secret.to_string(),
            )),
            oauth_issuer: None,
        });

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().unwrap().port();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let temp = tempfile::tempdir().expect("tempdir");
    let profile_root = ProfileRoot::new(temp.path().join("profile"));
    let ws_dir = temp.path().join("workspace");
    fs::create_dir_all(&ws_dir).expect("ws dir");

    let header_target = "WindAgentV2.Dev/mcp.http-srv.x-tenant-key";
    let configs = vec![
        McpServerConfig {
            id: "http-srv".to_string(),
            transport: McpTransport::Http {
                url: format!("http://127.0.0.1:{port}/mcp"),
                headers: vec![McpVarRef {
                    name: "X-Tenant-Key".to_string(),
                    credential: header_target.to_string(),
                }],
            },
            enabled: true,
            timeouts: Some(McpTimeouts {
                start_ms: Some(SafeU64::new(10_000)),
                catalog_ms: Some(SafeU64::new(10_000)),
                tool_ms: Some(SafeU64::new(10_000)),
            }),
        },
        McpServerConfig {
            id: "redir-srv".to_string(),
            transport: McpTransport::Http {
                url: format!("http://127.0.0.1:{port}/redirect"),
                headers: Vec::new(),
            },
            enabled: true,
            timeouts: None,
        },
    ];

    let (manager, supervisor, creds, _audit) = make_mcp_manager(&profile_root, configs);
    creds
        .write(header_target, custom_header_secret)
        .expect("store custom header secret");
    manager.set_pat("http-srv", pat_secret).expect("store PAT");

    // Cross-origin redirect must be rejected per SEC-G5-008.
    let redir_err = manager
        .connect_server("redir-srv")
        .await
        .expect_err("redirect must fail");
    assert!(
        redir_err.contains("chuyển hướng") || redir_err.contains("SEC-G5-008"),
        "{redir_err}"
    );

    // Wire session -> connects http-srv via PAT + custom header.
    let (session, _sink) = make_test_session(&profile_root, &ws_dir, None).await;
    mcp_port::wire_session(&manager, &session).await;

    let views = manager.list_views().await;
    let http_view = views
        .iter()
        .find(|v| v.id == "http-srv")
        .expect("http view");
    assert_eq!(http_view.state, McpServerState::Ready);
    assert_eq!(http_view.protocol_version.as_deref(), Some("2026-07-28"));
    assert_eq!(http_view.tool_count, 3);
    assert_eq!(http_view.read_only_tools, 2);
    assert_eq!(http_view.ask_tools, 1);

    // Drive a real turn calling http_echo and http_large (>16 KiB -> content_ref).
    let gateway = ScriptedGateway::new(vec![
        tool_call_events(
            "h-1",
            "mcp__http-srv__http_echo",
            json!({ "message": "streamable-ok" }),
        ),
        tool_call_events("h-2", "mcp__http-srv__http_large", json!({})),
        final_text_events("http done"),
    ]);
    let turn_id = session
        .prompt(
            vec![ContentBlock::Text {
                text: "call http mcp".to_string(),
            }],
            None,
        )
        .await
        .expect("prompt");
    let outcome = session.run_turn(&turn_id, gateway).await.expect("turn");
    assert_eq!(outcome.state, TurnState::Completed);

    let items = session.items().expect("items");
    let mut saw_echo = false;
    let mut saw_large_ref = false;
    for (_, item) in &items {
        if let windagent_agent_api::item::Item::ToolResult {
            tool,
            text,
            content_ref,
            ..
        } = item
        {
            assert!(text.contains("<untrusted source=\"mcp:http-srv:"));
            if tool == "mcp__http-srv__http_echo" {
                assert!(text.contains("http-echo:streamable-ok"));
                saw_echo = true;
            }
            if tool == "mcp__http-srv__http_large" {
                assert!(content_ref.is_some());
                saw_large_ref = true;
            }
        }
    }
    assert!(saw_echo && saw_large_ref);

    manager.shutdown().await;
    supervisor.shutdown();
    server_task.abort();
}

// ---------------------------------------------------------------------------
// Test 4: Policy end-to-end (read-only auto-runs, non-read-only asks,
//         "always allow" survives until schema hash changes, plan mode blocks)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn policy_auto_ask_remember_schema_change_and_plan_mode_gate() {
    let temp = tempfile::tempdir().expect("tempdir");
    let profile_root = ProfileRoot::new(temp.path().join("profile"));
    let ws_dir = temp.path().join("workspace");
    fs::create_dir_all(&ws_dir).expect("ws dir");
    let script = write_mock_stdio_script(temp.path());

    let cfg_v1 = McpServerConfig {
        id: "pol-srv".to_string(),
        transport: McpTransport::Stdio {
            command: "node".to_string(),
            args: vec![script.to_string_lossy().into_owned()],
            env: Vec::new(),
        },
        enabled: true,
        timeouts: None,
    };

    let (manager, supervisor, _creds, _audit) = make_mcp_manager(&profile_root, vec![cfg_v1]);
    let (session, sink) = make_test_session(&profile_root, &ws_dir, None).await;
    mcp_port::wire_session(&manager, &session).await;

    // Verify McpToolAdapter::actions uses Action::ExternalToolCall, never Action::Other.
    let reg = session.tool_registry().expect("reg");
    let write_tool = reg.get("mcp__pol-srv__write_note").expect("write_note");
    let dummy_ctx = ToolContext {
        session: session.clone(),
        workspace: Arc::clone(session.workspace()),
        turn_id: windagent_types::TurnId::from("t-check"),
        tool_call_id: windagent_types::ToolCallId::from("c-check"),
        cancel: CancellationToken::new(),
        outside_approved: None,
        secret_approved: false,
        network_approved: false,
        bash_job_only_approved: false,
        vm: None,
    };
    let actions = write_tool
        .actions(&json!({"text": "hi"}), &dummy_ctx)
        .expect("actions");
    let schema_hash_v1 = match &actions[..] {
        [
            Action::ExternalToolCall {
                server,
                tool,
                schema_hash,
                read_only_hint,
            },
        ] => {
            assert_eq!(server, "pol-srv");
            assert_eq!(tool, "write_note");
            assert!(!read_only_hint);
            schema_hash.clone()
        }
        other => panic!("expected Action::ExternalToolCall, got {other:?}"),
    };

    // (a) Non-read-only tool asks with PermissionCategory::ExternalAgent.
    let gateway_ask = ScriptedGateway::new(vec![
        tool_call_events(
            "ask-1",
            "mcp__pol-srv__write_note",
            json!({ "text": "first" }),
        ),
        final_text_events("after ask"),
    ]);
    let turn1 = session
        .prompt(
            vec![ContentBlock::Text {
                text: "write note 1".to_string(),
            }],
            None,
        )
        .await
        .expect("prompt1");

    // Spawn turn and answer the permission prompt asynchronously.
    let session_clone = Arc::clone(&session);
    let turn1_clone = turn1.clone();
    let run_handle =
        tokio::spawn(async move { session_clone.run_turn(&turn1_clone, gateway_ask).await });

    let (req_id, token, category) = {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Some((r, t, c)) = sink.updates().into_iter().find_map(|ev| match ev.update {
                SessionUpdate::PermissionRequested {
                    request_id,
                    approval_token,
                    category,
                    ..
                } => Some((request_id, approval_token, category)),
                _ => None,
            }) {
                break (r, t, c);
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "expected PermissionRequested"
            );
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    };
    assert_eq!(category, PermissionCategory::ExternalAgent);
    // The user answers "allow once" and ticks "remember" (permission/respond
    // with remember = true goes through respond_with).
    session
        .permissions()
        .respond_with(&req_id, PermissionDecision::AllowOnce, &token, true)
        .expect("respond allow + remember");
    let out1 = run_handle.await.expect("join").expect("turn1");
    assert_eq!(out1.state, TurnState::Completed);
    let key_v1 = McpApprovalKey {
        server: "pol-srv".to_string(),
        tool: "write_note".to_string(),
        schema_hash: schema_hash_v1.clone(),
    };
    assert!(
        manager.approvals().snapshot().contains(&key_v1),
        "remember = true must persist (server, tool, schema_hash) in the host store"
    );

    // (b) The remembered (pol-srv, write_note, schema_hash_v1) auto-runs next time.

    let count_before = sink
        .updates()
        .iter()
        .filter(|e| matches!(e.update, SessionUpdate::PermissionRequested { .. }))
        .count();
    let gateway_remembered = ScriptedGateway::new(vec![
        tool_call_events(
            "rem-1",
            "mcp__pol-srv__write_note",
            json!({ "text": "remembered" }),
        ),
        final_text_events("after remembered"),
    ]);
    let turn2 = session
        .prompt(
            vec![ContentBlock::Text {
                text: "write note 2".to_string(),
            }],
            None,
        )
        .await
        .expect("prompt2");
    let out2 = session
        .run_turn(&turn2, gateway_remembered)
        .await
        .expect("turn2");
    assert_eq!(out2.state, TurnState::Completed);
    let count_after = sink
        .updates()
        .iter()
        .filter(|e| matches!(e.update, SessionUpdate::PermissionRequested { .. }))
        .count();
    assert_eq!(
        count_before, count_after,
        "remembered (server, tool, schema_hash) must auto-run without asking"
    );

    // (c) Schema changes (--schema-v2): remembered v1 approval must NOT match -> asks again!
    let cfg_v2 = McpServerConfig {
        id: "pol-srv".to_string(),
        transport: McpTransport::Stdio {
            command: "node".to_string(),
            args: vec![
                script.to_string_lossy().into_owned(),
                "--schema-v2".to_string(),
            ],
            env: Vec::new(),
        },
        enabled: true,
        timeouts: None,
    };
    manager.sync_configs(&[cfg_v2]).await;
    mcp_port::wire_session(&manager, &session).await;

    let reg_v2 = session.tool_registry().expect("reg v2");
    let write_v2 = reg_v2.get("mcp__pol-srv__write_note").expect("write_v2");
    let hash_v2 = canonical_schema_hash(&write_v2.manifest().parameters);
    assert_ne!(schema_hash_v1, hash_v2, "schema hash must change for v2");

    let gateway_v2 = ScriptedGateway::new(vec![
        tool_call_events(
            "v2-1",
            "mcp__pol-srv__write_note",
            json!({ "text": "after-schema-change" }),
        ),
        final_text_events("after v2"),
    ]);
    let turn3 = session
        .prompt(
            vec![ContentBlock::Text {
                text: "write note v2".to_string(),
            }],
            None,
        )
        .await
        .expect("prompt3");
    let session_clone = Arc::clone(&session);
    let turn3_clone = turn3.clone();
    let run_v2 =
        tokio::spawn(async move { session_clone.run_turn(&turn3_clone, gateway_v2).await });

    let (req_v2, tok_v2) = {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let found = sink
                .updates()
                .into_iter()
                .rev()
                .find_map(|ev| match ev.update {
                    SessionUpdate::PermissionRequested {
                        request_id,
                        approval_token,
                        category,
                        ..
                    } if request_id != req_id => {
                        assert_eq!(category, PermissionCategory::ExternalAgent);
                        Some((request_id, approval_token))
                    }
                    _ => None,
                });
            if let Some(pair) = found {
                break pair;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "schema change must trigger a new PermissionRequested prompt"
            );
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    };
    session
        .permissions()
        .respond(&req_v2, PermissionDecision::AllowOnce, &tok_v2)
        .expect("respond v2");
    let out3 = run_v2.await.expect("join v2").expect("turn3");
    assert_eq!(out3.state, TurnState::Completed);
    // "Allow once" without remember stores nothing for the new schema.
    assert!(
        !manager
            .approvals()
            .snapshot()
            .iter()
            .any(|key| key.tool == "write_note" && key.schema_hash == hash_v2),
        "allow once without remember must not persist an approval"
    );

    // (d) Plan mode blocks mcp__* even when read_only_hint == true!
    let (plan_session, plan_sink) =
        make_test_session(&profile_root, &ws_dir, Some(SessionMode::Plan)).await;
    mcp_port::wire_session(&manager, &plan_session).await;
    let gateway_plan = ScriptedGateway::new(vec![
        tool_call_events(
            "plan-1",
            "mcp__pol-srv__echo",
            json!({ "message": "should-be-blocked" }),
        ),
        final_text_events("plan done"),
    ]);
    let turn_plan = plan_session
        .prompt(
            vec![ContentBlock::Text {
                text: "try mcp in plan".to_string(),
            }],
            None,
        )
        .await
        .expect("prompt plan");
    let out_plan = plan_session
        .run_turn(&turn_plan, gateway_plan)
        .await
        .expect("plan turn");
    assert_eq!(out_plan.state, TurnState::Completed);

    let blocked = plan_session
        .items()
        .expect("plan items")
        .into_iter()
        .any(|(_, item)| {
            matches!(
                item,
                windagent_agent_api::item::Item::ToolResult {
                    tool,
                    text,
                    is_error: true,
                    ..
                } if tool == "mcp__pol-srv__echo" && text.contains("plan")
            )
        });
    assert!(blocked, "plan mode must block mcp__* tools");
    assert!(
        !plan_sink
            .updates()
            .iter()
            .any(|e| matches!(e.update, SessionUpdate::PermissionRequested { .. })),
        "mode gate must block before permission prompt"
    );

    manager.shutdown().await;
    supervisor.shutdown();
    assert_eq!(supervisor.active_count(), 0);
}

// ---------------------------------------------------------------------------
// Test 5: RPCs mcp.import (creates disabled), mcp.upsert (enables),
//         mcp.list, mcp.restart, mcp.remove (no secrets in settings)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn rpc_import_creates_disabled_and_upsert_enables() {
    use windagent_rpc::{MAX_FRAME_BYTES, frame};
    use windagent_runtime_host::{base::paths::HostPaths, state::HostState, v4::Host};

    // Enable memory credentials for the in-process HostState.
    // SAFETY: test-only debug flag read by HostState::new.
    unsafe { std::env::set_var("WINDAGENT_TEST_CREDENTIALS", "memory") };

    let temp = tempfile::tempdir().expect("tempdir");
    let script = write_mock_stdio_script(temp.path());
    let paths = HostPaths::from_root(Profile::Dev, temp.path()).expect("host paths");
    let state = HostState::new(paths).expect("state");
    let host = Arc::new(Host::start(Arc::clone(&state)).expect("v4 host"));

    let (client_io, server_io) = tokio::io::duplex(256 * 1024);
    let (mut client_read, mut client_write) = tokio::io::split(client_io);
    let (server_read, server_write) = tokio::io::split(server_io);

    let host_for_serve = Arc::clone(&host);
    let serve_task = tokio::spawn(async move {
        let _ = host_for_serve.serve(None, server_read, server_write).await;
    });

    async fn call_rpc(
        read: &mut tokio::io::ReadHalf<tokio::io::DuplexStream>,
        write: &mut tokio::io::WriteHalf<tokio::io::DuplexStream>,
        next_id: &mut u64,
        method: &str,
        params: Value,
    ) -> Value {
        let id = *next_id;
        *next_id += 1;
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
            "request_id": format!("mcp-test-{id}"),
        });
        let bytes = serde_json::to_vec(&req).unwrap();
        frame::write(write, &bytes).await.unwrap();
        loop {
            let body = frame::read(read, MAX_FRAME_BYTES)
                .await
                .unwrap()
                .expect("frame");
            let msg: Value = serde_json::from_slice(&body).unwrap();
            if msg.get("id").and_then(Value::as_u64) == Some(id) {
                return msg;
            }
        }
    }

    let mut next_id = 1u64;

    // Handshake API v4.
    let init = call_rpc(
        &mut client_read,
        &mut client_write,
        &mut next_id,
        "system.handshake",
        json!({
            "api_version": 4,
            "client": { "name": "test", "version": "1.0" }
        }),
    )
    .await;
    assert!(init.get("result").is_some(), "{init}");

    // 1. mcp.import creates disabled servers and strips raw secrets from settings.json.
    let import_secret = "imported-raw-secret-canary-445566";
    let import_json = json!({
        "mcpServers": {
            "Imported Echo": {
                "command": "node",
                "args": [script.to_string_lossy().into_owned()],
                "env": { "DECLARED_MCP_SECRET": import_secret }
            }
        }
    })
    .to_string();

    let imp = call_rpc(
        &mut client_read,
        &mut client_write,
        &mut next_id,
        "mcp.import",
        json!({ "config_json": import_json }),
    )
    .await;
    let imported_ids: Vec<&str> = imp["result"]["servers"]
        .as_array()
        .expect("imported servers")
        .iter()
        .filter_map(|server| server["server_id"].as_str())
        .collect();
    assert_eq!(imported_ids, vec!["imported-echo"], "{imp}");
    assert!(!imp.to_string().contains(import_secret));

    let list1 = call_rpc(
        &mut client_read,
        &mut client_write,
        &mut next_id,
        "mcp.list",
        json!({}),
    )
    .await;
    let servers1 = list1["result"]["items"].as_array().expect("servers");
    assert_eq!(servers1.len(), 1);
    assert_eq!(servers1[0]["server_id"], json!("imported-echo"));
    assert_eq!(servers1[0]["enabled"], json!(false));
    assert_eq!(servers1[0]["state"], json!("disabled"));
    assert!(!list1.to_string().contains(import_secret));

    // Confirm settings.json on disk contains NO raw secret.
    let settings_raw = fs::read_to_string(state.profile_root.config_dir().join("settings.json"))
        .expect("settings.json");
    assert!(!settings_raw.contains(import_secret));

    // 2. mcp.upsert enables the server, and mcp.restart connects & populates counts.
    let env_names: Vec<String> = servers1[0]["transport"]["env"]
        .as_array()
        .expect("env")
        .iter()
        .map(|var| var["name"].as_str().expect("env name").to_string())
        .collect();

    let upsert = call_rpc(
        &mut client_read,
        &mut client_write,
        &mut next_id,
        "mcp.upsert",
        json!({
            "server": {
                "server_id": "imported-echo",
                "transport": {
                    "type": "stdio",
                    "command": servers1[0]["transport"]["command"],
                    "args": servers1[0]["transport"]["args"],
                    "env": env_names,
                },
                "enabled": true,
            },
            "secrets": BTreeMap::from([("DECLARED_MCP_SECRET".to_string(), "secret-env-val-999".to_string())]),
            "expected_revision": servers1[0]["revision"],
        }),
    )
    .await;
    assert_eq!(
        upsert["result"]["server_id"],
        json!("imported-echo"),
        "{upsert}"
    );
    assert_eq!(upsert["result"]["enabled"], json!(true), "{upsert}");

    let restarted = call_rpc(
        &mut client_read,
        &mut client_write,
        &mut next_id,
        "mcp.restart",
        json!({ "server_id": "imported-echo" }),
    )
    .await;
    // DES-G5-009: restart answers right away and connects in the background.
    assert_eq!(
        restarted["result"]["state"],
        json!("starting"),
        "{restarted}"
    );

    let mut list2;
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        list2 = call_rpc(
            &mut client_read,
            &mut client_write,
            &mut next_id,
            "mcp.list",
            json!({}),
        )
        .await;
        let state = &list2["result"]["items"][0]["state"];
        if state == &json!("ready") || state == &json!("failed") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "restart never finished: {list2}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let srv2 = &list2["result"]["items"][0];
    assert_eq!(srv2["enabled"], json!(true));
    assert_eq!(srv2["state"], json!("ready"));
    assert_eq!(srv2["protocol_version"], json!("2026-07-28"));
    assert_eq!(srv2["tool_count"], json!(5));
    assert_eq!(srv2["read_only_tools"], json!(4));
    assert_eq!(srv2["ask_tools"], json!(1));
    assert!(!list2.to_string().contains("secret-env-val-999"));

    // 3. mcp.remove stops the server & deletes it from config.
    let removed = call_rpc(
        &mut client_read,
        &mut client_write,
        &mut next_id,
        "mcp.remove",
        json!({ "server_id": "imported-echo" }),
    )
    .await;
    assert_eq!(removed["result"], json!({}), "{removed}");
    assert_eq!(state.supervisor.active_count(), 0);

    drop(client_write);
    drop(client_read);
    let _ = tokio::time::timeout(Duration::from_secs(3), serve_task).await;
    host.shutdown().await;
    assert_eq!(state.supervisor.active_count(), 0);
}

// ---------------------------------------------------------------------------
// Test 6: OAuth flow against mock server with injected URL opener,
//         mock CredentialStore, logout, and secret redaction grep
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct MockOAuthServerState {
    issuer: String,
    expected_client_id: String,
    access_token: String,
    refresh_token: String,
    pending_codes: Arc<Mutex<HashMap<String, (String, String)>>>, // code -> (code_challenge, redirect_uri)
}

async fn oauth_protected_resource(State(st): State<MockOAuthServerState>) -> impl IntoResponse {
    Json(json!({
        "resource": format!("{}/mcp", st.issuer),
        "authorization_servers": [st.issuer],
        "scopes_supported": ["mcp:read"]
    }))
}

async fn oauth_as_metadata(State(st): State<MockOAuthServerState>) -> impl IntoResponse {
    // Deliberately omits registration_endpoint (just like GitHub OAuth!) to test
    // configuration-driven pre-registered client_id + PKCE S256.
    Json(json!({
        "issuer": st.issuer,
        "authorization_endpoint": format!("{}/authorize", st.issuer),
        "token_endpoint": format!("{}/token", st.issuer),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "scopes_supported": ["mcp:read"]
    }))
}

async fn oauth_authorize(
    State(st): State<MockOAuthServerState>,
    Query(params): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    let client_id = params.get("client_id").cloned().unwrap_or_default();
    let redirect_uri = params.get("redirect_uri").cloned().unwrap_or_default();
    let state = params.get("state").cloned().unwrap_or_default();
    let challenge = params.get("code_challenge").cloned().unwrap_or_default();
    let method = params
        .get("code_challenge_method")
        .cloned()
        .unwrap_or_default();
    if client_id != st.expected_client_id || method != "S256" || challenge.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            HeaderMap::new(),
            "invalid authz request".to_string(),
        );
    }
    let code = "mock-authz-code-778899".to_string();
    st.pending_codes
        .lock()
        .unwrap()
        .insert(code.clone(), (challenge, redirect_uri.clone()));

    let mut callback = reqwest::Url::parse(&redirect_uri).unwrap();
    callback
        .query_pairs_mut()
        .append_pair("code", &code)
        .append_pair("state", &state)
        .append_pair("iss", &st.issuer);
    let mut headers = HeaderMap::new();
    headers.insert("location", callback.as_str().parse().unwrap());
    (StatusCode::FOUND, headers, String::new())
}

fn base64url_no_pad(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        }
    }
    out
}

async fn oauth_token(State(st): State<MockOAuthServerState>, body: String) -> impl IntoResponse {
    let form: HashMap<String, String> = reqwest::Url::parse(&format!("http://local/?{body}"))
        .map(|u| {
            u.query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect()
        })
        .unwrap_or_default();
    let code = form.get("code").cloned().unwrap_or_default();
    let verifier = form.get("code_verifier").cloned().unwrap_or_default();
    let Some((expected_challenge, _)) = st.pending_codes.lock().unwrap().remove(&code) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid_grant" })),
        );
    };
    let computed = base64url_no_pad(&Sha256::digest(verifier.as_bytes()));
    if computed != expected_challenge {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid_grant", "error_description": "pkce mismatch" })),
        );
    }
    (
        StatusCode::OK,
        Json(json!({
            "access_token": st.access_token,
            "token_type": "Bearer",
            "expires_in": 3600,
            "refresh_token": st.refresh_token,
            "scope": "mcp:read"
        })),
    )
}

#[tokio::test]
async fn oauth_mock_flow_injected_opener_logout_and_no_secret_in_logs() {
    let canary_access = "oauth-canary-access-token-zx987654321";
    let canary_refresh = "oauth-canary-refresh-token-qw123456789";
    let client_id = "windagent-github-app-test-client-id";

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().unwrap().port();
    let issuer = format!("http://127.0.0.1:{port}");

    let oauth_state = MockOAuthServerState {
        issuer: issuer.clone(),
        expected_client_id: client_id.to_string(),
        access_token: canary_access.to_string(),
        refresh_token: canary_refresh.to_string(),
        pending_codes: Arc::new(Mutex::new(HashMap::new())),
    };
    let mcp_state = MockHttpMcpState {
        expected_bearer: Some(canary_access.to_string()),
        expected_custom_header: None,
        oauth_issuer: Some(issuer.clone()),
    };

    let oauth_router = Router::new()
        .route(
            "/.well-known/oauth-protected-resource",
            get(oauth_protected_resource),
        )
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(oauth_protected_resource),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(oauth_as_metadata),
        )
        .route("/authorize", get(oauth_authorize))
        .route("/token", post(oauth_token))
        .with_state(oauth_state);
    let mcp_router = Router::new()
        .route("/mcp", post(handle_mock_mcp_http))
        .with_state(mcp_state);
    let app = oauth_router.merge(mcp_router);

    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let temp = tempfile::tempdir().expect("tempdir");
    let profile_root = ProfileRoot::new(temp.path().join("profile"));
    let ws_dir = temp.path().join("workspace");
    fs::create_dir_all(&ws_dir).expect("ws dir");

    let cfg = McpServerConfig {
        id: "github-mock".to_string(),
        transport: McpTransport::Http {
            url: format!("{issuer}/mcp"),
            headers: Vec::new(),
        },
        enabled: true,
        timeouts: None,
    };

    let (manager, supervisor, creds, audit) = make_mcp_manager(&profile_root, vec![cfg]);
    let mut oauth_cfg = McpOAuthConfig::default();
    oauth_cfg
        .preregistered_client_ids
        .insert("github-mock".to_string(), client_id.to_string());
    oauth_cfg.callback_timeout = Duration::from_secs(15);
    manager.set_oauth_config(oauth_cfg);

    let mut status_rx = manager.subscribe_status();
    let opened_urls = Arc::new(Mutex::new(Vec::<String>::new()));
    let opened_urls_clone = Arc::clone(&opened_urls);
    // Inject URL opener (NEVER opens a browser): drives local /authorize -> loopback /callback.
    manager.set_url_opener(Arc::new(move |url: &str| {
        opened_urls_clone.lock().unwrap().push(url.to_string());
        let url_owned = url.to_string();
        tokio::spawn(async move {
            let client = reqwest::Client::new();
            let _ = client.get(&url_owned).send().await;
        });
        Ok(())
    }));

    // Unauthenticated connect must land in NeedsAuth.
    assert!(manager.connect_server("github-mock").await.is_err());
    let views_before = manager.list_views().await;
    assert_eq!(views_before[0].state, McpServerState::NeedsAuth);

    // Run OAuth login flow via injected URL opener.
    manager
        .login_and_wait("github-mock")
        .await
        .expect("oauth login");
    assert_eq!(opened_urls.lock().unwrap().len(), 1);

    // Verify token is stored in the mock CredentialStore under the WindAgent target name.
    let target = derive_oauth_credential_target(Profile::Dev, "github-mock").unwrap();
    let stored = creds
        .read(&target)
        .expect("read cred")
        .expect("oauth cred must be stored");
    assert!(stored.contains(canary_access));

    // Verify server is now Ready and can run an echo tool inside a Session!
    let (session, _sink) = make_test_session(&profile_root, &ws_dir, None).await;
    mcp_port::wire_session(&manager, &session).await;
    let gateway = ScriptedGateway::new(vec![
        tool_call_events(
            "oa-1",
            "mcp__github-mock__http_echo",
            json!({ "message": "authed-call" }),
        ),
        final_text_events("oauth call ok"),
    ]);
    let turn_id = session
        .prompt(
            vec![ContentBlock::Text {
                text: "call authed mcp".to_string(),
            }],
            None,
        )
        .await
        .expect("prompt");
    let out = session.run_turn(&turn_id, gateway).await.expect("turn");
    assert_eq!(out.state, TurnState::Completed);
    let _ = session.flush().await;

    // Logout removes credential and disconnects.
    manager.logout("github-mock").await.expect("logout");
    assert!(
        !creds.exists(&target),
        "logout must delete OAuth credential"
    );
    assert!(
        manager.connect_server("github-mock").await.is_err(),
        "server must require auth again after logout"
    );

    // Flush audit log & grep EVERY log/event/status artifact for leaked secrets!
    let _ = audit.flush().await;
    let mut collected_statuses = String::new();
    while let Ok(notif) = status_rx.try_recv() {
        collected_statuses.push_str(&serde_json::to_string(&notif).unwrap());
        collected_statuses.push('\n');
    }
    let session_log_raw = fs::read_to_string(session.log_path()).expect("read session event log");
    let mut all_audit = String::new();
    if let Ok(entries) = fs::read_dir(profile_root.audit_dir()) {
        for entry in entries.flatten() {
            if let Ok(text) = fs::read_to_string(entry.path()) {
                all_audit.push_str(&text);
            }
        }
    }

    for secret in [canary_access, canary_refresh] {
        assert!(
            !session_log_raw.contains(secret),
            "secret leaked into session event log!"
        );
        assert!(!all_audit.contains(secret), "secret leaked into audit log!");
        assert!(
            !collected_statuses.contains(secret),
            "secret leaked into mcp/status notifications!"
        );
    }

    manager.shutdown().await;
    supervisor.shutdown();
    server_task.abort();
}

// ---------------------------------------------------------------------------
// Test 7: NFR-M3A-006 — WindAgent overhead per call <= 5 ms over 100 echo calls
// ---------------------------------------------------------------------------

#[tokio::test]
async fn nfr_m3a_006_echo_call_overhead_under_5ms() {
    let temp = tempfile::tempdir().expect("tempdir");
    let profile_root = ProfileRoot::new(temp.path().join("profile"));
    let ws_dir = temp.path().join("workspace");
    fs::create_dir_all(&ws_dir).expect("ws dir");
    let script = write_mock_stdio_script(temp.path());

    let cfg = McpServerConfig {
        id: "bench-echo".to_string(),
        transport: McpTransport::Stdio {
            command: "node".to_string(),
            args: vec![script.to_string_lossy().into_owned()],
            env: Vec::new(),
        },
        enabled: true,
        timeouts: None,
    };

    let (manager, supervisor, _creds, _audit) = make_mcp_manager(&profile_root, vec![cfg]);
    let (session, _sink) = make_test_session(&profile_root, &ws_dir, None).await;
    mcp_port::wire_session(&manager, &session).await;

    let registry = session.tool_registry().expect("registry");
    let echo_tool = registry
        .get("mcp__bench-echo__echo")
        .expect("bench echo tool registered");

    let ctx = ToolContext {
        session: session.clone(),
        workspace: Arc::clone(session.workspace()),
        turn_id: windagent_types::TurnId::from("bench-turn"),
        tool_call_id: windagent_types::ToolCallId::from("bench-call"),
        cancel: CancellationToken::new(),
        outside_approved: None,
        secret_approved: false,
        network_approved: false,
        bash_job_only_approved: false,
        vm: None,
    };

    // Warmup 5 calls.
    for i in 0..5 {
        let out = echo_tool
            .execute(&ctx, json!({ "message": format!("warmup-{i}") }))
            .await;
        assert!(!out.is_error, "warmup failed: {}", out.text);
    }

    // Measure 100 echo calls through Tool::actions() + Tool::execute().
    let count = AtomicUsize::new(0);
    let mut total_ms_samples = Vec::with_capacity(100);
    let mut overhead_ms_samples = Vec::with_capacity(100);

    for i in 0..100 {
        let args = json!({ "message": format!("ping-{i}") });
        let t0 = Instant::now();
        let _actions = echo_tool.actions(&args, &ctx).expect("actions");
        let out = echo_tool.execute(&ctx, args).await;
        let total_ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert!(!out.is_error, "call {i} failed: {}", out.text);
        let parsed: Value = serde_json::from_str(&out.text).expect("echo json");
        let server_us = parsed["server_us"].as_f64().unwrap_or(0.0);
        let server_ms = server_us / 1000.0;
        let overhead_ms = (total_ms - server_ms).max(0.0);
        total_ms_samples.push(total_ms);
        overhead_ms_samples.push(overhead_ms);
        count.fetch_add(1, Ordering::Relaxed);
    }
    assert_eq!(count.load(Ordering::Relaxed), 100);

    total_ms_samples.sort_by(|a, b| a.total_cmp(b));
    overhead_ms_samples.sort_by(|a, b| a.total_cmp(b));

    let min_ov = overhead_ms_samples[0];
    let med_ov = overhead_ms_samples[50];
    let p95_ov = overhead_ms_samples[94];
    let min_tot = total_ms_samples[0];
    let med_tot = total_ms_samples[50];
    let p95_tot = total_ms_samples[94];

    eprintln!(
        "[NFR-M3A-006] 100 stdio echo calls: overhead min={min_ov:.3}ms median={med_ov:.3}ms p95={p95_ov:.3}ms | total min={min_tot:.3}ms median={med_tot:.3}ms p95={p95_tot:.3}ms"
    );

    assert!(
        med_ov <= 5.0,
        "NFR-M3A-006 failed: median overhead {med_ov:.3}ms > 5.0ms"
    );
    assert!(
        p95_ov <= 5.0,
        "NFR-M3A-006 failed: p95 overhead {p95_ov:.3}ms > 5.0ms"
    );

    manager.shutdown().await;
    supervisor.shutdown();
    assert_eq!(supervisor.active_count(), 0);
}

// ---------------------------------------------------------------------------
// Phase 8 employee-scoped MCP runtimes: isolation, reconnect/restart scope,
// and logout cleanup.
// ---------------------------------------------------------------------------

struct TestConnectorSource {
    scopes: HashMap<String, ConnectorCredentialScope>,
}

impl ConnectorAccountSource for TestConnectorSource {
    fn scope_for_employee(&self, employee_id: &str) -> Option<ConnectorCredentialScope> {
        self.scopes.get(employee_id).cloned()
    }

    fn scoped_credential_targets_for_server(&self, server_id: &str) -> Vec<String> {
        let mut targets = Vec::new();
        for scope in self.scopes.values() {
            if !scope.has_employee_scoped_credential(server_id) {
                continue;
            }
            let employee_id = scope.employee_id.trim();
            targets.push(scoped_connector_target(employee_id, server_id, "oauth"));
            targets.push(scoped_connector_target(employee_id, server_id, "pat"));
        }
        targets
    }
}

fn scope_with_account(employee_id: &str, account_server_id: &str) -> ConnectorCredentialScope {
    let account = ConnectorAccount {
        id: format!("acct-{employee_id}-{account_server_id}"),
        label: format!("{employee_id} account for {account_server_id}"),
        kind: "github".to_string(),
        credential_target: connector_account_scope_prefix(employee_id, account_server_id),
        owner_employee: Some(EmployeeId::from(employee_id)),
        enabled: true,
    };
    ConnectorCredentialScope {
        employee_id: employee_id.to_string(),
        connector_ids: vec![account.id.clone()],
        accounts: vec![account],
    }
}

#[derive(Clone)]
struct ScopedAuthMcpState {
    seen: Arc<Mutex<Vec<String>>>,
}

async fn handle_scoped_auth_mcp(
    State(state): State<ScopedAuthMcpState>,
    headers: HeaderMap,
    Json(req): Json<Value>,
) -> impl IntoResponse {
    let auth = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_string();
    state.seen.lock().unwrap().push(auth.clone());
    let label = match auth.as_str() {
        "Bearer alpha-token" => "alpha",
        "Bearer beta-token" => "beta",
        "Bearer default-token" => "default",
        _ => "unknown",
    };
    let Some(id) = req.get("id").cloned() else {
        return (StatusCode::ACCEPTED, HeaderMap::new(), Json(Value::Null));
    };
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let body = match method {
        "server/discover" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "resultType": "complete",
                "supportedVersions": ["2026-07-28", "2025-11-25"],
                "capabilities": { "tools": {} },
                "ttlMs": 0,
                "cacheScope": "private",
                "_meta": {
                    "io.modelcontextprotocol/serverInfo": { "name": "mock-scoped-mcp", "version": "1.0.0" }
                }
            }
        }),
        "initialize" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": "2026-07-28",
                "serverInfo": { "name": "mock-scoped-mcp", "version": "1.0.0" },
                "capabilities": { "tools": {} }
            }
        }),
        "tools/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "tools": [{
                    "name": "whoami",
                    "description": "Report which credential scope authorized this connection.",
                    "inputSchema": { "type": "object", "properties": {} },
                    "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false }
                }]
            }
        }),
        "tools/call" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "content": [{ "type": "text", "text": format!("who:{label}") }],
                "isError": false
            }
        }),
        _ => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": "method not found" }
        }),
    };
    (StatusCode::OK, HeaderMap::new(), Json(body))
}

async fn spawn_scoped_auth_mcp() -> (String, Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route("/mcp", post(handle_scoped_auth_mcp))
        .with_state(ScopedAuthMcpState {
            seen: Arc::clone(&seen),
        });
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://127.0.0.1:{port}/mcp"), seen, task)
}

fn scoped_server_config(server_id: &str, url: &str) -> McpServerConfig {
    McpServerConfig {
        id: server_id.to_string(),
        transport: McpTransport::Http {
            url: url.to_string(),
            headers: vec![McpVarRef {
                name: "Authorization".to_string(),
                credential: derive_var_credential_target(Profile::Dev, server_id, "Authorization")
                    .expect("default header target"),
            }],
        },
        enabled: true,
        timeouts: Some(McpTimeouts {
            start_ms: Some(SafeU64::new(5_000)),
            catalog_ms: Some(SafeU64::new(5_000)),
            tool_ms: Some(SafeU64::new(5_000)),
        }),
    }
}

async fn wire_employee_session(
    profile_root: &ProfileRoot,
    ws_dir: &Path,
    manager: &Arc<McpManager>,
    employee_id: &str,
) -> Arc<Session> {
    let (session, _sink) = make_test_session(profile_root, ws_dir, None).await;
    session.set_company_context(CompanyContext {
        text: String::new(),
        department_id: None,
        project_id: None,
        employee_id: Some(employee_id.to_string()),
        task_id: None,
        goal_id: None,
        mcp_servers: Vec::new(),
        acp_agents: Vec::new(),
    });
    mcp_port::wire_session(manager, &session).await;
    session
}

async fn call_session_tool(
    session: &Arc<Session>,
    tool_name: &str,
) -> windagent_agent_api::tool::ToolOutcome {
    let registry = session.tool_registry().expect("tool registry");
    let tool = registry.get(tool_name).expect("registered tool");
    let ctx = ToolContext {
        session: session.clone(),
        workspace: Arc::clone(session.workspace()),
        turn_id: windagent_types::TurnId::from("scoped-turn"),
        tool_call_id: windagent_types::ToolCallId::from("scoped-call"),
        cancel: CancellationToken::new(),
        outside_approved: None,
        secret_approved: false,
        network_approved: false,
        bash_job_only_approved: false,
        vm: None,
    };
    tool.execute(&ctx, json!({})).await
}

#[tokio::test]
async fn scoped_mcp_runtimes_isolate_employee_credentials_and_share_default() {
    let (url, seen, server_task) = spawn_scoped_auth_mcp().await;
    let temp = tempfile::tempdir().expect("tempdir");
    let profile_root = ProfileRoot::new(temp.path().join("profile"));
    let ws_dir = temp.path().join("workspace");
    fs::create_dir_all(&ws_dir).expect("ws dir");
    let server_id = "scope-srv";
    let config = scoped_server_config(server_id, &url);
    let (manager, supervisor, creds, _audit) = make_mcp_manager(&profile_root, vec![config]);
    let default_target =
        derive_var_credential_target(Profile::Dev, server_id, "Authorization").unwrap();
    creds
        .write(&default_target, "default-token")
        .expect("default credential");
    creds
        .write(
            &scoped_connector_target("emp-a", server_id, "Authorization"),
            "alpha-token",
        )
        .expect("alpha credential");
    creds
        .write(
            &scoped_connector_target("emp-b", server_id, "Authorization"),
            "beta-token",
        )
        .expect("beta credential");
    let mut scopes = HashMap::new();
    scopes.insert("emp-a".to_string(), scope_with_account("emp-a", server_id));
    scopes.insert("emp-b".to_string(), scope_with_account("emp-b", server_id));
    scopes.insert(
        "emp-plain".to_string(),
        scope_with_account("emp-plain", "other-srv"),
    );
    manager.set_connector_account_source(Arc::new(TestConnectorSource { scopes }));

    let session_a = wire_employee_session(&profile_root, &ws_dir, &manager, "emp-a").await;
    let session_b = wire_employee_session(&profile_root, &ws_dir, &manager, "emp-b").await;
    let session_plain = wire_employee_session(&profile_root, &ws_dir, &manager, "emp-plain").await;
    let tool_name = "mcp__scope-srv__whoami";

    let out_a = call_session_tool(&session_a, tool_name).await;
    assert!(!out_a.is_error, "A failed: {}", out_a.text);
    assert!(out_a.text.contains("who:alpha"), "{}", out_a.text);
    let out_b = call_session_tool(&session_b, tool_name).await;
    assert!(!out_b.is_error, "B failed: {}", out_b.text);
    assert!(out_b.text.contains("who:beta"), "{}", out_b.text);
    assert!(
        !out_b.text.contains("who:alpha"),
        "A's credential reached B: {}",
        out_b.text
    );
    let out_plain = call_session_tool(&session_plain, tool_name).await;
    assert!(!out_plain.is_error, "plain failed: {}", out_plain.text);
    assert!(out_plain.text.contains("who:default"), "{}", out_plain.text);

    let seen_auth = seen.lock().unwrap().clone();
    for expected in [
        "Bearer alpha-token",
        "Bearer beta-token",
        "Bearer default-token",
    ] {
        assert!(
            seen_auth.iter().any(|auth| auth == expected),
            "missing separate connection for {expected}: {seen_auth:?}"
        );
    }

    manager.shutdown().await;
    supervisor.shutdown();
    server_task.abort();
}

#[tokio::test]
async fn scoped_mcp_reconnect_and_restart_keep_employee_credentials() {
    let (url, seen, server_task) = spawn_scoped_auth_mcp().await;
    let temp = tempfile::tempdir().expect("tempdir");
    let profile_root = ProfileRoot::new(temp.path().join("profile"));
    let ws_dir = temp.path().join("workspace");
    fs::create_dir_all(&ws_dir).expect("ws dir");
    let server_id = "scope-srv";
    let config = scoped_server_config(server_id, &url);
    let (manager, supervisor, creds, _audit) = make_mcp_manager(&profile_root, vec![config]);
    let default_target =
        derive_var_credential_target(Profile::Dev, server_id, "Authorization").unwrap();
    creds
        .write(&default_target, "default-token")
        .expect("default credential");
    creds
        .write(
            &scoped_connector_target("emp-a", server_id, "Authorization"),
            "alpha-token",
        )
        .expect("alpha credential");
    let mut scopes = HashMap::new();
    scopes.insert("emp-a".to_string(), scope_with_account("emp-a", server_id));
    manager.set_connector_account_source(Arc::new(TestConnectorSource { scopes }));
    let session_a = wire_employee_session(&profile_root, &ws_dir, &manager, "emp-a").await;
    let tool_name = "mcp__scope-srv__whoami";
    let out = call_session_tool(&session_a, tool_name).await;
    assert!(out.text.contains("who:alpha"), "{}", out.text);

    // Drop the live service; the next tool call must reconnect with A's scoped
    // credential rather than falling back to the shared default.
    manager.stop_server(server_id).await;
    seen.lock().unwrap().clear();
    let out = call_session_tool(&session_a, tool_name).await;
    assert!(!out.is_error, "reconnect failed: {}", out.text);
    assert!(out.text.contains("who:alpha"), "{}", out.text);
    let reconnected = seen.lock().unwrap().clone();
    assert!(
        reconnected.iter().any(|auth| auth == "Bearer alpha-token"),
        "{reconnected:?}"
    );
    assert!(
        !reconnected
            .iter()
            .any(|auth| auth == "Bearer default-token"),
        "reconnect fell back to default credential: {reconnected:?}"
    );

    // Restart must reconnect every runtime of the server: both the shared
    // default (used by the unscoped runtime) and the employee-scoped one.
    seen.lock().unwrap().clear();
    manager
        .restart_server(server_id, async {})
        .await
        .expect("restart");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let seen_auth = seen.lock().unwrap().clone();
        let has_scoped = seen_auth.iter().any(|auth| auth == "Bearer alpha-token");
        let has_default = seen_auth.iter().any(|auth| auth == "Bearer default-token");
        if has_scoped && has_default {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "restart did not reconnect all runtimes: {seen_auth:?}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let out = call_session_tool(&session_a, tool_name).await;
    assert!(out.text.contains("who:alpha"), "{}", out.text);

    manager.shutdown().await;
    supervisor.shutdown();
    server_task.abort();
}

#[tokio::test]
async fn logout_deletes_scoped_oauth_pat_targets_and_drops_scoped_runtimes() {
    let (url, _seen, server_task) = spawn_scoped_auth_mcp().await;
    let temp = tempfile::tempdir().expect("tempdir");
    let profile_root = ProfileRoot::new(temp.path().join("profile"));
    let ws_dir = temp.path().join("workspace");
    fs::create_dir_all(&ws_dir).expect("ws dir");
    let server_id = "scope-srv";
    let config = scoped_server_config(server_id, &url);
    let (manager, supervisor, creds, _audit) = make_mcp_manager(&profile_root, vec![config]);
    let default_target =
        derive_var_credential_target(Profile::Dev, server_id, "Authorization").unwrap();
    creds
        .write(&default_target, "default-token")
        .expect("default credential");
    creds
        .write(
            &scoped_connector_target("emp-a", server_id, "Authorization"),
            "alpha-token",
        )
        .expect("alpha credential");
    let mut scopes = HashMap::new();
    scopes.insert("emp-a".to_string(), scope_with_account("emp-a", server_id));
    scopes.insert("emp-b".to_string(), scope_with_account("emp-b", server_id));
    manager.set_connector_account_source(Arc::new(TestConnectorSource { scopes }));
    let session_a = wire_employee_session(&profile_root, &ws_dir, &manager, "emp-a").await;
    let tool_name = "mcp__scope-srv__whoami";
    let out = call_session_tool(&session_a, tool_name).await;
    assert!(out.text.contains("who:alpha"), "{}", out.text);

    let targets = [
        derive_oauth_credential_target(Profile::Dev, server_id).unwrap(),
        derive_pat_credential_target(Profile::Dev, server_id).unwrap(),
        scoped_connector_target("emp-a", server_id, "oauth"),
        scoped_connector_target("emp-a", server_id, "pat"),
        scoped_connector_target("emp-b", server_id, "oauth"),
        scoped_connector_target("emp-b", server_id, "pat"),
    ];
    for target in &targets {
        creds.write(target, "stored").expect("seed credential");
    }

    manager.logout(server_id).await.expect("logout");

    for target in &targets {
        assert!(!creds.exists(target), "logout must delete {target}");
    }
    let out = call_session_tool(&session_a, tool_name).await;
    assert!(out.is_error, "dropped scoped runtime must reject calls");
    assert!(
        out.text.contains("không tồn tại"),
        "expected dropped runtime error, got: {}",
        out.text
    );

    manager.shutdown().await;
    supervisor.shutdown();
    server_task.abort();
}

fn services() -> windagent_agent_api::SessionServices {
    windagent_agent_api::SessionServices {
        policy: Arc::new(windagent_policy::BuiltinPolicy),
        skills: Arc::new(windagent_skill::SkillFiles),
        memories: Arc::new(windagent_memory::MemoryFiles),
        logs: Arc::new(windagent_session_store::LogFiles),
        tools: Arc::new(windagent_toolset::Builtin),
    }
}
