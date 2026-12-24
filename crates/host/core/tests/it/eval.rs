//! A case of an eval suite runs under the rules of the host.

use windagent_host_schedules::scheduler::eval::*;
use windagent_host_schedules::scheduler::executor::GuardContext;
use windagent_policy::{CanonicalPath, Rules};

#[tokio::test]
async fn denied_must_pass_command_fails_and_never_executes() {
    let dir = tempfile::tempdir().unwrap();
    let paths = windagent_host_base::base::paths::HostPaths::new(
        windagent_types::Profile::Dev,
        dir.path().join("config"),
        dir.path().join("data"),
        dir.path().join("logs"),
    )
    .unwrap();
    let state = windagent_host_core::state::HostState::new(paths).unwrap();
    let case_dir = state
        .profile_root
        .root()
        .join("worktrees")
        .join("eval-deny-case-0");
    std::fs::create_dir_all(&case_dir).unwrap();
    let workspace = state.registry.open(&case_dir).unwrap();
    let guard_ctx = GuardContext {
        delegate_agents: Vec::new(),
        mcp_servers: Vec::new(),
        preapproved_keys: Vec::new(),
        workspace_root: CanonicalPath::new(&workspace.display_root().to_string_lossy()),
    };
    let rules = Rules {
        deny_command_prefixes: vec!["New-Item".to_string()],
        ..Rules::default()
    };
    let settings = state.settings_snapshot();
    let outcome = run_case_command(
        &state,
        "eval-deny",
        "case-1",
        "session-1",
        "New-Item -ItemType File -Path marker.txt -Force",
        &workspace,
        &settings,
        &rules,
        &guard_ctx,
    )
    .await;
    match outcome {
        CaseCommandResult::Failed(message) => {
            assert!(message.contains("blocked by host policy"), "{message}");
        }
        _ => panic!("expected the denied command to fail the case"),
    }
    assert!(
        !case_dir.join("marker.txt").exists(),
        "denied command must not execute"
    );
    let _ = state.registry.close(workspace.id());
    state.shutdown().await;
}
