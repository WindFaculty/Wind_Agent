#![cfg(windows)]

//! Phase 8 regression: shared-isolation company session creation installs the
//! company context before MCP wiring, so connector-scoped credentials apply to
//! the first MCP server connection.

use std::{
    fs,
    sync::{Arc, Mutex},
};

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::post,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use windagent_agent::session::CompanyContext;
use windagent_company::demo::demo_employees;
use windagent_company_api::ConnectorAccount;
use windagent_extension::mcp::{
    credentials::{connector_account_scope_prefix, scoped_connector_target},
    naming::derive_var_credential_target,
};
use windagent_extension_api::{McpServerConfig, McpTimeouts, McpTransport, McpVarRef};
use windagent_runtime_host::{
    base::paths::HostPaths,
    sessions::{SessionActor, WorkspaceActor},
    state::HostState,
};
use windagent_types::Profile;
use windagent_types::{EmployeeId, ModelRef, SafeU64};
use windagent_workspace_api::StorageMode;

async fn handle_mock_mcp(
    State(seen): State<Arc<Mutex<Vec<String>>>>,
    headers: HeaderMap,
    Json(req): Json<Value>,
) -> impl IntoResponse {
    let auth = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_string();
    seen.lock().unwrap().push(auth);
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
                    "io.modelcontextprotocol/serverInfo": { "name": "mock-company-mcp", "version": "1.0.0" }
                }
            }
        }),
        "initialize" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": "2026-07-28",
                "serverInfo": { "name": "mock-company-mcp", "version": "1.0.0" },
                "capabilities": { "tools": {} }
            }
        }),
        "tools/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "tools": [] }
        }),
        _ => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": "method not found" }
        }),
    };
    (StatusCode::OK, HeaderMap::new(), Json(body))
}

#[tokio::test]
async fn shared_company_session_uses_scoped_credential_on_first_mcp_connect() {
    // SAFETY: test-only debug flag read by HostState::new in this process.
    unsafe { std::env::set_var("WINDAGENT_TEST_CREDENTIALS", "memory") };

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route("/mcp", post(handle_mock_mcp))
        .with_state(Arc::clone(&seen));
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let temp = tempfile::tempdir().expect("tempdir");
    let paths = HostPaths::from_root(Profile::Dev, temp.path()).expect("host paths");
    let state = HostState::new(paths).expect("host state");
    let server_id = "scope-srv";
    let mut employee = demo_employees(0)[1].clone();
    employee.id = EmployeeId::from("emp-scope");
    employee.connector_accounts = vec!["acct-scope".to_string()];
    state
        .work
        .company()
        .upsert_employee(&employee)
        .expect("seed employee");
    let account = ConnectorAccount {
        id: "acct-scope".to_string(),
        label: "Scoped account".to_string(),
        kind: "github".to_string(),
        credential_target: connector_account_scope_prefix("emp-scope", server_id),
        owner_employee: Some(EmployeeId::from("emp-scope")),
        enabled: true,
    };
    state
        .scheduler
        .company
        .upsert_connector(&account)
        .expect("seed connector account");
    let default_target =
        derive_var_credential_target(Profile::Dev, server_id, "Authorization").unwrap();
    state
        .extension
        .credentials()
        .write(&default_target, "default-token")
        .expect("default credential");
    state
        .extension
        .credentials()
        .write(
            &scoped_connector_target("emp-scope", server_id, "Authorization"),
            "alpha-token",
        )
        .expect("scoped credential");
    let config = McpServerConfig {
        id: server_id.to_string(),
        transport: McpTransport::Http {
            url: format!("http://127.0.0.1:{port}/mcp"),
            headers: vec![McpVarRef {
                name: "Authorization".to_string(),
                credential: default_target,
            }],
        },
        enabled: true,
        timeouts: Some(McpTimeouts {
            start_ms: Some(SafeU64::new(5_000)),
            catalog_ms: Some(SafeU64::new(5_000)),
            tool_ms: Some(SafeU64::new(5_000)),
        }),
    };
    state.extension.mcp().sync_configs(&[config]).await;

    let ws_dir = temp.path().join("workspace");
    fs::create_dir_all(&ws_dir).expect("workspace dir");
    let workspace = state.registry.open(&ws_dir).expect("open workspace");
    let workspace_actor = WorkspaceActor::open(Arc::clone(&state), workspace, StorageMode::AppData)
        .await
        .expect("workspace actor");
    let context = CompanyContext {
        text: String::new(),
        department_id: None,
        project_id: None,
        employee_id: Some("emp-scope".to_string()),
        task_id: None,
        goal_id: None,
        mcp_servers: vec![server_id.to_string()],
        acp_agents: Vec::new(),
    };
    let actor = SessionActor::create_with_optional_context(
        Arc::clone(&state),
        workspace_actor,
        ModelRef::auto(),
        Some("shared company run".to_string()),
        None,
        Some(context),
    )
    .await
    .expect("create session");
    assert_eq!(
        actor
            .session
            .company_context()
            .and_then(|context| context.employee_id.clone()),
        Some("emp-scope".to_string())
    );
    let seen_auth = seen.lock().unwrap().clone();
    assert!(
        seen_auth.iter().any(|auth| auth == "Bearer alpha-token"),
        "expected employee-scoped credential on first connect, saw {seen_auth:?}"
    );
    assert!(
        !seen_auth.iter().any(|auth| auth == "Bearer default-token"),
        "session fell back to the default credential: {seen_auth:?}"
    );

    state.shutdown().await;
    server_task.abort();
}
