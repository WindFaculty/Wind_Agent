//! Hành vi ở ranh giới của `run_worker_inner`: tạo worktree lỗi, thoát không
//! `orch_done` khi gộp worktree lỗi/bị hoàn lại (B31), chờ khóa workspace dùng
//! chung bị hết giờ hoặc dừng (B17), và đánh thức worker đang có phiên bận
//! (B28).

mod common;

use std::fs;
use std::os::windows::process::CommandExt as _;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{
    HostProcess, MockProvider, MockStep, ProfileFixture, ToolCallSpec, WorkspaceFixture, tool,
};
use serde_json::{Value, json};

fn set_mock_credentials(host: &mut HostProcess) {
    for provider in ["mock-coord", "mock-worker"] {
        let response = host.request(
            "debug/set_test_credential",
            json!({ "provider_id": provider, "value": "wa-test-key" }),
        );
        assert!(response.get("error").is_none(), "{provider}: {response}");
    }
}

fn enable_orchestration(host: &mut HostProcess) {
    let mut settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    settings["orchestration"] = json!({ "enabled": true, "min_free_disk_gb": 0 });
    let saved = host.request("settings/update", json!({ "settings": settings }));
    assert!(saved.get("error").is_none(), "{saved}");
}

fn set_settings(host: &mut HostProcess, mutate: impl FnOnce(&mut Value)) {
    let mut settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    mutate(&mut settings);
    let saved = host.request("settings/update", json!({ "settings": settings }));
    assert!(saved.get("error").is_none(), "{saved}");
}

fn spawn_and_setup(profile: &ProfileFixture, workspace: &Path) -> (HostProcess, String) {
    let mut host = HostProcess::spawn(profile);
    host.initialize();
    set_mock_credentials(&mut host);
    enable_orchestration(&mut host);
    let workspace_id = host.open_workspace(workspace);
    let created = host.request(
        "session/new",
        json!({
            "workspace_id": workspace_id,
            "model_ref": { "provider_id": "mock-coord", "model_id": "mock-coord" },
            "mode": "orchestrate",
            "execution": "host"
        }),
    );
    assert!(created.get("error").is_none(), "{created}");
    let session_id = created["result"]["session_id"]
        .as_str()
        .expect("coordinator session id")
        .to_string();
    (host, session_id)
}

fn script_from(mock: &MockProvider, steps: Vec<MockStep>) {
    let seen = mock.requests().len();
    let mut all: Vec<MockStep> = (0..seen)
        .map(|_| MockStep::Error("unexpected early request".to_string()))
        .collect();
    all.extend(steps);
    mock.set_steps(all);
}

fn single_run_id(host: &mut HostProcess) -> String {
    let runs = host.request("orch/run.list", json!({}));
    assert!(runs.get("error").is_none(), "{runs}");
    let runs = runs["result"]["runs"].as_array().expect("runs");
    assert_eq!(runs.len(), 1, "{runs:?}");
    runs[0]["id"].as_str().expect("run id").to_string()
}

fn plan_one_task(
    host: &mut HostProcess,
    coord: &str,
    mock_coord: &MockProvider,
) -> (String, String) {
    script_from(
        mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool(
                "orch_plan",
                json!({
                    "objective": "Worker behaviour test",
                    "tasks": [{ "key": "a", "title": "Say hi", "spec": "Say hi." }]
                }),
            )]),
            MockStep::Text("planned".to_string()),
        ],
    );
    host.prompt(coord, "plan");
    host.wait_for_turn_completed(coord, Duration::from_secs(30));
    let run_id = single_run_id(host);
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    let task_id = detail["result"]["tasks"]
        .as_array()
        .expect("tasks")
        .first()
        .and_then(|task| task["id"].as_str())
        .expect("task id")
        .to_string();
    (run_id, task_id)
}

fn start_task(
    host: &mut HostProcess,
    coord: &str,
    mock_coord: &MockProvider,
    task_id: &str,
    isolation: &str,
) {
    script_from(
        mock_coord,
        vec![
            MockStep::ToolCalls(vec![tool(
                "orch_start",
                json!({
                    "task_id": task_id,
                    "agent": "internal",
                    "model_ref": "mock-worker/mock-worker",
                    "isolation": isolation
                }),
            )]),
            MockStep::Text("started".to_string()),
        ],
    );
    host.prompt(coord, "start");
    host.wait_for_turn_completed(coord, Duration::from_secs(30));
}

fn wait_until(timeout: Duration, mut predicate: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if predicate() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    predicate()
}

fn wait_for_run(
    host: &mut HostProcess,
    run_id: &str,
    timeout: Duration,
    predicate: impl Fn(&Value) -> bool,
) -> Value {
    let deadline = Instant::now() + timeout;
    loop {
        let response = host.request("orch/run.get", json!({ "run_id": run_id }));
        let result = response["result"].clone();
        if predicate(&result) {
            return result;
        }
        if Instant::now() >= deadline {
            panic!("timed out waiting for run {run_id}: {result}");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn wait_for_terminal(host: &mut HostProcess, run_id: &str) -> Value {
    wait_for_run(host, run_id, Duration::from_secs(8), |detail| {
        detail["dispatches"].as_array().is_some_and(|dispatches| {
            dispatches.len() == 1
                && matches!(
                    dispatches[0]["state"].as_str(),
                    Some("failed" | "circuit_broken" | "completed")
                )
        })
    })
}

fn wait_for_failed_with_error(host: &mut HostProcess, run_id: &str) -> Value {
    wait_for_run(host, run_id, Duration::from_secs(8), |detail| {
        detail["dispatches"].as_array().is_some_and(|dispatches| {
            dispatches.len() == 1
                && matches!(
                    dispatches[0]["state"].as_str(),
                    Some("failed" | "circuit_broken")
                )
                && dispatches[0]["worker"]["last_error"].is_string()
        })
    })
}

fn messages(host: &mut HostProcess, run_id: &str) -> Vec<Value> {
    let listed = host.request("orch/message.list", json!({ "run_id": run_id }));
    assert!(listed.get("error").is_none(), "{listed}");
    listed["result"]["messages"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn wait_for_message(host: &mut HostProcess, run_id: &str, kind: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let list = messages(host, run_id);
        if let Some(message) = list.iter().find(|message| message["kind"] == kind) {
            return message.clone();
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {kind} mail: {list:?}"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn host_log_contains(profile: &ProfileFixture, needle: &str) -> bool {
    let Ok(entries) = fs::read_dir(profile.root().join("logs")) else {
        return false;
    };
    entries
        .flatten()
        .any(|entry| fs::read_to_string(entry.path()).is_ok_and(|text| text.contains(needle)))
}

fn git_repo(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("repo temp");
    let root = dir.path();
    for (path, content) in files {
        let target = root.join(path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).expect("fixture dir");
        }
        fs::write(&target, content).expect("fixture file");
    }
    let run = |args: &[&str]| {
        let mut command = std::process::Command::new("git");
        command
            .creation_flags(0x08000000)
            .args(args)
            .current_dir(root)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com");
        let status = command.status().expect("git");
        assert!(status.success(), "git {args:?} failed");
    };
    run(&["init", "--quiet"]);
    run(&["add", "."]);
    run(&["commit", "--quiet", "-m", "init"]);
    dir
}

fn worktree_entries(profile: &ProfileFixture) -> Vec<String> {
    let dir = profile.root().join("worktrees");
    match fs::read_dir(&dir) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect(),
        Err(_) => Vec::new(),
    }
}

fn ask_step() -> MockStep {
    MockStep::ToolCalls(vec![tool(
        "orch_ask",
        json!({ "question": "A hay B?", "options": ["A", "B"] }),
    )])
}

fn done_step(summary: &str) -> MockStep {
    MockStep::ToolCalls(vec![tool(
        "orch_done",
        json!({
            "outcome": "succeeded",
            "summary": summary,
            "files_modified": []
        }),
    )])
}

/// Worktree không tạo được (workspace không phải git repo): runner phải dừng
/// trước khi gọi model của worker, báo dispatch failed kèm lỗi tạo worktree và
/// không để lại worktree rác trong registry/thư mục.
#[test]
fn worktree_creation_failure_fails_dispatch_before_worker_model_call() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("README.md", "hello\n")]);
    let (mut host, coord) = spawn_and_setup(&profile, workspace.path());
    let (run_id, task_id) = plan_one_task(&mut host, &coord, &mock_coord);
    start_task(&mut host, &coord, &mock_coord, &task_id, "worktree");

    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(10), |detail| {
        detail["dispatches"].as_array().is_some_and(|dispatches| {
            dispatches.len() == 1
                && matches!(
                    dispatches[0]["state"].as_str(),
                    Some("failed" | "circuit_broken" | "completed")
                )
        })
    });
    let dispatch = &detail["dispatches"][0];
    assert_eq!(dispatch["state"], "failed", "{detail}");
    assert_eq!(dispatch["worker"]["state"], "failed", "{detail}");
    assert_eq!(dispatch["worker"]["agent"], "internal", "{detail}");
    let detail_text = detail.to_string();
    assert!(
        detail_text.contains("worktree create failed"),
        "dispatch phải ghi lỗi tạo worktree: {detail}"
    );
    assert_eq!(
        mock_worker.requests().len(),
        0,
        "worker không được gọi model khi chưa có worktree"
    );
    assert!(
        worktree_entries(&profile).is_empty(),
        "không được để lại thư mục worktree: {:?}",
        worktree_entries(&profile)
    );
    let listed = host.request("worktree/list", json!({}));
    assert!(listed.get("error").is_none(), "{listed}");
    assert_eq!(
        listed["result"]["worktrees"].as_array().map(Vec::len),
        Some(0),
        "không được để lại dòng worktree trong registry: {listed}"
    );
    assert_eq!(host.shutdown().code(), Some(0));
}

/// B31 (merge failed): worker thoát không gọi `orch_done`, worktree tạo tệp
/// trùng tên tệp đã có trong workspace chính → gộp lỗi, dispatch failed kèm
/// hậu tố `[merge failed: …]`, worktree giữ lại ở trạng thái `leftover`.
#[test]
fn exit_without_done_merge_conflict_keeps_worktree_and_appends_failed_suffix() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({ "path": "booked.txt", "content": "worker\n" }),
        )]),
        MockStep::Text("xong".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let repo = git_repo(&[("README.md", "hello\n")]);
    let (mut host, coord) = spawn_and_setup(&profile, repo.path());
    let (run_id, task_id) = plan_one_task(&mut host, &coord, &mock_coord);
    start_task(&mut host, &coord, &mock_coord, &task_id, "worktree");
    fs::write(repo.path().join("booked.txt"), "main\n").expect("write main conflict file");

    let detail = wait_for_failed_with_error(&mut host, &run_id);
    let dispatch = &detail["dispatches"][0];
    assert_eq!(dispatch["state"], "failed", "{detail}");
    assert_eq!(dispatch["worker"]["state"], "failed", "{detail}");
    let summary = dispatch["summary"].as_str().unwrap_or_default();
    assert!(
        summary.contains("worker ended turn without orch_done"),
        "{summary}"
    );
    assert!(summary.contains("[merge failed:"), "{summary}");
    assert!(summary.contains("booked.txt"), "{summary}");
    let last_error = dispatch["worker"]["last_error"]
        .as_str()
        .unwrap_or_default();
    assert!(last_error.contains("[merge failed:"), "{last_error}");
    assert_eq!(
        dispatch["files_modified"].as_array().map(Vec::len),
        Some(0),
        "{detail}"
    );
    assert!(dispatch["changeset_id"].is_null(), "{detail}");
    assert_eq!(
        fs::read_to_string(repo.path().join("booked.txt")).expect("main file"),
        "main\n",
        "gộp lỗi không được ghi đè workspace chính"
    );
    let mails = messages(&mut host, &run_id);
    let done = mails
        .iter()
        .find(|message| message["kind"] == "worker_done")
        .expect("worker_done mail");
    assert_eq!(done["from"], "system", "{done}");
    assert!(
        done["body"]
            .as_str()
            .unwrap_or_default()
            .contains("[merge failed:"),
        "{done}"
    );
    let listed = host.request("worktree/list", json!({}));
    assert!(listed.get("error").is_none(), "{listed}");
    let worktrees = listed["result"]["worktrees"].as_array().expect("worktrees");
    assert_eq!(worktrees.len(), 1, "{listed}");
    assert_eq!(worktrees[0]["state"], "leftover", "{listed}");
    let worktree_path = worktrees[0]["path"].as_str().expect("worktree path");
    assert_eq!(
        fs::read_to_string(Path::new(worktree_path).join("booked.txt")).expect("worktree file"),
        "worker\n",
        "thay đổi của worker phải còn trong worktree leftover"
    );
    assert_eq!(mock_worker.requests().len(), 2, "một lượt worker hai bước");
    assert_eq!(host.shutdown().code(), Some(0));
}

/// B31 (reverted): lệnh kiểm tra worktree thất bại sau khi gộp → ChangeSet bị
/// hoàn tác, dispatch failed kèm hậu tố lệnh kiểm tra, worktree bị dọn.
#[test]
fn exit_without_done_failed_check_command_reverts_changeset_and_appends_suffix() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({ "path": "checked.txt", "content": "mới\n" }),
        )]),
        MockStep::Text("xong".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let repo = git_repo(&[("README.md", "hello\n")]);
    let (mut host, coord) = spawn_and_setup(&profile, repo.path());
    set_settings(&mut host, |settings| {
        settings["worktree_check_command"] = json!("exit 1");
    });
    let (run_id, task_id) = plan_one_task(&mut host, &coord, &mock_coord);
    start_task(&mut host, &coord, &mock_coord, &task_id, "worktree");

    let detail = wait_for_failed_with_error(&mut host, &run_id);
    let dispatch = &detail["dispatches"][0];
    assert_eq!(dispatch["state"], "failed", "{detail}");
    assert_eq!(dispatch["worker"]["state"], "failed", "{detail}");
    let summary = dispatch["summary"].as_str().unwrap_or_default();
    assert!(
        summary.contains("worker ended turn without orch_done"),
        "{summary}"
    );
    assert!(
        summary.contains("Lệnh kiểm tra thất bại"),
        "phải nối hậu tố hoàn tác ChangeSet: {summary}"
    );
    assert!(
        summary.contains("đã hoàn tác ChangeSet"),
        "phải nối hậu tố hoàn tác ChangeSet: {summary}"
    );
    let files = dispatch["files_modified"]
        .as_array()
        .expect("files_modified");
    assert!(files.iter().any(|file| file == "checked.txt"), "{detail}");
    assert!(dispatch["changeset_id"].is_string(), "{detail}");
    let last_error = dispatch["worker"]["last_error"]
        .as_str()
        .unwrap_or_default();
    assert!(
        last_error.contains("Lệnh kiểm tra thất bại"),
        "{last_error}"
    );
    assert!(
        !repo.path().join("checked.txt").exists(),
        "ChangeSet bị hoàn tác không được để lại tệp trong workspace chính"
    );
    let mails = messages(&mut host, &run_id);
    let done = mails
        .iter()
        .find(|message| message["kind"] == "worker_done")
        .expect("worker_done mail");
    assert!(
        done["body"]
            .as_str()
            .unwrap_or_default()
            .contains("Lệnh kiểm tra thất bại"),
        "{done}"
    );
    let listed = host.request("worktree/list", json!({}));
    let worktrees = listed["result"]["worktrees"].as_array().expect("worktrees");
    assert_eq!(worktrees.len(), 1, "{listed}");
    assert_eq!(worktrees[0]["state"], "discarded", "{listed}");
    assert_eq!(worktrees[0]["exists"], false, "{listed}");
    assert!(worktree_entries(&profile).is_empty());
    assert_eq!(mock_worker.requests().len(), 2, "một lượt worker hai bước");
    assert_eq!(host.shutdown().code(), Some(0));
}

struct SharedLockWait {
    host: HostProcess,
    run_id: String,
    dispatch_id: String,
    coord_stall: Arc<AtomicBool>,
}

/// B17 fixtures: worker `shared` hỏi `orch_ask`, coordinator wake turn trả lời
/// `orch_reply` rồi bị giữ trong model call kế (đang giữ read lock workspace),
/// worker nhận câu trả lời và kẹt ở `acquire_shared_write_lock`.
fn start_shared_worker_stalled_on_lock(
    profile: &ProfileFixture,
    mock_coord: &MockProvider,
    workspace: &Path,
) -> SharedLockWait {
    let (mut host, coord) = spawn_and_setup(profile, workspace);
    set_settings(&mut host, |settings| {
        settings["background"] = json!({ "per_run_timeout_secs": 600 });
    });
    let (run_id, task_id) = plan_one_task(&mut host, &coord, mock_coord);
    start_task(&mut host, &coord, mock_coord, &task_id, "shared");
    let coord_stall = Arc::new(AtomicBool::new(false));
    let dynamic: Arc<Mutex<Option<Vec<ToolCallSpec>>>> = Arc::new(Mutex::new(None));
    script_from(
        mock_coord,
        vec![
            MockStep::ToolCallsWhen(Arc::clone(&dynamic)),
            MockStep::WaitFor(Arc::clone(&coord_stall), "replied".to_string()),
        ],
    );
    let question = wait_for_message(&mut host, &run_id, "question");
    let question_id = question["id"].as_str().expect("question id").to_string();
    *dynamic.lock().expect("dynamic calls") = Some(vec![tool(
        "orch_reply",
        json!({ "message_id": question_id, "body": "A" }),
    )]);
    assert!(
        wait_until(Duration::from_secs(8), || mock_coord.requests().len() >= 6),
        "coordinator wake turn chưa tới bước giữ read lock: {}",
        mock_coord.requests().len()
    );
    assert!(
        wait_until(Duration::from_secs(8), || {
            let list = messages(&mut host, &run_id);
            list.iter().any(|message| {
                message["kind"] == "answer" && message["acknowledged_ms"].is_number()
            })
        }),
        "worker chưa nhận câu trả lời để vào chờ khóa workspace"
    );
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    let dispatch_id = detail["result"]["dispatches"][0]["id"]
        .as_str()
        .expect("dispatch id")
        .to_string();
    SharedLockWait {
        host,
        run_id,
        dispatch_id,
        coord_stall,
    }
}

/// B17 (timeout): debug seam hết giờ khi worker đang chờ write lock workspace
/// dùng chung → forced timeout, dispatch failed kèm lý do timeout, worker không
/// gọi model thêm lần nào.
#[test]
fn shared_lock_wait_times_out_without_running_the_next_turn() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![ask_step()]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("README.md", "hello\n")]);
    let mut ctx = start_shared_worker_stalled_on_lock(&profile, &mock_coord, workspace.path());

    let expired = ctx.host.request(
        "debug/expire_worker_timeout",
        json!({ "dispatch_id": ctx.dispatch_id }),
    );
    assert!(expired.get("error").is_none(), "{expired}");
    let detail = wait_for_failed_with_error(&mut ctx.host, &ctx.run_id);
    let dispatch = &detail["dispatches"][0];
    assert_eq!(dispatch["state"], "failed", "{detail}");
    assert_eq!(dispatch["worker"]["state"], "failed", "{detail}");
    let summary = dispatch["summary"].as_str().unwrap_or_default();
    assert!(
        summary.contains("timeout: per-run timeout 600s exceeded"),
        "{summary}"
    );
    let last_error = dispatch["worker"]["last_error"]
        .as_str()
        .unwrap_or_default();
    assert!(
        last_error.contains("timeout: per-run timeout 600s exceeded"),
        "{last_error}"
    );
    assert_eq!(
        mock_worker.requests().len(),
        1,
        "worker không được chạy lượt kế sau khi hết giờ chờ khóa"
    );
    assert_eq!(
        mock_coord.requests().len(),
        6,
        "coordinator vẫn bị giữ ở read lock"
    );
    ctx.coord_stall.store(true, Ordering::SeqCst);
    assert_eq!(ctx.host.shutdown().code(), Some(0));
}

/// B17 (stopped): dừng worker bằng `orch/worker.stop` khi đang chờ write lock
/// workspace dùng chung → dispatch failed, worker stopped với summary đúng
/// nhánh chờ khóa, không chạy lượt kế.
#[test]
fn shared_lock_wait_stop_settles_as_stopped_while_waiting_for_lock() {
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![ask_step()]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("README.md", "hello\n")]);
    let mut ctx = start_shared_worker_stalled_on_lock(&profile, &mock_coord, workspace.path());

    let stopped = ctx.host.request(
        "orch/worker.stop",
        json!({ "dispatch_id": ctx.dispatch_id, "request_id": "stop-lock-wait" }),
    );
    assert!(stopped.get("error").is_none(), "{stopped}");
    let detail = wait_for_terminal(&mut ctx.host, &ctx.run_id);
    let dispatch = &detail["dispatches"][0];
    assert_eq!(dispatch["state"], "failed", "{detail}");
    assert_eq!(dispatch["worker"]["state"], "stopped", "{detail}");
    assert_eq!(
        dispatch["summary"], "stopped by coordinator while waiting for workspace lock",
        "{detail}"
    );
    assert_eq!(
        dispatch["worker"]["last_error"], "stopped by coordinator while waiting for workspace lock",
        "{detail}"
    );
    assert_eq!(
        mock_worker.requests().len(),
        1,
        "worker không được chạy lượt kế sau khi bị dừng chờ khóa"
    );
    assert_eq!(
        mock_coord.requests().len(),
        6,
        "coordinator vẫn bị giữ ở read lock"
    );
    ctx.coord_stall.store(true, Ordering::SeqCst);
    assert_eq!(ctx.host.shutdown().code(), Some(0));
}

/// B28 (wake busy): worker shared đang chờ trả lời; một phiên prompt khác giữ
/// worker session bận khi batch trả lời được giao → runner gặp `Busy`, ghi log
/// `orch_worker_wake_busy`, giữ batch chưa ack và chờ tiếp; khi lượt kia xong,
/// batch được giao lại một lần và worker hoàn tất.
#[test]
fn wake_while_worker_session_busy_waits_and_redelivers_once() {
    let external_release = Arc::new(AtomicBool::new(false));
    let mock_coord = MockProvider::start(vec![]);
    let mock_worker = MockProvider::start(vec![
        ask_step(),
        MockStep::WaitFor(Arc::clone(&external_release), "đang bận".to_string()),
        done_step("Đã nhận câu trả lời. Xong."),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("mock-coord".to_string(), mock_coord.port),
        ("mock-worker".to_string(), mock_worker.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("README.md", "hello\n")]);
    let (mut host, coord) = spawn_and_setup(&profile, workspace.path());
    let (run_id, task_id) = plan_one_task(&mut host, &coord, &mock_coord);
    start_task(&mut host, &coord, &mock_coord, &task_id, "shared");

    let question = wait_for_message(&mut host, &run_id, "question");
    let question_id = question["id"].as_str().expect("question id").to_string();
    let detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    let worker_session = detail["result"]["dispatches"][0]["worker"]["session_id"]
        .as_str()
        .expect("worker session id")
        .to_string();
    assert_eq!(
        mock_worker.requests().len(),
        1,
        "worker đã hỏi và chờ trả lời"
    );

    // Một lượt prompt khác trên chính worker session giữ session bận.
    // Câu hỏi hiện ra trước khi lượt đầu của worker đóng xong, nên chờ phiên rảnh.
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let sent = host.request(
            "session/prompt",
            json!({
                "session_id": worker_session,
                "client_request_id": uuid::Uuid::new_v4().to_string(),
                "content": [{ "type": "text", "text": "việc khác" }],
            }),
        );
        if sent.get("error").is_none() {
            break;
        }
        assert_eq!(sent["error"]["data"]["code"], "workspace_busy", "{sent}");
        assert!(Instant::now() < deadline, "phiên worker không rảnh: {sent}");
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(
        wait_until(Duration::from_secs(8), || mock_worker.requests().len() >= 2),
        "lượt prompt ngoài chưa gọi model"
    );
    let replied = host.request(
        "orch/message.reply",
        json!({
            "message_id": question_id,
            "body": "A-answer-marker-123",
            "request_id": "answer-while-busy"
        }),
    );
    assert!(replied.get("error").is_none(), "{replied}");

    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let log_busy = host_log_contains(&profile, "orch_worker_wake_busy");
        let log_failed = host_log_contains(&profile, "orch_worker_wake_prompt_failed");
        let current = host.request("orch/run.get", json!({ "run_id": run_id }));
        let terminal = current["result"]["dispatches"][0]["state"] != "dispatched";
        if log_busy || log_failed || terminal {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "không thấy nhánh wake busy: {:?}",
            messages(&mut host, &run_id)
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(
        host_log_contains(&profile, "orch_worker_wake_busy"),
        "phải ghi log orch_worker_wake_busy"
    );
    assert!(
        !host_log_contains(&profile, "orch_worker_wake_prompt_failed"),
        "Busy không được coi là wake prompt thất bại"
    );
    let busy_detail = host.request("orch/run.get", json!({ "run_id": run_id }));
    assert_eq!(
        busy_detail["result"]["dispatches"][0]["state"], "dispatched",
        "dispatch phải còn chạy khi phiên bận: {busy_detail}"
    );
    assert_eq!(
        mock_worker.requests().len(),
        2,
        "worker không được chạy lượt thức khi phiên đang bận"
    );
    let answer_while_busy = messages(&mut host, &run_id)
        .into_iter()
        .find(|message| message["kind"] == "answer")
        .expect("answer mail");
    assert!(
        answer_while_busy["acknowledged_ms"].is_null(),
        "batch phải giữ chưa ack khi gặp Busy: {answer_while_busy}"
    );

    external_release.store(true, Ordering::SeqCst);
    let detail = wait_for_run(&mut host, &run_id, Duration::from_secs(8), |detail| {
        detail["dispatches"].as_array().is_some_and(|dispatches| {
            dispatches.len() == 1 && dispatches[0]["state"] == "completed"
        })
    });
    assert_eq!(
        detail["dispatches"][0]["worker"]["state"], "succeeded",
        "{detail}"
    );
    assert_eq!(
        mock_worker.requests().len(),
        3,
        "worker phải được đánh thức lại đúng một lần sau khi phiên rảnh"
    );
    let resumed = mock_worker.requests()[2].to_string();
    assert_eq!(
        resumed.matches("A-answer-marker-123").count(),
        1,
        "câu trả lời phải được giao đúng một lần: {resumed}"
    );
    let answer = messages(&mut host, &run_id)
        .into_iter()
        .find(|message| message["kind"] == "answer")
        .expect("answer mail");
    assert!(answer["acknowledged_ms"].is_number(), "{answer}");
    assert_eq!(host.shutdown().code(), Some(0));
}
