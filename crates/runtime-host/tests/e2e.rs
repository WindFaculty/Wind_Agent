//! End-to-end tests that spawn the real runtime-host binary (TC-M1-003/005/
//! 006/007/012/018). The mock provider is an in-process axum server speaking
//! OpenAI chat SSE.

mod common;

use std::time::Duration;

use common::v4::Client;
use common::{
    HostProcess, MockProvider, MockStep, ProfileFixture, WorkspaceFixture, error_code, tool,
    wait_until,
};
use serde_json::{Value, json};

fn prompt_turn(client: &mut Client, session_id: &str, text: &str) -> String {
    client.prompt(session_id, text)
}

fn find_session_log(root: &std::path::Path, session_id: &str) -> Option<std::path::PathBuf> {
    let target = format!("{session_id}.jsonl");
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.file_name().and_then(|name| name.to_str()) == Some(target.as_str()) {
                return Some(path);
            }
        }
    }
    None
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
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[
        ("README.md", "TODO: demo\n"),
        ("alpha.txt", alpha),
        ("beta.txt", beta),
    ]);
    let (mut client, _) = Client::open(&profile);
    let workspace_id = client.open_workspace(workspace.path());
    let session_id = client.new_session(&workspace_id, "mock");
    let session_topic = format!("session:{session_id}");
    let workspace_topic = format!("workspace:{workspace_id}");
    client.subscribe(&[&session_topic, &workspace_topic]);

    let turn_id = prompt_turn(&mut client, &session_id, "Hãy đọc README rồi sửa hai tệp.");
    let completed = client.wait_for_turn_end(&session_id, &turn_id, Duration::from_secs(60));
    assert_eq!(completed["state"], "completed", "{completed}");
    assert!(
        completed.get("error").is_none_or(Value::is_null),
        "{completed}"
    );

    let updates = client.topic_events(&session_topic);
    let sequences: Vec<u64> = updates
        .iter()
        .map(|params| params["seq"].as_u64().expect("seq"))
        .collect();
    assert!(!sequences.is_empty(), "expected session events");
    assert!(
        sequences.windows(2).all(|pair| pair[0] < pair[1]),
        "session seq must be strictly increasing: {sequences:?}"
    );
    assert!(
        updates.iter().any(|params| {
            params["type"] == "item.added"
                && params["data"]["body"]["type"] == "tool_call"
                && params["data"]["body"]["tool"] == "read_file"
        }),
        "read_file tool call not observed"
    );
    assert!(
        updates.iter().any(|params| {
            params["type"] == "item.added"
                && params["data"]["body"]["type"] == "tool_call"
                && params["data"]["body"]["tool"] == "grep"
        }),
        "grep tool call not observed"
    );
    let applied = updates
        .iter()
        .find(|params| params["type"] == "item.added" && params["data"]["body"]["type"] == "change")
        .expect("change item not observed");
    assert_eq!(
        applied["data"]["body"]["files"].as_array().map(Vec::len),
        Some(2)
    );

    let files_changed = client.event_where(&workspace_topic, "files.changed", |data| {
        data["source"] == "agent"
            && data["paths"]
                .as_array()
                .is_some_and(|paths| paths.iter().any(|path| path == "alpha.txt"))
    });
    assert_eq!(files_changed["external"], false, "{files_changed}");

    let list = client.call("change.list", json!({ "workspace_id": workspace_id }));
    let changes = list["items"].as_array().expect("change list");
    assert_eq!(changes.len(), 1, "{list}");
    assert_eq!(changes[0]["review_state"], "unreviewed");
    assert_eq!(changes[0]["source"], "agent");
    assert_eq!(changes[0]["files"].as_array().map(Vec::len), Some(2));
    let change_id = changes[0]["change_id"].as_str().expect("id").to_string();

    let detail = client.call("change.get", json!({ "change_id": change_id }));
    let files = detail["files"].as_array().expect("files");
    assert_eq!(files.len(), 2, "{detail}");
    for file in files {
        assert!(
            file["hunks"]
                .as_array()
                .is_some_and(|hunks| !hunks.is_empty()),
            "get must expose hunks: {detail}"
        );
        assert!(file["before"].is_string(), "{detail}");
        assert!(file["after"].is_string(), "{detail}");
    }
    let alpha_file = files
        .iter()
        .find(|file| file["path"] == "alpha.txt")
        .expect("alpha file");
    let blob = client.call(
        "blob.read",
        json!({
            "blob_id": alpha_file["before"],
            "offset": 0,
            "max_bytes": 4096,
        }),
    );
    assert!(
        blob["data"]
            .as_str()
            .is_some_and(|content| content.contains("alpha one")),
        "{blob}"
    );

    let reviewed = client.call(
        "change.review",
        json!({
            "change_id": change_id,
            "target": { "kind": "files", "paths": ["alpha.txt"] },
            "action": "revert",
        }),
    );
    assert!(
        reviewed["reverted"]
            .as_array()
            .is_some_and(|reverted| reverted.iter().any(|path| path == "alpha.txt")),
        "{reviewed}"
    );
    assert_eq!(
        String::from_utf8(workspace.read("alpha.txt")).unwrap(),
        alpha
    );
    assert_ne!(String::from_utf8(workspace.read("beta.txt")).unwrap(), beta);

    client.close();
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
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("old.txt", original)]);
    let (mut client, _) = Client::open(&profile);
    let workspace_id = client.open_workspace(workspace.path());
    let session_id = client.new_session(&workspace_id, "mock");
    let session_topic = format!("session:{session_id}");
    client.subscribe(&[&session_topic]);

    let turn_id = client.prompt(&session_id, "Đổi tên old.txt thành new.txt.");
    client.wait_for_turn_end(&session_id, &turn_id, Duration::from_secs(60));
    assert!(!workspace.path().join("old.txt").exists());
    assert_eq!(
        String::from_utf8(workspace.read("new.txt")).unwrap(),
        original
    );

    let list = client.call("change.list", json!({ "workspace_id": workspace_id }));
    let change_id = list["items"][0]["change_id"]
        .as_str()
        .expect("change id")
        .to_string();
    client.close();

    let (mut restarted, _) = Client::open(&profile);
    restarted.open_workspace(workspace.path());
    let detail = restarted.call("change.get", json!({ "change_id": change_id }));
    let file = &detail["files"][0];
    assert_eq!(file["path"], "new.txt", "{detail}");
    assert_eq!(file["old_path"], "old.txt", "{detail}");
    assert_eq!(file["kind"], "renamed", "{detail}");

    let reviewed = restarted.call(
        "change.review",
        json!({
            "change_id": change_id,
            "target": { "kind": "files", "paths": ["new.txt"] },
            "action": "revert",
        }),
    );
    assert!(
        reviewed["reverted"]
            .as_array()
            .is_some_and(|reverted| reverted.iter().any(|path| path == "new.txt")),
        "{reviewed}"
    );
    assert!(
        !workspace.path().join("new.txt").exists(),
        "revert must remove the renamed destination"
    );
    assert_eq!(
        String::from_utf8(workspace.read("old.txt")).unwrap(),
        original
    );
    restarted.close();
}

#[test]
fn session_list_search_uses_item_previews() {
    let mock = MockProvider::start(vec![MockStep::Text("Xin chào.".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let (mut client, _) = Client::open(&profile);
    let workspace_id = client.open_workspace(workspace.path());
    let session_id = client.new_session(&workspace_id, "mock");
    let session_topic = format!("session:{session_id}");
    client.subscribe(&[&session_topic]);
    let turn_id = client.prompt(&session_id, "Nội dung về máy học lượng tử.");
    client.wait_for_turn_end(&session_id, &turn_id, Duration::from_secs(60));
    // The SQLite index is a projection updated after the event log, so the
    // item preview may land shortly after turn completion on a loaded machine.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let found = loop {
        let found = client.call(
            "session.list",
            json!({ "workspace_id": workspace_id, "query": "lượng tử" }),
        );
        let listed = found["items"]
            .as_array()
            .expect("sessions")
            .iter()
            .any(|session| session["session_id"].as_str() == Some(session_id.as_str()));
        if listed || std::time::Instant::now() >= deadline {
            break found;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let sessions = found["items"].as_array().expect("sessions");
    assert!(
        sessions
            .iter()
            .any(|session| session["session_id"].as_str() == Some(session_id.as_str())),
        "{found}"
    );
    let missing = client.call(
        "session.list",
        json!({ "workspace_id": workspace_id, "query": "không-tồn-tại-xyz" }),
    );
    assert_eq!(missing["items"].as_array().map(Vec::len), Some(0));
    client.close();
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
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("src/two words.txt", "hai tiếng\n")]);
    let (mut client, _) = Client::open(&profile);
    let workspace_id = client.open_workspace(workspace.path());
    let session_id = client.new_session(&workspace_id, "mock");
    let session_topic = format!("session:{session_id}");
    client.subscribe(&[&session_topic, "approval"]);
    let turn_id = client.prompt(&session_id, "Đọc nội dung bằng Bash.");
    let result = workspace.path().join("src/result.txt");
    for (line, decision) in [(command, "allow"), (denied, "deny")] {
        let approval = client.event_where("approval", "approval.requested", |data| {
            data["source"]["session_id"] == session_id.as_str() && data["command"] == line
        });
        assert_eq!(approval["category"], "command", "{approval}");
        // The card says what the command may do, not the name of the sandbox.
        assert!(
            approval["summary"]
                .as_str()
                .is_some_and(|text| text.contains("có thể sửa cả tệp ngoài thư mục dự án")),
            "{approval}"
        );
        if line == command {
            assert_eq!(approval["paths"][0], "cwd = src");
            assert!(!result.exists());
        }
        client.call(
            "approval.decide",
            json!({
                "approval_id": approval["approval_id"],
                "decision": decision,
            }),
        );
    }
    let completed = client.wait_for_turn_end(&session_id, &turn_id, Duration::from_secs(30));
    assert_eq!(completed["state"], "completed", "{completed}");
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
    client.close();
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
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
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
    let (mut client, _) = Client::open(&profile);
    let workspace_id = client.open_workspace(workspace.path());
    let session_id = client.new_session(&workspace_id, "mock");
    let session_topic = format!("session:{session_id}");
    client.subscribe(&[&session_topic, "approval"]);

    // An unanswered question would keep the turn open until this times out.
    let turn1 = client.prompt(&session_id, "Xem trạng thái.");
    let completed = client.wait_for_turn_end(&session_id, &turn1, Duration::from_secs(30));
    assert_eq!(completed["state"], "completed", "{completed}");
    let output = mock.requests()[1]["messages"].to_string();
    for expected in ["?? new.txt", "?? src/", "hai tiếng", "exit code: 0"] {
        assert!(output.contains(expected), "missing {expected}: {output}");
    }

    let config = workspace.path().join(".git/config");
    let mut text = std::fs::read_to_string(&config).expect("git config");
    text.push_str("[core]\n\tfsmonitor = echo\n");
    std::fs::write(&config, text).expect("git config");
    let turn2 = client.prompt(&session_id, "Xem lại.");
    let approval = client.event_where("approval", "approval.requested", |data| {
        data["source"]["session_id"] == session_id.as_str() && data["command"] == read
    });
    client.call(
        "approval.decide",
        json!({
            "approval_id": approval["approval_id"],
            "decision": "deny",
        }),
    );
    client.wait_for_turn_end(&session_id, &turn2, Duration::from_secs(30));
    client.close();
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
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let (mut client, _) = Client::open(&profile);
    let workspace_id = client.open_workspace(workspace.path());
    let session_id = client.new_session(&workspace_id, "mock");
    let session_topic = format!("session:{session_id}");
    client.subscribe(&[&session_topic, "approval"]);

    let turn_id = client.prompt(&session_id, "Cài gói giúp tôi.");
    let approval = client.event_where("approval", "approval.requested", |data| {
        data["source"]["session_id"] == session_id.as_str()
    });
    assert_eq!(approval["category"], "install_or_download", "{approval}");
    let approval_id = approval["approval_id"]
        .as_str()
        .expect("approval id")
        .to_string();

    client.call(
        "approval.decide",
        json!({ "approval_id": approval_id, "decision": "allow" }),
    );
    let completed = client.wait_for_turn_end(&session_id, &turn_id, Duration::from_secs(60));
    assert_eq!(completed["state"], "completed", "{completed}");

    let replay = client.error(
        "approval.decide",
        json!({ "approval_id": approval_id, "decision": "allow" }),
    );
    assert_eq!(replay["code"], "approval_expired", "{replay}");

    client.close();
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
    profile.write_catalog_no_auth(&[
        ("stall".to_string(), stall.port),
        ("sleep".to_string(), sleep.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let (mut client, _) = Client::open(&profile);
    let workspace_id = client.open_workspace(workspace.path());

    let stream_session = client.new_session(&workspace_id, "stall");
    let stream_topic = format!("session:{stream_session}");
    client.subscribe(&[&stream_topic]);
    let stream_turn = client.prompt(&stream_session, "Hãy trả lời.");
    client.event(&stream_topic, "item.text");
    client.call(
        "turn.cancel",
        json!({ "session_id": stream_session, "turn_id": stream_turn }),
    );
    let completed =
        client.wait_for_turn_end(&stream_session, &stream_turn, Duration::from_secs(30));
    assert_eq!(completed["state"], "cancelled", "{completed}");
    let again = client.reply(
        "turn.cancel",
        json!({ "session_id": stream_session, "turn_id": stream_turn }),
    );
    assert!(
        again.get("error").is_none(),
        "double cancel must be idempotent: {again}"
    );

    // B: cancel a running command; the Job Object kills the process tree.
    let command_session = client.new_session(&workspace_id, "sleep");
    let command_topic = format!("session:{command_session}");
    client.subscribe(&[&command_topic]);
    let command_turn = client.prompt(&command_session, "Chạy lệnh dài.");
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
    client.call(
        "turn.cancel",
        json!({ "session_id": command_session, "turn_id": command_turn }),
    );
    let completed =
        client.wait_for_turn_end(&command_session, &command_turn, Duration::from_secs(30));
    assert_eq!(completed["state"], "cancelled", "{completed}");
    assert!(
        wait_until(Duration::from_secs(10), || {
            !windagent_platform::job::is_process_alive(pid)
        }),
        "cancelled command process is still alive"
    );

    client.close();
}

#[test]
fn tc_m1_007_crash_recovery_interrupted_resume_and_journal_rollback() {
    let mock = MockProvider::start(vec![MockStep::Stall]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("victim.txt", "original\n")]);
    let (mut client, _) = Client::open(&profile);
    let workspace_id = client.open_workspace(workspace.path());
    let session_id = client.new_session(&workspace_id, "mock");
    let session_topic = format!("session:{session_id}");
    client.subscribe(&[&session_topic]);
    let turn_id = client.prompt(&session_id, "Bắt đầu một lượt dài.");
    client.event(&session_topic, "item.text");
    std::thread::sleep(Duration::from_millis(600));
    client.host.kill();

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
    let (mut restarted, _) = Client::open(&profile);
    let loaded = restarted.call(
        "session.get",
        json!({ "session_id": session_id, "limit": 500 }),
    );
    let turns = loaded["turns"].as_array().expect("turns");
    let interrupted = turns
        .iter()
        .find(|turn| turn["turn_id"].as_str() == Some(turn_id.as_str()))
        .unwrap_or_else(|| panic!("interrupted turn not found: {loaded}"));
    assert_eq!(interrupted["state"], "interrupted", "{loaded}");

    assert_eq!(
        String::from_utf8(workspace.read("victim.txt")).unwrap(),
        "original\n",
        "recovery must roll back the half-committed file"
    );

    restarted.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": session_topic, "since": loaded["watermark"] }] }),
    );
    let resumed = restarted.call(
        "session.resume",
        json!({ "session_id": session_id, "turn_id": turn_id }),
    );
    let new_turn = resumed["turn"]["turn_id"]
        .as_str()
        .expect("resumed turn id")
        .to_string();
    assert_ne!(new_turn, turn_id);
    let completed = restarted.wait_for_turn_end(&session_id, &new_turn, Duration::from_secs(60));
    assert_eq!(completed["state"], "completed", "{completed}");

    restarted.close();

    // v4 `Turn` omits `parent_turn_id` on the wire; verify the link in the flushed session log.
    let log_path = find_session_log(
        &profile.root().join("data-v4").join("sessions"),
        &session_id,
    )
    .expect("session log file");
    let log_raw = std::fs::read_to_string(&log_path).expect("read session log");
    let started_record = log_raw
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|record| {
            record["type"] == "turn_started"
                && record["payload"]["turn_id"].as_str() == Some(new_turn.as_str())
        })
        .unwrap_or_else(|| panic!("resumed turn_started missing from log: {log_raw}"));
    assert_eq!(
        started_record["payload"]["parent_turn_id"],
        turn_id.as_str(),
        "{started_record}"
    );
}

#[test]
fn tc_m1_012_workspace_storage_survives_index_rebuild() {
    let mock = MockProvider::start(vec![MockStep::Text("Xin chào.".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let (mut client, _) = Client::open(&profile);
    let workspace_id = client.open_workspace(workspace.path());
    client.call(
        "workspace.storage.set",
        json!({ "workspace_id": workspace_id, "mode": "workspace" }),
    );
    assert_eq!(
        std::fs::read_to_string(workspace.path().join(".windagent").join(".gitignore"))
            .expect("gitignore"),
        "*\n"
    );
    let session_id = client.new_session(&workspace_id, "mock");
    let session_topic = format!("session:{session_id}");
    client.subscribe(&[&session_topic]);
    let turn_id = client.prompt(&session_id, "Chào.");
    client.wait_for_turn_end(&session_id, &turn_id, Duration::from_secs(60));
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
    let before_usage = wait_usage(&mut client);
    let mut before_sessions = client.call(
        "session.list",
        json!({ "workspace_id": workspace_id, "limit": 50 }),
    )["items"]
        .clone();

    client.close();
    for suffix in ["", "-wal", "-shm"] {
        let path = profile
            .root()
            .join("data-v4")
            .join(format!("session.db{suffix}"));
        let _ = std::fs::remove_file(path);
    }

    let (mut restarted, _) = Client::open(&profile);
    let mut after_sessions = restarted.call(
        "session.list",
        json!({ "workspace_id": workspace_id, "limit": 50 }),
    )["items"]
        .clone();
    // Live v4 session projection stamps `updated_ms` at projection time while
    // index rebuild reads the event log timestamp; verify both are numeric and
    // assert exact equality on every other field.
    for list in [&mut before_sessions, &mut after_sessions] {
        for session in list.as_array_mut().expect("session list items") {
            assert!(session["updated_ms"].as_u64().is_some(), "{session}");
            session
                .as_object_mut()
                .expect("session object")
                .remove("updated_ms");
        }
    }
    assert_eq!(
        after_sessions, before_sessions,
        "session.list after rebuild"
    );
    let after_usage = wait_usage(&mut restarted);
    assert_eq!(after_usage, before_usage, "usage.summary after rebuild");
    let loaded = restarted.call(
        "session.get",
        json!({ "session_id": session_id, "limit": 500 }),
    );
    assert!(
        loaded["items"]
            .as_array()
            .is_some_and(|items| !items.is_empty()),
        "{loaded}"
    );
    restarted.close();
}

fn wait_usage(client: &mut Client) -> Value {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let usage = client.call(
            "usage.summary",
            json!({ "from_ms": 0, "to_ms": 9_007_199_254_740_991u64 }),
        );
        let providers = usage["providers"].clone();
        if providers.as_array().is_some_and(|rows| !rows.is_empty()) {
            return providers;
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
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let (mut client, _) = Client::open(&profile);
    let workspace_id = client.open_workspace(workspace.path());
    let session_id = client.new_session(&workspace_id, "mock");
    let session_topic = format!("session:{session_id}");
    let workspace_topic = format!("workspace:{workspace_id}");
    client.subscribe(&[&session_topic, &workspace_topic]);
    let turn_id = client.prompt(&session_id, "Bắt đầu.");
    client.event(&session_topic, "item.text");
    let blocked = client.error(
        "file.write",
        json!({
            "workspace_id": workspace_id,
            "path": "README.md",
            "expected_version": { "sha256": "0".repeat(64), "size": 0, "mtime_ms": 0 },
            "content": "changed\n",
        }),
    );
    assert_eq!(blocked["code"], "workspace_busy", "{blocked}");
    // The desktop shows the edit lock from this notification (WB-10).
    let lock = client.event_where(&workspace_topic, "lock.changed", |data| {
        data["locked"] == true
    });
    assert_eq!(lock["by_turn_id"], turn_id.as_str(), "{lock}");
    assert_eq!(
        blocked["details"]["turn_id"].as_str(),
        Some(turn_id.as_str()),
        "{blocked}"
    );
    let _ = client.reply(
        "turn.cancel",
        json!({ "session_id": session_id, "turn_id": turn_id }),
    );
    client.close();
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
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("note.txt", original)]);
    let (mut client, _) = Client::open(&profile);
    let workspace_id = client.open_workspace(workspace.path());
    let session_id = client.new_session(&workspace_id, "mock");
    let session_topic = format!("session:{session_id}");
    client.subscribe(&[&session_topic]);
    let turn_id = client.prompt(&session_id, "Sửa note.txt.");
    client.wait_for_turn_end(&session_id, &turn_id, Duration::from_secs(60));
    let list = client.call("change.list", json!({ "workspace_id": workspace_id }));
    let change_id = list["items"][0]["change_id"]
        .as_str()
        .expect("change id")
        .to_string();
    client.close();

    let (mut restarted, _) = Client::open(&profile);
    restarted.open_workspace(workspace.path());
    let list = restarted.call("change.list", json!({ "workspace_id": workspace_id }));
    let changes = list["items"].as_array().expect("changes");
    assert_eq!(changes.len(), 1, "{list}");
    assert_eq!(changes[0]["review_state"], "unreviewed");
    let detail = restarted.call("change.get", json!({ "change_id": change_id }));
    assert!(
        detail["files"][0]["hunks"]
            .as_array()
            .is_some_and(|hunks| !hunks.is_empty()),
        "hunks must be rebuilt from CAS: {detail}"
    );
    restarted.call(
        "change.review",
        json!({
            "change_id": change_id,
            "target": { "kind": "all" },
            "action": "revert",
        }),
    );
    assert_eq!(
        String::from_utf8(workspace.read("note.txt")).unwrap(),
        original
    );
    restarted.close();
}

#[test]
fn disabled_models_survive_restart_and_can_be_reenabled() {
    let profile = ProfileFixture::new();
    let (mut client, _) = Client::open(&profile);
    let free_provider = "openrouter";
    let free_model = "recursive/flint-v1.1:free";
    let paid_provider = "opencode-go";
    let paid_model = "kimi-k3";

    let disabled = client.call(
        "model.enabled.set",
        json!({
            "provider_id": free_provider,
            "models": [{ "model_id": free_model, "enabled": false }],
        }),
    );
    assert!(
        disabled["items"]
            .as_array()
            .expect("items")
            .iter()
            .any(|model| model["model_id"] == free_model && model["enabled"] == false),
        "{disabled}"
    );
    let enabled_paid = client.call(
        "model.enabled.set",
        json!({
            "provider_id": paid_provider,
            "models": [{ "model_id": paid_model, "enabled": true }],
        }),
    );
    assert!(
        enabled_paid["items"]
            .as_array()
            .expect("items")
            .iter()
            .any(|model| model["model_id"] == paid_model && model["enabled"] == true),
        "{enabled_paid}"
    );
    client.close();

    let (mut client, _) = Client::open(&profile);
    let openrouter_models = client.call("model.list", json!({ "provider_id": free_provider }));
    assert!(
        openrouter_models["items"]
            .as_array()
            .expect("openrouter models")
            .iter()
            .any(|model| model["model_id"] == free_model && model["enabled"] == false),
        "disabled model must survive restart: {openrouter_models}"
    );
    let paid_models = client.call("model.list", json!({ "provider_id": paid_provider }));
    assert!(
        paid_models["items"]
            .as_array()
            .expect("paid models")
            .iter()
            .any(|model| model["model_id"] == paid_model && model["enabled"] == true),
        "enabled paid model must survive restart: {paid_models}"
    );

    let reenabled = client.call(
        "model.enabled.set",
        json!({
            "provider_id": free_provider,
            "models": [{ "model_id": free_model, "enabled": true }],
        }),
    );
    assert!(
        reenabled["items"]
            .as_array()
            .expect("items")
            .iter()
            .any(|model| model["model_id"] == free_model && model["enabled"] == true),
        "{reenabled}"
    );
    let after = client.call("model.list", json!({ "provider_id": free_provider }));
    assert!(
        after["items"]
            .as_array()
            .expect("openrouter models")
            .iter()
            .any(|model| model["model_id"] == free_model && model["enabled"] == true),
        "{after}"
    );
    client.close();
}

#[test]
fn settings_get_update_persists_and_validates() {
    let profile = ProfileFixture::new();
    let (mut client, _) = Client::open(&profile);
    let initial = client.call("setting.get", json!({}));
    assert_eq!(initial["setting"]["agent"]["max_steps"], 200, "{initial}");
    let mut agent = initial["setting"]["agent"].clone();
    agent["max_steps"] = json!(350);
    agent["command_timeout_ms"] = json!(60_000);
    let updated = client.call(
        "setting.update",
        json!({
            "expected_revision": initial["setting"]["revision"],
            "agent": agent,
        }),
    );
    assert_eq!(updated["agent"]["max_steps"], 350, "{updated}");
    let read_back = client.call("setting.get", json!({}));
    assert_eq!(
        read_back["setting"]["agent"]["max_steps"], 350,
        "{read_back}"
    );
    let persisted = std::fs::read_to_string(profile.root().join("config").join("settings.json"))
        .expect("settings file");
    assert!(persisted.contains("350"), "{persisted}");

    let mut invalid = read_back["setting"]["agent"].clone();
    invalid["max_steps"] = json!(0);
    let rejected = client.error(
        "setting.update",
        json!({
            "expected_revision": read_back["setting"]["revision"],
            "agent": invalid,
        }),
    );
    assert_eq!(rejected["code"], "invalid_params", "{rejected}");
    client.close();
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
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let (mut client, _) = Client::open(&profile);
    let workspace_id = client.open_workspace(workspace.path());
    let session_id = client.new_session(&workspace_id, "mock");
    let session_topic = format!("session:{session_id}");
    client.subscribe(&[&session_topic]);
    let turn_id = client.prompt(&session_id, "Bắt đầu.");
    client.event(&session_topic, "item.text");

    let started = std::time::Instant::now();
    client.call("system.shutdown", json!({}));
    // Closing the app is not a user cancel: the turn stays resumable (WB-04).
    let finished = client.event_where_within(
        &session_topic,
        "turn.updated",
        Duration::from_millis(2500),
        |data| data["turn_id"] == turn_id.as_str() && data["state"] == "interrupted",
    );
    let status = client
        .host
        .wait_for_exit(Duration::from_millis(2500))
        .expect("host exits after shutdown");
    assert_eq!(status.code(), Some(0));
    assert!(
        started.elapsed() < Duration::from_millis(2500),
        "shutdown took {:?}",
        started.elapsed()
    );
    assert_eq!(finished["state"], "interrupted", "{finished}");

    let (mut restarted, _) = Client::open(&profile);
    let resumed = restarted.call(
        "session.resume",
        json!({ "session_id": session_id, "turn_id": turn_id }),
    );
    let _ = restarted.reply(
        "turn.cancel",
        json!({ "session_id": session_id, "turn_id": resumed["turn"]["turn_id"] }),
    );
    restarted.close();
}

/// Runs the shutdown-while-index-pending scenario: create a session + stalled
/// turn while the index is still Pending (debug delay), shut down, restart and
/// resume the interrupted turn. The session row must be durable either through
/// the bounded wait for the index or through the rebuild marker.
fn shutdown_while_index_pending(profile: &ProfileFixture, delay_ms: &str) {
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let (mut client, _) = Client::open_with_env(
        profile,
        &[("WINDAGENT_TEST_INDEX_DELAY_MS", delay_ms.to_string())],
    );
    let workspace_id = client.open_workspace(workspace.path());
    let session_id = client.new_session(&workspace_id, "mock");
    let session_topic = format!("session:{session_id}");
    client.subscribe(&[&session_topic]);
    let turn_id = client.prompt(&session_id, "Bắt đầu.");
    client.event(&session_topic, "item.text");
    let started = std::time::Instant::now();
    client.call("system.shutdown", json!({}));
    let status = client
        .host
        .wait_for_exit(Duration::from_millis(2500))
        .expect("host exits after shutdown");
    assert_eq!(status.code(), Some(0));
    assert!(
        started.elapsed() < Duration::from_millis(2500),
        "shutdown took {:?}",
        started.elapsed()
    );

    let (mut restarted, _) = Client::open(profile);
    let resumed = restarted.call(
        "session.resume",
        json!({ "session_id": session_id, "turn_id": turn_id }),
    );
    let _ = restarted.reply(
        "turn.cancel",
        json!({ "session_id": session_id, "turn_id": resumed["turn"]["turn_id"] }),
    );
    restarted.close();
}

#[test]
fn shutdown_persists_session_created_while_index_is_pending() {
    let mock = MockProvider::start(vec![MockStep::Stall]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
    // First run creates a valid index database for the profile so the next
    // starts do not rebuild it (`needs_rebuild` is false).
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let (mut first, _) = Client::open(&profile);
    let first_ws = first.open_workspace(workspace.path());
    let _ = first.new_session(&first_ws, "mock");
    first.close();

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
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("note.txt", original)]);
    let (mut client, _) = Client::open(&profile);
    let workspace_id = client.open_workspace(workspace.path());
    let session_id = client.new_session(&workspace_id, "mock");
    let session_topic = format!("session:{session_id}");
    client.subscribe(&[&session_topic]);
    let turn_id = client.prompt(&session_id, "Sửa note.txt.");
    client.wait_for_turn_end(&session_id, &turn_id, Duration::from_secs(60));
    let list = client.call("change.list", json!({ "workspace_id": workspace_id }));
    let change_id = list["items"][0]["change_id"]
        .as_str()
        .expect("change id")
        .to_string();

    let add_body = json!({
        "workspace_id": workspace_id,
        "change_id": change_id,
        "path": "note.txt",
        "anchor": { "kind": "line", "range": { "start_line": 2, "end_line": 2 } },
        "body": "Giải thích dòng hai.",
    });
    let added = client.reply_with_request_id("change.note.add", add_body.clone(), "req-add-1");
    assert!(added.get("error").is_none(), "{added}");
    let note_id = added["result"]["note_id"]
        .as_str()
        .expect("note id")
        .to_string();
    assert!(note_id.starts_with("note_"), "{note_id}");
    assert_eq!(
        added["result"]["anchor"]["range"]["start_line"], 2,
        "{added}"
    );
    assert_eq!(added["result"]["outdated"], false, "{added}");
    assert_eq!(added["result"]["resolved"], false, "{added}");

    // Same request_id + same payload replays the stored receipt.
    let replay = client.reply_with_request_id("change.note.add", add_body, "req-add-1");
    assert_eq!(
        replay["result"]["note_id"].as_str(),
        Some(note_id.as_str()),
        "{replay}"
    );
    // Same request_id + different payload is refused.
    let conflict = client.reply_with_request_id(
        "change.note.add",
        json!({
            "workspace_id": workspace_id,
            "change_id": change_id,
            "path": "note.txt",
            "anchor": { "kind": "line", "range": { "start_line": 2, "end_line": 2 } },
            "body": "Nội dung khác.",
        }),
        "req-add-1",
    );
    assert_eq!(error_code(&conflict), "invalid_params", "{conflict}");

    let listed = client.call(
        "change.note.list",
        json!({ "workspace_id": workspace_id, "change_id": change_id }),
    );
    let notes = listed["items"].as_array().expect("notes");
    assert_eq!(notes.len(), 1, "{listed}");
    assert_eq!(notes[0]["note_id"].as_str(), Some(note_id.as_str()));
    assert_eq!(notes[0]["anchor"]["range"]["start_line"], 2);

    let updated = client.call(
        "change.note.update",
        json!({ "note_id": note_id, "body": "Nội dung mới." }),
    );
    assert_eq!(updated["body"], "Nội dung mới.", "{updated}");

    let resolved = client.call(
        "change.note.resolve",
        json!({ "note_id": note_id, "resolved": true }),
    );
    assert_eq!(resolved["resolved"], true, "{resolved}");
    let listed = client.call(
        "change.note.list",
        json!({ "workspace_id": workspace_id, "change_id": change_id }),
    );
    assert_eq!(listed["items"][0]["resolved"], true, "{listed}");
    client.close();

    let (mut restarted, _) = Client::open(&profile);
    restarted.open_workspace(workspace.path());
    let listed = restarted.call(
        "change.note.list",
        json!({ "workspace_id": workspace_id, "change_id": change_id }),
    );
    let notes = listed["items"].as_array().expect("notes after restart");
    assert_eq!(notes.len(), 1, "{listed}");
    assert_eq!(notes[0]["body"], "Nội dung mới.");
    assert_eq!(notes[0]["resolved"], true);
    assert_eq!(notes[0]["anchor"]["range"]["start_line"], 2);
    assert_eq!(notes[0]["outdated"], false);

    restarted.call("change.note.delete", json!({ "note_id": note_id }));
    let listed = restarted.call(
        "change.note.list",
        json!({ "workspace_id": workspace_id, "change_id": change_id }),
    );
    assert_eq!(
        listed["items"].as_array().map(Vec::len),
        Some(0),
        "{listed}"
    );
    restarted.close();
}
