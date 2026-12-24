//! End-to-end tests that spawn the real runtime-host binary (TC-M1-003/005/
//! 006/007/012/018). The mock provider is an in-process axum server speaking
//! OpenAI chat SSE.

mod common;

use std::time::Duration;

use common::{
    HostProcess, MockProvider, MockStep, ProfileFixture, WorkspaceFixture, error_code, tool,
    wait_until,
};
use serde_json::{Value, json};

fn prompt_turn(host: &mut HostProcess, session_id: &str, text: &str) -> String {
    host.prompt(session_id, text)
}

#[test]
fn tc_m1_003_changeset_round_trip_and_revert() {
    let alpha = "alpha one\nalpha two\n";
    let beta = "beta one\nbeta two\n";
    let patch = "*** Begin Patch\n\
*** Update File: alpha.txt\n\
@@\n\
-alpha one\n\
+alpha one updated\n\
@@\n\
-alpha two\n\
+alpha two updated\n\
*** Update File: beta.txt\n\
@@\n\
-beta one\n\
+beta one updated\n\
*** End Patch\n";
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![
            tool("read_file", json!({ "path": "README.md" })),
            tool("grep", json!({ "pattern": "TODO" })),
        ]),
        MockStep::ToolCalls(vec![
            tool("apply_patch", json!({ "patch": patch })),
            tool(
                "run_command",
                json!({ "command": "echo ok", "shell": "cmd" }),
            ),
        ]),
        MockStep::Text("Đã xong.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[
        ("README.md", "TODO: demo\n"),
        ("alpha.txt", alpha),
        ("beta.txt", beta),
    ]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let workspace_id = host.open_workspace(workspace.path());
    let session_id = host.new_session(&workspace_id, "mock");
    let canary = format!("wa-canary-{}", uuid::Uuid::new_v4());
    let credential = host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": canary }),
    );
    assert!(credential.get("error").is_none(), "{credential}");

    prompt_turn(&mut host, &session_id, "Hãy đọc README rồi sửa hai tệp.");
    let completed = host.wait_for_turn_completed(&session_id, Duration::from_secs(60));
    let update = &completed["params"]["update"];
    assert_eq!(update["state"], "completed", "{completed}");
    assert_eq!(update["stop_reason"], "end_turn", "{completed}");

    let updates = host.session_updates(&session_id);
    let sequences: Vec<u64> = updates
        .iter()
        .map(|params| params["seq"].as_u64().expect("seq"))
        .collect();
    assert!(
        sequences.windows(2).all(|pair| pair[0] < pair[1]),
        "session seq must be strictly increasing: {sequences:?}"
    );
    assert!(
        updates.iter().any(|params| {
            params["update"]["type"] == "tool_call" && params["update"]["tool"] == "read_file"
        }),
        "read_file tool call not observed"
    );
    assert!(
        updates.iter().any(|params| {
            params["update"]["type"] == "tool_call" && params["update"]["tool"] == "grep"
        }),
        "grep tool call not observed"
    );
    assert!(
        updates
            .iter()
            .any(|params| params["update"]["type"] == "changeset_applied"),
        "changeset_applied not observed"
    );
    let applied = updates
        .iter()
        .find(|params| params["update"]["type"] == "changeset_applied")
        .expect("changeset_applied");
    assert_eq!(applied["update"]["source"], "agent");
    assert_eq!(applied["update"]["files"].as_array().map(Vec::len), Some(2));

    let workspace_updates = host.workspace_updates(&workspace_id);
    assert!(
        workspace_updates.iter().any(|params| {
            params["update"]["type"] == "files_changed"
                && params["update"]["source"] == "agent"
                && params["update"]["paths"]
                    .as_array()
                    .is_some_and(|paths| paths.iter().any(|path| path == "alpha.txt"))
        }),
        "workspace/update files_changed not observed: {workspace_updates:?}"
    );

    let list = host.request("changeset/list", json!({ "workspace_id": workspace_id }));
    let changesets = list["result"]["changesets"]
        .as_array()
        .expect("changeset list");
    assert_eq!(changesets.len(), 1, "{list}");
    assert_eq!(changesets[0]["review_state"], "unreviewed");
    assert_eq!(changesets[0]["files"], 2);
    let changeset_id = changesets[0]["changeset_id"].as_str().expect("id");

    let detail = host.request("changeset/get", json!({ "changeset_id": changeset_id }));
    let files = detail["result"]["files"].as_array().expect("files");
    assert_eq!(files.len(), 2, "{detail}");
    for file in files {
        assert!(
            file["hunks"]
                .as_array()
                .is_some_and(|hunks| !hunks.is_empty()),
            "get must expose hunks: {detail}"
        );
        assert!(file["pre_content_ref"].is_string(), "{detail}");
        assert!(file["post_content_ref"].is_string(), "{detail}");
    }
    let alpha_file = files
        .iter()
        .find(|file| file["path"] == "alpha.txt")
        .expect("alpha file");
    let blob = host.request(
        "blob/read",
        json!({
            "ref": alpha_file["pre_content_ref"],
            "offset": 0,
            "len": 4096,
        }),
    );
    assert!(blob.get("error").is_none(), "blob/read failed: {blob}");
    assert!(
        blob["result"]["content"]
            .as_str()
            .is_some_and(|content| content.contains("alpha one")),
        "{blob}"
    );

    let reviewed = host.request(
        "changeset/review",
        json!({
            "changeset_id": changeset_id,
            "scope": "file",
            "targets": ["alpha.txt"],
            "action": "revert",
        }),
    );
    assert!(reviewed.get("error").is_none(), "{reviewed}");
    assert!(
        reviewed["result"]["reverted"]
            .as_array()
            .is_some_and(|reverted| reverted.iter().any(|path| path == "alpha.txt")),
        "{reviewed}"
    );
    assert_eq!(
        String::from_utf8(workspace.read("alpha.txt")).unwrap(),
        alpha
    );
    assert_ne!(String::from_utf8(workspace.read("beta.txt")).unwrap(), beta);

    let status = host.shutdown();
    assert_eq!(status.code(), Some(0));
}

#[test]
fn apply_patch_move_reports_old_path_and_revert_restores_the_original() {
    let original = "move me\n";
    let patch = "*** Begin Patch\n\
*** Update File: old.txt\n\
*** Move to: new.txt\n\
*** End Patch\n";
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool("read_file", json!({ "path": "old.txt" }))]),
        MockStep::ToolCalls(vec![tool("apply_patch", json!({ "patch": patch }))]),
        MockStep::Text("Đã xong.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("old.txt", original)]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let workspace_id = host.open_workspace(workspace.path());
    let session_id = host.new_session(&workspace_id, "mock");
    let credential = host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "wa-rename-key-123456" }),
    );
    assert!(credential.get("error").is_none(), "{credential}");

    host.prompt(&session_id, "Đổi tên old.txt thành new.txt.");
    host.wait_for_turn_completed(&session_id, Duration::from_secs(60));
    assert!(!workspace.path().join("old.txt").exists());
    assert_eq!(
        String::from_utf8(workspace.read("new.txt")).unwrap(),
        original
    );

    let list = host.request("changeset/list", json!({ "workspace_id": workspace_id }));
    let changeset_id = list["result"]["changesets"][0]["changeset_id"]
        .as_str()
        .expect("changeset id")
        .to_string();
    assert_eq!(host.shutdown().code(), Some(0));

    let mut restarted = HostProcess::spawn(&profile);
    restarted.initialize();
    restarted.open_workspace(workspace.path());
    let detail = restarted.request("changeset/get", json!({ "changeset_id": changeset_id }));
    let file = &detail["result"]["files"][0];
    assert_eq!(file["path"], "new.txt", "{detail}");
    assert_eq!(file["old_path"], "old.txt", "{detail}");
    assert_eq!(file["status"], "renamed", "{detail}");

    let reviewed = restarted.request(
        "changeset/review",
        json!({
            "changeset_id": changeset_id,
            "scope": "file",
            "targets": ["new.txt"],
            "action": "revert",
        }),
    );
    assert!(reviewed.get("error").is_none(), "{reviewed}");
    assert!(
        !workspace.path().join("new.txt").exists(),
        "revert must remove the renamed destination"
    );
    assert_eq!(
        String::from_utf8(workspace.read("old.txt")).unwrap(),
        original
    );
    assert_eq!(restarted.shutdown().code(), Some(0));
}

#[test]
fn session_list_search_uses_item_previews() {
    let mock = MockProvider::start(vec![MockStep::Text("Xin chào.".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let workspace_id = host.open_workspace(workspace.path());
    let session_id = host.new_session(&workspace_id, "mock");
    host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "wa-search-key-123456" }),
    );
    host.prompt(&session_id, "Nội dung về máy học lượng tử.");
    host.wait_for_turn_completed(&session_id, Duration::from_secs(60));
    // The SQLite index is a projection updated after the event log, so the
    // item preview may land shortly after turn_completed on a loaded machine.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let found = loop {
        let found = host.request(
            "session/list",
            json!({ "workspace_id": workspace_id, "query": "lượng tử" }),
        );
        let listed = found["result"]["sessions"]
            .as_array()
            .expect("sessions")
            .iter()
            .any(|session| session["session_id"].as_str() == Some(session_id.as_str()));
        if listed || std::time::Instant::now() >= deadline {
            break found;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let sessions = found["result"]["sessions"].as_array().expect("sessions");
    assert!(
        sessions
            .iter()
            .any(|session| session["session_id"].as_str() == Some(session_id.as_str())),
        "{found}"
    );
    let missing = host.request(
        "session/list",
        json!({ "workspace_id": workspace_id, "query": "không-tồn-tại-xyz" }),
    );
    assert_eq!(
        missing["result"]["sessions"].as_array().map(Vec::len),
        Some(0)
    );
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn git_bash_default_asks_before_each_command_and_deny_blocks_execution() {
    let command = r#"grep 'hai' "two words.txt" | sed 's/hai/ba/' > result.txt && cat result.txt"#;
    let denied = "echo blocked > denied.txt";
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "run_command",
            json!({"command": command, "cwd": "src"}),
        )]),
        MockStep::ToolCalls(vec![tool(
            "run_command",
            json!({"command": denied, "shell": "bash"}),
        )]),
        MockStep::Text("Xong.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("src/two words.txt", "hai tiếng\n")]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let workspace_id = host.open_workspace(workspace.path());
    let session_id = host.new_session(&workspace_id, "mock");
    host.request(
        "debug/set_test_credential",
        json!({
            "provider_id": "mock", "value": "wa-test-key-123456"
        }),
    );
    host.prompt(&session_id, "Đọc nội dung bằng Bash.");
    let result = workspace.path().join("src/result.txt");
    for (line, decision) in [(command, "allow_once"), (denied, "deny")] {
        let request = host
            .wait_for_session_update(&session_id, Duration::from_secs(30), |update| {
                update["type"] == "permission_requested" && update["command"] == line
            })
            .expect("Bash requires approval for this command");
        let update = &request["params"]["update"];
        assert_eq!(update["category"], "bash_job_only", "{update}");
        // The card says what the command may do, not the name of the sandbox.
        assert!(
            update["summary"]
                .as_str()
                .is_some_and(|text| text.contains("có thể sửa cả tệp ngoài thư mục dự án")),
            "{update}"
        );
        if line == command {
            assert_eq!(update["paths"][0], "cwd = src");
            assert!(!result.exists());
        }
        let response = host.request(
            "permission/respond",
            json!({
                "request_id": update["request_id"],
                "approval_token": update["approval_token"],
                "decision": decision,
            }),
        );
        assert!(response.get("error").is_none(), "{response}");
    }
    let completed = host.wait_for_turn_completed(&session_id, Duration::from_secs(30));
    assert_eq!(completed["params"]["update"]["state"], "completed");
    assert_eq!(std::fs::read_to_string(result).unwrap().trim(), "ba tiếng");
    assert!(!workspace.path().join("denied.txt").exists());
    let requests = mock.requests();
    assert!(
        requests[0]["messages"]
            .to_string()
            .contains("Shell mặc định là Git Bash")
    );
    let manifest = requests[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["function"]["name"] == "run_command")
        .unwrap();
    assert!(
        manifest["function"]["parameters"]
            .to_string()
            .contains("bash")
    );
    assert!(
        manifest["function"]["description"]
            .as_str()
            .unwrap()
            .contains("Git Bash")
    );
    let output = requests[1]["messages"].to_string();
    for expected in [
        "shell: bash",
        "sandbox: job_only",
        "ba tiếng",
        "exit code: 0",
    ] {
        assert!(output.contains(expected), "missing {expected}");
    }
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn a_listed_read_runs_without_asking_until_the_repository_can_start_a_program() {
    let read = "git status --short && cat 'src/two words.txt'";
    let call = || {
        MockStep::ToolCalls(vec![tool(
            "run_command",
            json!({"command": read, "shell": "bash"}),
        )])
    };
    let mock = MockProvider::start(vec![
        call(),
        MockStep::Text("Đã xem.".to_string()),
        call(),
        MockStep::Text("Đã dừng.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("src/two words.txt", "hai tiếng\n")]);
    let created = std::os::windows::process::CommandExt::creation_flags(
        &mut std::process::Command::new("git"),
        0x0800_0000,
    )
    .args(["init", "-q"])
    .current_dir(workspace.path())
    .status()
    .expect("git init");
    assert!(created.success());
    std::fs::write(workspace.path().join("new.txt"), "mới").expect("untracked file");
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let workspace_id = host.open_workspace(workspace.path());
    let session_id = host.new_session(&workspace_id, "mock");
    host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "wa-test-key-123456" }),
    );

    // An unanswered question would keep the turn open until this times out.
    host.prompt(&session_id, "Xem trạng thái.");
    let completed = host.wait_for_turn_completed(&session_id, Duration::from_secs(30));
    assert_eq!(completed["params"]["update"]["state"], "completed");
    let output = mock.requests()[1]["messages"].to_string();
    for expected in ["?? new.txt", "?? src/", "hai tiếng", "exit code: 0"] {
        assert!(output.contains(expected), "missing {expected}: {output}");
    }

    let config = workspace.path().join(".git/config");
    let mut text = std::fs::read_to_string(&config).expect("git config");
    text.push_str("[core]\n\tfsmonitor = echo\n");
    std::fs::write(&config, text).expect("git config");
    host.prompt(&session_id, "Xem lại.");
    let request = host
        .wait_for_session_update(&session_id, Duration::from_secs(30), |update| {
            update["type"] == "permission_requested" && update["command"] == read
        })
        .expect("a repository that can start a program is asked about");
    let update = &request["params"]["update"];
    let response = host.request(
        "permission/respond",
        json!({
            "request_id": update["request_id"],
            "approval_token": update["approval_token"],
            "decision": "deny",
        }),
    );
    assert!(response.get("error").is_none(), "{response}");
    host.wait_for_turn_completed(&session_id, Duration::from_secs(30));
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn tc_m1_005_permission_is_single_use() {
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "run_command",
            json!({ "command": "npm install --help" }),
        )]),
        MockStep::Text("Đã kiểm tra.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let workspace_id = host.open_workspace(workspace.path());
    let session_id = host.new_session(&workspace_id, "mock");
    host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "wa-test-key-123456" }),
    );

    host.prompt(&session_id, "Cài gói giúp tôi.");
    let request = host
        .wait_for_session_update(&session_id, Duration::from_secs(30), |update| {
            update["type"] == "permission_requested"
        })
        .expect("permission requested");
    let update = &request["params"]["update"];
    assert_eq!(update["category"], "install_or_download", "{update}");
    let request_id = update["request_id"].as_str().expect("request id");
    let token = update["approval_token"].as_str().expect("token");

    let allowed = host.request(
        "permission/respond",
        json!({ "request_id": request_id, "approval_token": token, "decision": "allow_once" }),
    );
    assert!(allowed.get("error").is_none(), "{allowed}");
    let completed = host.wait_for_turn_completed(&session_id, Duration::from_secs(60));
    assert_eq!(completed["params"]["update"]["state"], "completed");

    let replay = host.request(
        "permission/respond",
        json!({ "request_id": request_id, "approval_token": token, "decision": "allow_once" }),
    );
    assert_eq!(error_code(&replay), "approval_invalid", "{replay}");

    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn tc_m1_006_cancel_stream_and_command_tree() {
    // A: cancel a stalled model stream.
    let stall = MockProvider::start(vec![MockStep::Stall]);
    let sleep = MockProvider::start(vec![MockStep::ToolCalls(vec![tool(
        "run_command",
        json!({
            "command": "$PID | Set-Content pid.txt; Start-Sleep -Seconds 30",
            "shell": "pwsh",
            "timeout_s": 120
        }),
    )])]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("stall".to_string(), stall.port),
        ("sleep".to_string(), sleep.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let workspace_id = host.open_workspace(workspace.path());
    host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "stall", "value": "wa-stall-key-123456" }),
    );
    host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "sleep", "value": "wa-sleep-key-123456" }),
    );

    let stream_session = host.new_session(&workspace_id, "stall");
    let stream_turn = host.prompt(&stream_session, "Hãy trả lời.");
    host.wait_for_session_update(&stream_session, Duration::from_secs(30), |update| {
        update["type"] == "agent_message_chunk"
    })
    .expect("first streamed chunk");
    host.request(
        "session/cancel",
        json!({ "session_id": stream_session, "turn_id": stream_turn }),
    );
    let completed = host.wait_for_turn_completed(&stream_session, Duration::from_secs(30));
    assert_eq!(completed["params"]["update"]["state"], "cancelled");
    assert_eq!(completed["params"]["update"]["stop_reason"], "cancelled");
    let again = host.request(
        "session/cancel",
        json!({ "session_id": stream_session, "turn_id": stream_turn }),
    );
    assert!(
        again.get("error").is_none(),
        "double cancel must be idempotent"
    );

    // B: cancel a running command; the Job Object kills the process tree.
    let command_session = host.new_session(&workspace_id, "sleep");
    let command_turn = host.prompt(&command_session, "Chạy lệnh dài.");
    let pid_path = workspace.path().join("pid.txt");
    let mut pid: Option<u32> = None;
    // The command may still hold the file open right after creating it.
    assert!(
        wait_until(Duration::from_secs(30), || {
            pid = std::fs::read_to_string(&pid_path)
                .ok()
                .and_then(|text| text.trim().parse().ok());
            pid.is_some()
        }),
        "command did not start"
    );
    let pid = pid.expect("pid");
    assert!(
        windagent_platform::job::is_process_alive(pid),
        "command process should be alive"
    );
    host.request(
        "session/cancel",
        json!({ "session_id": command_session, "turn_id": command_turn }),
    );
    let completed = host.wait_for_turn_completed(&command_session, Duration::from_secs(30));
    assert_eq!(completed["params"]["update"]["state"], "cancelled");
    assert!(
        wait_until(Duration::from_secs(10), || {
            !windagent_platform::job::is_process_alive(pid)
        }),
        "cancelled command process is still alive"
    );

    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn tc_m1_007_crash_recovery_interrupted_resume_and_journal_rollback() {
    let mock = MockProvider::start(vec![MockStep::Stall]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("victim.txt", "original\n")]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let workspace_id = host.open_workspace(workspace.path());
    let session_id = host.new_session(&workspace_id, "mock");
    host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "wa-crash-key-123456" }),
    );
    let turn_id = host.prompt(&session_id, "Bắt đầu một lượt dài.");
    host.wait_for_session_update(&session_id, Duration::from_secs(30), |update| {
        update["type"] == "agent_message_chunk"
    })
    .expect("turn started");
    std::thread::sleep(Duration::from_millis(600));
    host.kill();

    // Craft an unfinished ChangeSet journal: the target holds the post-image
    // but no `committed` record, so startup recovery must restore the
    // pre-image from the CAS.
    let pre = b"original\n";
    let post = b"half committed\n";
    let pre_hash = common::sha256_hex(pre);
    let post_hash = common::sha256_hex(post);
    let workspace_id_value = workspace_id.clone();
    let root = profile.root().to_path_buf();
    let object = root
        .join("data-v4")
        .join("objects")
        .join(&pre_hash[..2])
        .join(&pre_hash);
    std::fs::create_dir_all(object.parent().expect("object parent")).expect("create object dir");
    std::fs::write(&object, pre).expect("write pre-image");
    std::fs::write(workspace.path().join("victim.txt"), post).expect("write post-image");
    let journal_dir = root
        .join("data-v4")
        .join("journal")
        .join(&workspace_id_value);
    std::fs::create_dir_all(&journal_dir).expect("create journal dir");
    let journal = json!({
        "v": 1,
        "changeset_id": "cs-crash",
        "workspace_id": workspace_id_value,
        "workspace_root": workspace.path().to_string_lossy(),
        "created_ms": windagent_clock::now_ms().max(0) as u64,
        "source": "agent",
        "steps": [{
            "kind": "update",
            "path": "victim.txt",
            "pre_hash": pre_hash,
            "post_hash": post_hash,
        }],
    });
    std::fs::write(
        journal_dir.join("cs-crash.json"),
        serde_json::to_vec(&journal).expect("encode journal"),
    )
    .expect("write journal");

    // Restart with the same profile and a text answer for the resume turn.
    mock.set_steps(vec![MockStep::Text("Tiếp tục xong.".to_string())]);
    let mut restarted = HostProcess::spawn(&profile);
    restarted.initialize();
    restarted.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "wa-crash-key-123456" }),
    );
    let loaded = restarted.request(
        "session/load",
        json!({ "session_id": session_id, "limit": 500 }),
    );
    assert!(
        loaded.get("error").is_none(),
        "session/load failed: {loaded}"
    );
    let items = loaded["result"]["items"].as_array().expect("items");
    let interrupted = items.iter().find(|item| {
        item["update"]["type"] == "turn_completed"
            && item["update"]["turn_id"].as_str() == Some(turn_id.as_str())
    });
    let interrupted = interrupted.unwrap_or_else(|| panic!("interrupted turn not found: {loaded}"));
    assert_eq!(interrupted["update"]["state"], "interrupted");

    assert_eq!(
        String::from_utf8(workspace.read("victim.txt")).unwrap(),
        "original\n",
        "recovery must roll back the half-committed file"
    );

    let resumed = restarted.request(
        "session/resume",
        json!({ "session_id": session_id, "interrupted_turn_id": turn_id }),
    );
    assert!(resumed.get("error").is_none(), "resume failed: {resumed}");
    let new_turn = resumed["result"]["turn_id"]
        .as_str()
        .expect("resumed turn id")
        .to_string();
    assert_ne!(new_turn, turn_id);
    let started = restarted
        .wait_for_session_update(&session_id, Duration::from_secs(30), |update| {
            update["type"] == "turn_started"
                && update["turn_id"].as_str() == Some(new_turn.as_str())
        })
        .expect("resumed turn_started");
    assert_eq!(
        started["params"]["update"]["parent_turn_id"],
        turn_id.as_str()
    );
    let completed = restarted
        .wait_for_session_update(&session_id, Duration::from_secs(60), |update| {
            update["type"] == "turn_completed"
                && update["turn_id"].as_str() == Some(new_turn.as_str())
        })
        .expect("resumed turn_completed");
    assert_eq!(
        completed["params"]["update"]["state"], "completed",
        "{completed}"
    );

    assert_eq!(restarted.shutdown().code(), Some(0));
}

#[test]
fn tc_m1_012_workspace_storage_survives_index_rebuild() {
    let mock = MockProvider::start(vec![MockStep::Text("Xin chào.".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let workspace_id = host.open_workspace(workspace.path());
    let storage = host.request(
        "workspace/set_storage",
        json!({ "workspace_id": workspace_id, "mode": "workspace" }),
    );
    assert!(storage.get("error").is_none(), "{storage}");
    assert_eq!(
        std::fs::read_to_string(workspace.path().join(".windagent").join(".gitignore"))
            .expect("gitignore"),
        "*\n"
    );
    let session_id = host.new_session(&workspace_id, "mock");
    host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "wa-storage-key-123456" }),
    );
    host.prompt(&session_id, "Chào.");
    host.wait_for_turn_completed(&session_id, Duration::from_secs(60));
    let log_path = workspace
        .path()
        .join(".windagent")
        .join("data-v4")
        .join("sessions")
        .join(format!("{session_id}.jsonl"));
    if !log_path.is_file() {
        let mut found = Vec::new();
        for root in [workspace.path().to_path_buf(), profile.root().to_path_buf()] {
            let mut stack = vec![root];
            while let Some(directory) = stack.pop() {
                let Ok(entries) = std::fs::read_dir(&directory) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        stack.push(path);
                    } else if path
                        .extension()
                        .is_some_and(|extension| extension == "jsonl")
                    {
                        found.push(path);
                    }
                }
            }
        }
        panic!("workspace-local log missing: {log_path:?}; found {found:?}");
    }

    // The usage row is indexed after the session row, so once it is there the
    // list is complete too.
    let before_usage = wait_usage(&mut host);
    let before_sessions = host.request(
        "session/list",
        json!({ "workspace_id": workspace_id, "limit": 50 }),
    )["result"]["sessions"]
        .clone();

    assert_eq!(host.shutdown().code(), Some(0));
    for suffix in ["", "-wal", "-shm"] {
        let path = profile
            .root()
            .join("data-v4")
            .join(format!("session.db{suffix}"));
        let _ = std::fs::remove_file(path);
    }

    let mut restarted = HostProcess::spawn(&profile);
    restarted.initialize();
    let after_sessions = restarted.request(
        "session/list",
        json!({ "workspace_id": workspace_id, "limit": 50 }),
    )["result"]["sessions"]
        .clone();
    assert_eq!(
        after_sessions, before_sessions,
        "session/list after rebuild"
    );
    let after_usage = wait_usage(&mut restarted);
    assert_eq!(after_usage, before_usage, "usage/summary after rebuild");
    let loaded = restarted.request(
        "session/load",
        json!({ "session_id": session_id, "limit": 500 }),
    );
    assert!(
        loaded.get("error").is_none(),
        "session/load after rebuild: {loaded}"
    );
    assert!(
        loaded["result"]["items"]
            .as_array()
            .is_some_and(|items| !items.is_empty()),
        "{loaded}"
    );
    assert_eq!(restarted.shutdown().code(), Some(0));
}

fn wait_usage(host: &mut HostProcess) -> Value {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let usage = host.request(
            "usage/summary",
            json!({ "from": 0, "to": 9_007_199_254_740_991u64, "group_by": "provider" }),
        );
        let groups = usage["result"]["groups"].clone();
        if groups.as_array().is_some_and(|groups| !groups.is_empty()) {
            return groups;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "usage data did not appear: {usage}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn tc_m1_018_key_never_leaks_to_disk_or_frames() {
    let mock = MockProvider::start(vec![MockStep::Text("Đã trả lời.".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let workspace_id = host.open_workspace(workspace.path());
    let session_id = host.new_session(&workspace_id, "mock");
    let canary = format!("wa-canary-{}", uuid::Uuid::new_v4());
    let credential = host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": canary }),
    );
    assert!(credential.get("error").is_none(), "{credential}");
    // Reading the credential status and model list must not echo the key.
    let status = host.request("credentials/status", json!({}));
    assert!(status.get("error").is_none(), "{status}");
    let models = host.request("models/list", json!({}));
    assert!(models.get("error").is_none(), "{models}");

    host.prompt(&session_id, "Chào.");
    host.wait_for_turn_completed(&session_id, Duration::from_secs(60));
    assert_eq!(host.shutdown().code(), Some(0));

    let forbidden = canary.clone();
    let frames = serde_json::to_string(&host.received_frames()).expect("frames");
    assert!(
        !frames.contains(&forbidden),
        "the key appeared in a protocol frame"
    );
    let hits = common::scan_tree_for(profile.root(), &canary);
    assert!(hits.is_empty(), "the key appeared in {hits:?}");
    let authorization = mock.authorization_header().unwrap_or_default();
    assert!(
        authorization.contains(&canary),
        "the mock provider must have received the key in its request"
    );
}

#[test]
fn fs_write_is_rejected_while_a_turn_runs() {
    let mock = MockProvider::start(vec![MockStep::Stall]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let workspace_id = host.open_workspace(workspace.path());
    let session_id = host.new_session(&workspace_id, "mock");
    host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "wa-busy-key-123456" }),
    );
    let turn_id = host.prompt(&session_id, "Bắt đầu.");
    host.wait_for_session_update(&session_id, Duration::from_secs(30), |update| {
        update["type"] == "agent_message_chunk"
    })
    .expect("turn started");
    let blocked = host.request(
        "fs/write",
        json!({
            "workspace_id": workspace_id,
            "path": "README.md",
            "base_version": { "sha256": "0".repeat(64), "size": 0, "mtime_ms": 0 },
            "content": "changed\n",
        }),
    );
    assert_eq!(error_code(&blocked), "workspace_busy", "{blocked}");
    // The desktop shows the edit lock from this notification (WB-10).
    let lock = host
        .workspace_updates(&workspace_id)
        .into_iter()
        .find(|update| update["update"]["type"] == "lock_changed");
    let lock = lock.expect("lock_changed is sent while a turn runs");
    assert_eq!(lock["update"]["locked"], true, "{lock}");
    assert_eq!(lock["update"]["by_turn_id"], turn_id.as_str(), "{lock}");
    assert_eq!(
        blocked
            .pointer("/error/data/turn_id")
            .and_then(Value::as_str),
        Some(turn_id.as_str())
    );
    let _ = host.request(
        "session/cancel",
        json!({ "session_id": session_id, "turn_id": turn_id }),
    );
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn review_survives_a_host_restart() {
    let original = "one\ntwo\n";
    let patch = "*** Begin Patch\n*** Update File: note.txt\n@@\n-one\n+ONE\n*** End Patch\n";
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![
            tool("read_file", json!({ "path": "note.txt" })),
            tool("apply_patch", json!({ "patch": patch })),
        ]),
        MockStep::Text("Xong.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("note.txt", original)]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let workspace_id = host.open_workspace(workspace.path());
    let session_id = host.new_session(&workspace_id, "mock");
    host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "wa-review-key-123456" }),
    );
    host.prompt(&session_id, "Sửa note.txt.");
    host.wait_for_turn_completed(&session_id, Duration::from_secs(60));
    let list = host.request("changeset/list", json!({ "workspace_id": workspace_id }));
    let changeset_id = list["result"]["changesets"][0]["changeset_id"]
        .as_str()
        .expect("changeset id")
        .to_string();
    assert_eq!(host.shutdown().code(), Some(0));

    let mut restarted = HostProcess::spawn(&profile);
    restarted.initialize();
    restarted.open_workspace(workspace.path());
    let list = restarted.request("changeset/list", json!({ "workspace_id": workspace_id }));
    let changesets = list["result"]["changesets"].as_array().expect("changesets");
    assert_eq!(changesets.len(), 1, "{list}");
    assert_eq!(changesets[0]["review_state"], "unreviewed");
    let detail = restarted.request("changeset/get", json!({ "changeset_id": changeset_id }));
    assert!(
        detail["result"]["files"][0]["hunks"]
            .as_array()
            .is_some_and(|hunks| !hunks.is_empty()),
        "hunks must be rebuilt from CAS: {detail}"
    );
    let reviewed = restarted.request(
        "changeset/review",
        json!({ "changeset_id": changeset_id, "scope": "all", "targets": [], "action": "revert" }),
    );
    assert!(reviewed.get("error").is_none(), "{reviewed}");
    assert_eq!(
        String::from_utf8(workspace.read("note.txt")).unwrap(),
        original
    );
    assert_eq!(restarted.shutdown().code(), Some(0));
}

#[test]
fn disabled_models_survive_restart_and_can_be_reenabled() {
    let profile = ProfileFixture::new();
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let mut settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    let disabled = json!([{"provider_id":"openrouter", "model_id":"example/model"}]);
    settings["disabled_models"] = disabled.clone();
    let paid = json!([{"provider_id":"openrouter", "model_id":"example/paid"}]);
    settings["enabled_paid_models"] = paid.clone();
    let updated = host.request("settings/update", json!({ "settings": settings }));
    assert!(updated.get("error").is_none(), "{updated}");
    assert_eq!(host.shutdown().code(), Some(0));
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let mut saved = host.request("settings/get", json!({}))["result"]["settings"].clone();
    assert_eq!(saved["disabled_models"], disabled);
    assert_eq!(saved["enabled_paid_models"], paid);
    saved["disabled_models"] = json!([]);
    let updated = host.request("settings/update", json!({ "settings": saved }));
    assert!(updated.get("error").is_none(), "{updated}");
    let result = host.request("settings/get", json!({}));
    assert!(
        result["result"]["settings"]
            .get("disabled_models")
            .is_none()
    );
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn settings_get_update_persists_and_validates() {
    let profile = ProfileFixture::new();
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let initial = host.request("settings/get", json!({}));
    assert_eq!(initial["result"]["settings"]["max_steps"], 200, "{initial}");
    let mut settings = initial["result"]["settings"].clone();
    settings["max_steps"] = json!(350);
    settings["command_timeout_s"] = json!(60);
    let updated = host.request("settings/update", json!({ "settings": settings }));
    assert!(updated.get("error").is_none(), "{updated}");
    let read_back = host.request("settings/get", json!({}));
    assert_eq!(read_back["result"]["settings"]["max_steps"], 350);
    let persisted = std::fs::read_to_string(profile.root().join("config").join("settings.json"))
        .expect("settings file");
    assert!(persisted.contains("350"), "{persisted}");

    let mut invalid = read_back["result"]["settings"].clone();
    invalid["max_steps"] = json!(0);
    let rejected = host.request("settings/update", json!({ "settings": invalid }));
    assert_eq!(error_code(&rejected), "invalid_params", "{rejected}");
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn providers_upsert_and_remove_update_the_catalog() {
    let profile = ProfileFixture::new();
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let listed = host.request("providers/list", json!({}));
    let providers = listed["result"]["providers"].as_array().expect("providers");
    assert!(
        providers
            .iter()
            .any(|provider| provider["id"] == "nvidia" && provider["builtin"] == true)
    );
    let added = host.request(
        "providers/upsert",
        json!({
            "id": "local-test",
            "name": "Local test",
            "protocol": "openai_chat",
            "base_url": "http://127.0.0.1:9/v1",
            "auth": "bearer",
        }),
    );
    assert!(added.get("error").is_none(), "{added}");
    let listed = host.request("providers/list", json!({}));
    assert!(
        listed["result"]["providers"]
            .as_array()
            .is_some_and(|providers| providers
                .iter()
                .any(|provider| provider["id"] == "local-test" && provider["builtin"] == false))
    );
    let insecure = host.request(
        "providers/upsert",
        json!({
            "id": "insecure",
            "name": "Insecure",
            "protocol": "openai_chat",
            "base_url": "http://example.com/v1",
            "auth": "bearer",
        }),
    );
    assert_eq!(error_code(&insecure), "invalid_params", "{insecure}");
    host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "local-test", "value": "wa-custom-key-123456" }),
    );
    let before_remove = host.request("credentials/status", json!({}));
    assert!(
        before_remove["result"].as_array().is_some_and(|rows| rows
            .iter()
            .any(|row| row["provider_id"] == "local-test" && row["has_key"] == true)),
        "{before_remove}"
    );
    let removed = host.request("providers/remove", json!({ "id": "local-test" }));
    assert!(removed.get("error").is_none(), "{removed}");
    // Re-adding the same custom provider must not inherit the deleted provider's old key.
    let readded = host.request(
        "providers/upsert",
        json!({
            "id": "local-test",
            "name": "Local test",
            "protocol": "openai_chat",
            "base_url": "http://127.0.0.1:9/v1",
            "auth": "bearer",
        }),
    );
    assert!(readded.get("error").is_none(), "{readded}");
    let after_readd = host.request("credentials/status", json!({}));
    assert!(
        after_readd["result"].as_array().is_some_and(|rows| rows
            .iter()
            .any(|row| row["provider_id"] == "local-test" && row["has_key"] == false)),
        "removed custom provider key must be cleaned up: {after_readd}"
    );
    let removed = host.request("providers/remove", json!({ "id": "local-test" }));
    assert!(removed.get("error").is_none(), "{removed}");
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn models_refresh_merges_the_provider_list() {
    let mock = MockProvider::start(vec![MockStep::Text("ok".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "wa-refresh-key-123456" }),
    );
    let refreshed = host.request("models/refresh", json!({ "provider_id": "mock" }));
    assert!(refreshed.get("error").is_none(), "{refreshed}");
    assert_eq!(
        refreshed["result"]["models"].as_u64(),
        Some(1),
        "single-provider refresh must return only that provider's refreshed model count: {refreshed}"
    );
    let models = host.request("models/list", json!({}));
    assert!(
        models["result"]["models"]
            .as_array()
            .is_some_and(|models| models
                .iter()
                .any(|model| model["provider_id"] == "mock" && model["has_key"] == true)),
        "{models}"
    );
    let deleted = host.request("credentials/delete", json!({ "provider_id": "mock" }));
    assert!(deleted.get("error").is_none(), "{deleted}");
    let status = host.request("credentials/status", json!({}));
    assert!(
        status["result"].as_array().is_some_and(|statuses| statuses
            .iter()
            .any(|status| status["provider_id"] == "mock" && status["has_key"] == false)),
        "{status}"
    );
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn shutdown_with_a_running_turn_finishes_within_deadline() {
    let mock = MockProvider::start(vec![MockStep::Stall]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let workspace_id = host.open_workspace(workspace.path());
    let session_id = host.new_session(&workspace_id, "mock");
    host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "wa-shutdown-key-123456" }),
    );
    let turn_id = host.prompt(&session_id, "Bắt đầu.");
    host.wait_for_session_update(&session_id, Duration::from_secs(30), |update| {
        update["type"] == "agent_message_chunk"
    })
    .expect("stream started");

    let started = std::time::Instant::now();
    let response = host.request("shutdown", json!({}));
    assert!(response.get("error").is_none(), "{response}");
    let status = host
        .wait_for_exit(Duration::from_millis(2500))
        .expect("host exits after shutdown");
    assert_eq!(status.code(), Some(0));
    assert!(
        started.elapsed() < Duration::from_millis(2500),
        "shutdown took {:?}",
        started.elapsed()
    );
    // Closing the app is not a user cancel: the turn stays resumable (WB-04).
    let finished = host
        .session_updates(&session_id)
        .into_iter()
        .find(|params| {
            params["update"]["type"] == "turn_completed"
                && params["update"]["turn_id"].as_str() == Some(turn_id.as_str())
        })
        .expect("turn_completed before exit");
    assert_eq!(finished["update"]["state"], "interrupted", "{finished}");
    assert_eq!(finished["update"]["stop_reason"], "shutdown", "{finished}");

    let mut restarted = HostProcess::spawn(&profile);
    restarted.initialize();
    let resumed = restarted.request(
        "session/resume",
        json!({ "session_id": session_id, "interrupted_turn_id": turn_id }),
    );
    assert!(resumed.get("error").is_none(), "{resumed}");
    let _ = restarted.request("session/cancel", json!({ "session_id": session_id }));
    assert_eq!(restarted.shutdown().code(), Some(0));
}

/// Runs the shutdown-while-index-pending scenario: create a session + stalled
/// turn while the index is still Pending (debug delay), shut down, restart and
/// resume the interrupted turn. The session row must be durable either through
/// the bounded wait for the index or through the rebuild marker.
fn shutdown_while_index_pending(profile: &ProfileFixture, delay_ms: &str) {
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let mut host = HostProcess::spawn_with_env(
        profile,
        true,
        &[("WINDAGENT_TEST_INDEX_DELAY_MS", delay_ms.to_string())],
    );
    host.initialize();
    let workspace_id = host.open_workspace(workspace.path());
    let session_id = host.new_session(&workspace_id, "mock");
    let cred = host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "wa-shutdown-key-123456" }),
    );
    assert!(cred.get("error").is_none(), "{cred}");
    let turn_id = host.prompt(&session_id, "Bắt đầu.");
    host.wait_for_session_update(&session_id, Duration::from_secs(30), |update| {
        update["type"] == "agent_message_chunk"
    })
    .expect("stream started");
    let started = std::time::Instant::now();
    let response = host.request("shutdown", json!({}));
    assert!(response.get("error").is_none(), "{response}");
    let status = host
        .wait_for_exit(Duration::from_millis(2500))
        .expect("host exits after shutdown");
    assert_eq!(status.code(), Some(0));
    assert!(
        started.elapsed() < Duration::from_millis(2500),
        "shutdown took {:?}",
        started.elapsed()
    );

    let mut restarted = HostProcess::spawn(profile);
    restarted.initialize();
    let resumed = restarted.request(
        "session/resume",
        json!({ "session_id": session_id, "interrupted_turn_id": turn_id }),
    );
    assert!(resumed.get("error").is_none(), "{resumed}");
    let _ = restarted.request("session/cancel", json!({ "session_id": session_id }));
    assert_eq!(restarted.shutdown().code(), Some(0));
}

#[test]
fn shutdown_persists_session_created_while_index_is_pending() {
    let mock = MockProvider::start(vec![MockStep::Stall]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    // First run creates a valid index database for the profile so the next
    // starts do not rebuild it (`needs_rebuild` is false).
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let mut first = HostProcess::spawn(&profile);
    first.initialize();
    let first_ws = first.open_workspace(workspace.path());
    let _ = first.new_session(&first_ws, "mock");
    assert_eq!(first.shutdown().code(), Some(0));

    // Index becomes ready within the shutdown budget (600 ms delay).
    shutdown_while_index_pending(&profile, "600");
    // Index is still pending when shutdown gives up (5 s delay): the leftover
    // marker forces a rebuild from the flushed session log on the next start.
    shutdown_while_index_pending(&profile, "5000");
}

#[test]
fn review_notes_add_list_resolve_update_delete_and_survive_restart() {
    let original = "one\ntwo\nthree\nfour\n";
    let patch = "*** Begin Patch\n*** Update File: note.txt\n@@\n-one\n+ONE\n*** End Patch\n";
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![
            tool("read_file", json!({ "path": "note.txt" })),
            tool("apply_patch", json!({ "patch": patch })),
        ]),
        MockStep::Text("Xong.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("note.txt", original)]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let workspace_id = host.open_workspace(workspace.path());
    let session_id = host.new_session(&workspace_id, "mock");
    let cred = host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "wa-review-note-key-123456" }),
    );
    assert!(cred.get("error").is_none(), "{cred}");
    // The loopback fixture has no price metadata. Opt in only in this test profile.
    let mut settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    settings["enabled_paid_models"] = json!([{ "provider_id": "mock", "model_id": "mock" }]);
    let saved = host.request("settings/update", json!({ "settings": settings }));
    assert!(saved.get("error").is_none(), "{saved}");
    host.prompt(&session_id, "Sửa note.txt.");
    host.wait_for_turn_completed(&session_id, Duration::from_secs(60));
    let list = host.request("changeset/list", json!({ "workspace_id": workspace_id }));
    let changeset_id = list["result"]["changesets"][0]["changeset_id"]
        .as_str()
        .expect("changeset id")
        .to_string();

    let add_body = json!({
        "changeset_id": changeset_id,
        "path": "note.txt",
        "start_line": 2,
        "end_line": 2,
        "side": "new",
        "body": "Giải thích dòng hai.",
        "request_id": "req-add-1"
    });
    let added = host.request("review/note.add", add_body.clone());
    assert!(added.get("error").is_none(), "{added}");
    let note_id = added["result"]["note"]["id"]
        .as_str()
        .expect("note id")
        .to_string();
    assert!(note_id.starts_with("note_"), "{note_id}");
    assert_eq!(added["result"]["note"]["anchor"]["line_text"], "two");
    assert_eq!(added["result"]["note"]["anchor"]["outdated"], false);
    assert_eq!(added["result"]["note"]["resolved"], false);

    // Same request_id + same payload replays the stored receipt.
    let replay = host.request("review/note.add", add_body);
    assert_eq!(
        replay["result"]["note"]["id"].as_str(),
        Some(note_id.as_str()),
        "{replay}"
    );
    // Same request_id + different payload is a conflict.
    let conflict = host.request(
        "review/note.add",
        json!({
            "changeset_id": changeset_id,
            "path": "note.txt",
            "start_line": 2,
            "end_line": 2,
            "side": "new",
            "body": "Nội dung khác.",
            "request_id": "req-add-1"
        }),
    );
    assert_eq!(error_code(&conflict), "request_conflict", "{conflict}");

    let listed = host.request("review/note.list", json!({ "changeset_id": changeset_id }));
    let notes = listed["result"]["notes"].as_array().expect("notes");
    assert_eq!(notes.len(), 1, "{listed}");
    assert_eq!(notes[0]["id"].as_str(), Some(note_id.as_str()));
    assert_eq!(notes[0]["start_line"], 2);

    let updated = host.request(
        "review/note.update",
        json!({ "note_id": note_id, "body": "Nội dung mới.", "request_id": "req-upd-1" }),
    );
    assert_eq!(
        updated["result"]["note"]["body"], "Nội dung mới.",
        "{updated}"
    );

    let resolved = host.request(
        "review/note.resolve",
        json!({ "note_id": note_id, "resolved": true, "request_id": "req-res-1" }),
    );
    assert_eq!(resolved["result"]["note"]["resolved"], true, "{resolved}");
    let listed = host.request("review/note.list", json!({ "changeset_id": changeset_id }));
    assert_eq!(listed["result"]["notes"][0]["resolved"], true, "{listed}");
    assert_eq!(host.shutdown().code(), Some(0));

    let mut restarted = HostProcess::spawn(&profile);
    restarted.initialize();
    restarted.open_workspace(workspace.path());
    let listed = restarted.request("review/note.list", json!({ "changeset_id": changeset_id }));
    let notes = listed["result"]["notes"]
        .as_array()
        .expect("notes after restart");
    assert_eq!(notes.len(), 1, "{listed}");
    assert_eq!(notes[0]["body"], "Nội dung mới.");
    assert_eq!(notes[0]["resolved"], true);
    assert_eq!(notes[0]["anchor"]["line_text"], "two");

    let deleted = restarted.request(
        "review/note.delete",
        json!({ "note_id": note_id, "request_id": "req-del-1" }),
    );
    assert!(deleted.get("error").is_none(), "{deleted}");
    let listed = restarted.request("review/note.list", json!({ "changeset_id": changeset_id }));
    assert_eq!(
        listed["result"]["notes"].as_array().map(Vec::len),
        Some(0),
        "{listed}"
    );
    assert_eq!(restarted.shutdown().code(), Some(0));
}
