//! Hooks run only as the user approved them, and the secrets of an MCP server
//! live and go with it.

mod common;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use common::FakeHost;
use futures_util::future::BoxFuture;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use windagent_disk::ProfileRoot;
use windagent_extension::hooks::{HookCall, HookEvent, HookListener, HookRan, HookRunner};
use windagent_extension_api::{HookOutcome, McpServerConfig, McpTransport};
use windagent_types::{ErrorCode, SessionId, TurnId};

#[derive(Default)]
struct Seen(Mutex<Vec<HookRan>>);

impl HookListener for Seen {
    fn hook_ran(&self, ran: HookRan) -> BoxFuture<'_, ()> {
        self.0.lock().unwrap().push(ran);
        Box::pin(async {})
    }
}

fn host() -> (tempfile::TempDir, Arc<FakeHost>) {
    let temp = tempfile::tempdir().unwrap();
    let root = ProfileRoot::new(temp.path().join("profile"));
    std::fs::create_dir_all(root.root()).unwrap();
    (temp, FakeHost::new(root))
}

#[cfg(windows)]
#[tokio::test]
async fn a_workspace_hook_runs_once_approved_and_stops_when_its_script_changes() {
    let (temp, host) = host();
    let folder = temp.path().join("ws");
    std::fs::create_dir_all(folder.join(".claude")).unwrap();
    std::fs::write(
        folder.join("check.cmd"),
        "@echo khong 1>&2\r\n@exit /b 2\r\n",
    )
    .unwrap();
    std::fs::write(
        folder.join(".claude/settings.json"),
        json!({"hooks": {"PreToolUse": [
            {"matcher": "*", "hooks": [{"type": "command", "command": ".\\check.cmd"}]}
        ]}})
        .to_string(),
    )
    .unwrap();
    let workspace = host.add_workspace("ws-1", folder.clone());
    let extension = host.open();
    let seen = Arc::new(Seen::default());
    let runner = HookRunner::new(
        Arc::clone(&extension),
        seen.clone(),
        workspace.clone(),
        folder.clone(),
    );
    let (session, turn) = (SessionId::from("s"), TurnId::from("t"));
    let run = async || {
        let call = HookCall {
            event: HookEvent::PreToolUse,
            session_id: &session,
            turn_id: Some(&turn),
            tool: Some("write_file"),
            payload: json!({}),
        };
        runner.run(call, &CancellationToken::new()).await
    };

    assert!(run().await.blocked.is_none());
    let listed = extension.list_hooks(&workspace).hooks.remove(0);
    assert!(!listed.approved);
    let wrong = extension.approve_hook(Some(&workspace), &listed.hook_id, "khac");
    assert!(matches!(
        wrong.err().unwrap().code,
        ErrorCode::HookChanged { .. }
    ));
    extension
        .approve_hook(Some(&workspace), &listed.hook_id, &listed.hash)
        .unwrap();
    assert_eq!(run().await.blocked.as_deref(), Some("khong"));

    extension
        .set_hook_enabled(Some(&workspace), &listed.hook_id, false)
        .await
        .unwrap();
    assert!(run().await.blocked.is_none());
    extension
        .set_hook_enabled(Some(&workspace), &listed.hook_id, true)
        .await
        .unwrap();

    std::fs::write(folder.join("check.cmd"), "@exit /b 0\r\n").unwrap();
    assert!(run().await.blocked.is_none());
    let outcomes: Vec<HookOutcome> = seen
        .0
        .lock()
        .unwrap()
        .iter()
        .map(|ran| ran.outcome)
        .collect();
    assert_eq!(
        outcomes,
        [
            HookOutcome::SkippedUnapproved,
            HookOutcome::Blocked,
            HookOutcome::SkippedUnapproved
        ]
    );
}

#[tokio::test]
async fn the_secrets_of_an_mcp_server_come_and_go_with_it() {
    let (_temp, host) = host();
    let extension = host.open();
    let server = McpServerConfig {
        id: "files".to_string(),
        transport: McpTransport::Stdio {
            command: "khong-co-lenh-nay".to_string(),
            args: Vec::new(),
            env: Vec::new(),
        },
        enabled: false,
        timeouts: None,
    };
    let secrets = BTreeMap::from([("TOKEN".to_string(), "gia-tri".to_string())]);
    let id = extension
        .put_mcp_server(server, Some(secrets))
        .await
        .unwrap();

    let saved = host.mcp.lock().unwrap().remove(0);
    let McpTransport::Stdio { env, .. } = &saved.transport else {
        panic!("{saved:?}");
    };
    let target = env[0].credential.clone();
    let stored = extension.credentials().read(&target).unwrap();
    assert_eq!(stored.as_deref(), Some("gia-tri"));

    host.mcp.lock().unwrap().push(saved);
    extension.remove_mcp_server(&id).await.unwrap();
    assert!(!extension.credentials().exists(&target));
    let again = extension.remove_mcp_server(&id).await;
    assert_eq!(again.unwrap_err(), ErrorCode::NotFound);
}
