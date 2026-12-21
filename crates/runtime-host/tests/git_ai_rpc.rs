//! F19 (TASK-ORCH-019): host Git RPCs, hook-fix AI session with policy
//! enforcement, conflict resolution, push rejection without force, and CI
//! fix tasks, using temporary git repositories and a stub `gh` (no network).

mod common;

use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use common::{HostProcess, MockProvider, MockStep, ProfileFixture, error_code, tool};
use serde_json::{Value, json};

fn hidden_command(program: &str, args: &[&str], cwd: &Path) -> Output {
    let mut command = Command::new(program);
    command
        .creation_flags(0x08000000)
        .args(args)
        .current_dir(cwd)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .env("GIT_TERMINAL_PROMPT", "0");
    command.output().expect("run command")
}

#[cfg(windows)]
use std::os::windows::process::CommandExt as _;

fn git(cwd: &Path, args: &[&str]) -> String {
    let output = hidden_command("git", args, cwd);
    assert!(
        output.status.success(),
        "git {args:?} failed: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn git_allow_fail(cwd: &Path, args: &[&str]) -> Output {
    hidden_command("git", args, cwd)
}

fn git_repo(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("repo temp");
    let root = dir.path();
    for (path, content) in files {
        let target = root.join(path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).expect("dir");
        }
        fs::write(&target, content).expect("write file");
    }
    git(root, &["init", "--quiet"]);
    git(root, &["config", "user.name", "Test"]);
    git(root, &["config", "user.email", "test@example.com"]);
    git(root, &["branch", "-M", "main"]);
    git(root, &["add", "."]);
    git(root, &["commit", "--quiet", "-m", "init"]);
    dir
}

fn set_mock_credential(host: &mut HostProcess) {
    let res = host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "wa-test-key" }),
    );
    assert!(res.get("error").is_none(), "{res}");
}

fn enable_git_ai(host: &mut HostProcess, orchestration: bool) {
    let mut settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    settings["git_ai"] = json!({
        "enabled": true,
        "model_ref": { "provider_id": "mock", "model_id": "mock" }
    });
    if orchestration {
        settings["orchestration"] = json!({ "enabled": true, "min_free_disk_gb": 0 });
    }
    let saved = host.request("settings/update", json!({ "settings": settings }));
    assert!(saved.get("error").is_none(), "{saved}");
}

fn spawn_host(profile: &ProfileFixture, workspace: &Path) -> (HostProcess, String) {
    let mut host = HostProcess::spawn(profile);
    host.initialize();
    set_mock_credential(&mut host);
    let workspace_id = host.open_workspace(workspace);
    enable_git_ai(&mut host, false);
    (host, workspace_id)
}

#[test]
fn f19_1_hook_failure_opens_fix_session_with_context_and_policy_blocks_commit_push() {
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![
            tool("run_command", json!({ "command": "git commit -m bypass" })),
            tool(
                "run_command",
                json!({ "command": "git commit --no-verify -m bypass2" }),
            ),
            tool("run_command", json!({ "command": "git push" })),
            tool(
                "run_command",
                json!({ "command": "git -c core.hooksPath=/dev/null commit -m bypass3" }),
            ),
            tool(
                "spawn_agent",
                json!({ "agent": "internal", "task": "x", "model_ref": "mock/mock" }),
            ),
        ]),
        MockStep::Text("Fixed the hook issue.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let repo = git_repo(&[("README.md", "hello\n")]);
    let root = repo.path();
    let hooks_dir = root.join(".git").join("hooks");
    fs::create_dir_all(&hooks_dir).expect("hooks dir");
    fs::write(
        hooks_dir.join("pre-commit"),
        "#!/bin/sh\necho \"HOOK_FIXTURE_LINE_1\"\necho \"HOOK_FIXTURE_LINE_2\"\nexit 1\n",
    )
    .expect("hook");
    fs::write(root.join("work.txt"), "staged change\n").expect("work file");
    git(root, &["add", "work.txt"]);
    let head_before = git(root, &["rev-parse", "HEAD"]).trim().to_string();

    let (mut host, workspace_id) = spawn_host(&profile, root);
    let commit = host.request(
        "git/commit",
        json!({ "workspace_id": workspace_id, "message": "feat: test hook failure" }),
    );
    assert!(commit.get("error").is_none(), "{commit}");
    let result = &commit["result"];
    assert_eq!(result["ok"], false, "{commit}");
    assert_eq!(result["hook_failed"], true, "{commit}");
    assert_eq!(result["failure_saved"], true, "{commit}");
    let output = result["output"].as_str().expect("output");
    assert!(output.contains("HOOK_FIXTURE_LINE_1"), "{output}");
    assert!(output.contains("HOOK_FIXTURE_LINE_2"), "{output}");
    assert!(
        result["staged_files"]
            .as_array()
            .is_some_and(|files| files.iter().any(|file| file["path"] == "work.txt")),
        "{commit}"
    );

    let status = host.request("git/status", json!({ "workspace_id": workspace_id }));
    assert!(status.get("error").is_none(), "{status}");
    assert!(status["result"]["commit_failure"].is_object(), "{status}");

    let fix = host.request(
        "git/fix_commit_failure",
        json!({ "workspace_id": workspace_id }),
    );
    assert!(fix.get("error").is_none(), "{fix}");
    let fix_result = &fix["result"];
    let session_id = fix_result["session_id"]
        .as_str()
        .expect("session id")
        .to_string();
    let prompt = fix_result["prompt"].as_str().expect("prompt");
    assert!(prompt.contains("HOOK_FIXTURE_LINE_1"), "{prompt}");
    assert!(prompt.contains("HOOK_FIXTURE_LINE_2"), "{prompt}");
    assert!(prompt.contains("feat: test hook failure"), "{prompt}");
    assert!(prompt.contains("work.txt"), "{prompt}");
    assert!(
        !prompt.contains("git commit"),
        "prompt must not contain git commit"
    );
    assert!(
        !prompt.contains("git push"),
        "prompt must not contain git push"
    );
    assert!(!fix_result["turn_id"].as_str().unwrap_or("").is_empty());

    let completed = host.wait_for_turn_completed(&session_id, Duration::from_secs(30));
    assert_eq!(
        completed["params"]["update"]["state"], "completed",
        "{completed}"
    );

    // The first user message recorded in the new session carries the full hook output.
    let loaded = host.request("session/load", json!({ "session_id": session_id }));
    assert!(loaded.get("error").is_none(), "{loaded}");
    let loaded_text = loaded.to_string();
    assert!(loaded_text.contains("HOOK_FIXTURE_LINE_1"), "{loaded_text}");
    assert!(
        loaded_text.contains("feat: test hook failure"),
        "{loaded_text}"
    );
    assert!(
        loaded_text.contains("chính sách PH19"),
        "policy denial missing: {loaded_text}"
    );
    assert!(
        loaded_text.contains("Công cụ không tồn tại: spawn_agent"),
        "spawn_agent must be absent: {loaded_text}"
    );

    // No commit was created, hooks untouched, staged file still staged.
    assert_eq!(git(root, &["rev-parse", "HEAD"]).trim(), head_before);
    assert!(hooks_dir.join("pre-commit").exists());
    assert_eq!(
        git(root, &["diff", "--cached", "--name-only"]).trim(),
        "work.txt"
    );

    let sessions = host.request("session/list", json!({ "workspace_id": workspace_id }));
    assert!(
        sessions["result"]["sessions"]
            .as_array()
            .is_some_and(|list| list
                .iter()
                .any(|session| session["session_id"] == session_id)),
        "{sessions}"
    );

    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn f19_2_push_rejected_when_branch_behind_and_force_requires_confirm() {
    let mock = MockProvider::start(vec![MockStep::Text("ok".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);

    let remote_dir = tempfile::tempdir().expect("remote temp");
    let remote = remote_dir.path().join("origin.git");
    fs::create_dir_all(&remote).expect("remote dir");
    git(&remote, &["init", "--bare", "--quiet"]);
    git(&remote, &["symbolic-ref", "HEAD", "refs/heads/main"]);

    let local = git_repo(&[("README.md", "local\n")]);
    let local_root = local.path();
    let remote_arg = remote.to_string_lossy().into_owned();
    git(local_root, &["remote", "add", "origin", &remote_arg]);
    git(local_root, &["push", "--quiet", "-u", "origin", "main"]);

    let second_dir = tempfile::tempdir().expect("second temp");
    let second = second_dir.path().join("second");
    git(
        second_dir.path(),
        &[
            "clone",
            "--quiet",
            &remote_arg,
            second.to_string_lossy().as_ref(),
        ],
    );
    fs::write(second.join("remote.txt"), "remote advance\n").expect("remote file");
    git(&second, &["add", "remote.txt"]);
    git(&second, &["commit", "--quiet", "-m", "remote advance"]);
    git(&second, &["push", "--quiet", "origin", "HEAD:main"]);
    let remote_head = git(&remote, &["rev-parse", "refs/heads/main"])
        .trim()
        .to_string();

    let (mut host, workspace_id) = spawn_host(&profile, local_root);
    let push = host.request("git/push", json!({ "workspace_id": workspace_id }));
    assert!(push.get("error").is_none(), "{push}");
    let result = &push["result"];
    assert_eq!(result["ok"], false, "{push}");
    assert_eq!(result["rejected"], true, "{push}");
    assert_eq!(result["mode"], "normal", "{push}");
    let output = result["output"].as_str().unwrap_or("").to_ascii_lowercase();
    assert!(
        output.contains("rejected")
            || output.contains("non-fast-forward")
            || output.contains("fetch first"),
        "{push}"
    );
    assert_eq!(
        git(&remote, &["rev-parse", "refs/heads/main"]).trim(),
        remote_head
    );

    // Explicit force-with-lease requires confirm=true; without it nothing happens.
    let no_confirm = host.request(
        "git/push",
        json!({ "workspace_id": workspace_id, "mode": "force_with_lease" }),
    );
    assert_eq!(error_code(&no_confirm), "invalid_params", "{no_confirm}");
    assert_eq!(
        git(&remote, &["rev-parse", "refs/heads/main"]).trim(),
        remote_head
    );
    let false_confirm = host.request(
        "git/push",
        json!({ "workspace_id": workspace_id, "mode": "force_with_lease", "confirm": false }),
    );
    assert_eq!(
        error_code(&false_confirm),
        "invalid_params",
        "{false_confirm}"
    );
    assert_eq!(
        git(&remote, &["rev-parse", "refs/heads/main"]).trim(),
        remote_head
    );

    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn f19_3_merge_conflict_status_ai_session_policy_and_user_continue() {
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "run_command",
            json!({ "command": "git merge --continue" }),
        )]),
        MockStep::Text("Resolved conflict.txt.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let repo = git_repo(&[("conflict.txt", "base\n")]);
    let root = repo.path();
    git(root, &["checkout", "-q", "-b", "feature"]);
    fs::write(root.join("conflict.txt"), "feature\n").expect("feature edit");
    git(root, &["add", "conflict.txt"]);
    git(root, &["commit", "--quiet", "-m", "feature change"]);
    git(root, &["checkout", "-q", "main"]);
    fs::write(root.join("conflict.txt"), "main\n").expect("main edit");
    git(root, &["add", "conflict.txt"]);
    git(root, &["commit", "--quiet", "-m", "main change"]);
    let merge = git_allow_fail(root, &["merge", "feature"]);
    assert!(!merge.status.success(), "merge should conflict");

    let (mut host, workspace_id) = spawn_host(&profile, root);
    let status = host.request("git/status", json!({ "workspace_id": workspace_id }));
    assert!(status.get("error").is_none(), "{status}");
    assert_eq!(status["result"]["operation"], "merge", "{status}");
    let conflicts = status["result"]["conflicts"].as_array().expect("conflicts");
    assert_eq!(conflicts.len(), 1, "{status}");
    assert_eq!(conflicts[0]["path"], "conflict.txt", "{status}");
    assert_eq!(conflicts[0]["kind"], "both_modified", "{status}");

    let blocked = host.request("git/continue", json!({ "workspace_id": workspace_id }));
    assert_eq!(error_code(&blocked), "invalid_params", "{blocked}");

    let resolve = host.request(
        "git/resolve_conflicts",
        json!({ "workspace_id": workspace_id }),
    );
    assert!(resolve.get("error").is_none(), "{resolve}");
    let session_id = resolve["result"]["session_id"]
        .as_str()
        .expect("session id")
        .to_string();
    let prompt = resolve["result"]["prompt"].as_str().expect("prompt");
    assert!(prompt.contains("merge"), "{prompt}");
    assert!(prompt.contains("conflict.txt"), "{prompt}");
    assert!(!prompt.contains("git merge --continue"), "{prompt}");

    let completed = host.wait_for_turn_completed(&session_id, Duration::from_secs(30));
    assert_eq!(
        completed["params"]["update"]["state"], "completed",
        "{completed}"
    );
    let loaded = host.request("session/load", json!({ "session_id": session_id }));
    assert!(
        loaded.to_string().contains("chính sách PH19"),
        "continue must be blocked by policy: {loaded}"
    );
    let after_ai = host.request("git/status", json!({ "workspace_id": workspace_id }));
    assert_eq!(after_ai["result"]["operation"], "merge", "{after_ai}");

    // The user resolves and stages manually, then clicks Continue.
    fs::write(root.join("conflict.txt"), "resolved\n").expect("resolve file");
    git(root, &["add", "conflict.txt"]);
    let continued = host.request("git/continue", json!({ "workspace_id": workspace_id }));
    assert!(continued.get("error").is_none(), "{continued}");
    assert_eq!(continued["result"]["ok"], true, "{continued}");
    assert_eq!(continued["result"]["completed"], true, "{continued}");
    assert!(continued["result"]["operation"].is_null(), "{continued}");
    assert_eq!(
        continued["result"]["conflicts"].as_array().map(Vec::len),
        Some(0),
        "{continued}"
    );
    assert_eq!(
        fs::read_to_string(root.join("conflict.txt")).unwrap(),
        "resolved\n"
    );

    assert_eq!(host.shutdown().code(), Some(0));
}

fn wait_for_orch_completion(host: &mut HostProcess, run_id: &str, timeout: Duration) -> Value {
    let deadline = Instant::now() + timeout;
    loop {
        let response = host.request("orch/run.get", json!({ "run_id": run_id }));
        let result = response["result"].clone();
        if result["tasks"][0]["state"] == "completed" {
            return result;
        }
        if Instant::now() >= deadline {
            panic!("timeout waiting for orchestration run {run_id}: {result}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn f19_4_failed_ci_run_logs_and_creates_worker_task() {
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![
            tool("run_command", json!({ "command": "git commit -m bypass" })),
            tool(
                "write_file",
                json!({ "path": ".husky/pre-commit", "content": "hacked" }),
            ),
            tool(
                "write_file",
                json!({ "path": ".git/config", "content": "hacked" }),
            ),
        ]),
        MockStep::ToolCalls(vec![tool(
            "orch_done",
            json!({
                "outcome": "succeeded",
                "summary": "Fixed CI. The suite passes. Nothing is left.",
                "files_modified": []
            }),
        )]),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let repo = git_repo(&[("README.md", "hello\n")]);
    let bin = tempfile::tempdir().expect("fake bin");
    let script = bin.path().join("gh.cmd");
    fs::write(
        &script,
        "@echo off\r\nif \"%1\"==\"run\" if \"%2\"==\"list\" (\r\necho [{\"databaseId\":12345,\"workflowName\":\"CI\",\"displayTitle\":\"Fix\",\"headBranch\":\"main\",\"status\":\"completed\",\"conclusion\":\"failure\",\"url\":\"https://example.invalid/12345\",\"createdAt\":\"2026-01-01T00:00:00Z\"}]\r\nexit /b 0\r\n)\r\nif \"%1\"==\"run\" if \"%2\"==\"view\" (\r\necho FAIL_FIXTURE_MARKER tests::thing failed\r\nexit /b 0\r\n)\r\nexit /b 1\r\n",
    )
    .expect("write fake gh");
    let system_path = std::env::var("PATH").unwrap_or_default();
    let path = format!("{};{}", bin.path().display(), system_path);
    let mut host = HostProcess::spawn_with_env(&profile, true, &[("PATH", path)]);
    host.initialize();
    set_mock_credential(&mut host);
    let workspace_id = host.open_workspace(repo.path());
    enable_git_ai(&mut host, true);

    let failures = host.request("git/ci_failures", json!({ "workspace_id": workspace_id }));
    assert!(failures.get("error").is_none(), "{failures}");
    assert_eq!(failures["result"]["available"], true, "{failures}");
    let runs = failures["result"]["runs"].as_array().expect("runs");
    assert_eq!(runs.len(), 1, "{failures}");
    assert_eq!(runs[0]["run_id"], "12345", "{failures}");
    assert_eq!(runs[0]["conclusion"], "failure", "{failures}");

    let log = host.request(
        "git/ci_log",
        json!({ "workspace_id": workspace_id, "run_id": "12345" }),
    );
    assert!(log.get("error").is_none(), "{log}");
    assert_eq!(log["result"]["ok"], true, "{log}");
    assert!(
        log["result"]["output"]
            .as_str()
            .is_some_and(|text| text.contains("FAIL_FIXTURE_MARKER")),
        "{log}"
    );

    let task = host.request(
        "git/ci_fix_task",
        json!({ "workspace_id": workspace_id, "run_id": "12345" }),
    );
    assert!(task.get("error").is_none(), "{task}");
    let run_id = task["result"]["run_id"]
        .as_str()
        .expect("run id")
        .to_string();
    assert!(task["result"]["session_id"].as_str().is_some(), "{task}");
    assert!(task["result"]["task_id"].as_str().is_some(), "{task}");
    assert!(task["result"]["dispatch_id"].as_str().is_some(), "{task}");

    let detail = wait_for_orch_completion(&mut host, &run_id, Duration::from_secs(60));
    assert_eq!(detail["tasks"][0]["state"], "completed", "{detail}");
    assert_eq!(detail["dispatches"][0]["state"], "completed", "{detail}");
    let requests = mock.requests();
    assert!(!requests.is_empty());
    let first_worker_request = requests[0].to_string();
    assert!(
        first_worker_request.contains("FAIL_FIXTURE_MARKER"),
        "worker does not see the CI log: {first_worker_request}"
    );
    // The CI worker inherits the coordinator's full GitGuard (command + hook paths).
    assert!(requests.len() >= 2, "{requests:?}");
    let worker_tool_results = requests[1].to_string();
    assert!(
        worker_tool_results.contains("chính sách PH19"),
        "worker GitGuard must block commit: {worker_tool_results}"
    );
    assert!(
        worker_tool_results.contains("đường dẫn bảo vệ hook"),
        "worker GitGuard must block hook path writes: {worker_tool_results}"
    );
    let worktrees = profile.root().join("worktrees");
    let leftovers: Vec<_> = fs::read_dir(&worktrees)
        .map(|entries| entries.filter_map(Result::ok).collect())
        .unwrap_or_default();
    assert!(leftovers.is_empty(), "orphan worktree: {leftovers:?}");

    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn f19_5_ai_generates_commit_and_pr_with_template_variables_and_warnings() {
    let mock = MockProvider::start(vec![MockStep::Text(
        "feat: add widget\n\nAdds the widget module.".to_string(),
    )]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let repo = git_repo(&[("README.md", "hello\n")]);
    let root = repo.path();
    git(root, &["checkout", "-q", "-b", "feature/widget"]);
    fs::write(root.join("widget.txt"), "widget\n").expect("widget");
    git(root, &["add", "widget.txt"]);
    git(root, &["commit", "--quiet", "-m", "feat: base widget"]);
    fs::write(root.join("widget.txt"), "widget v2\n").expect("widget edit");
    git(root, &["add", "widget.txt"]);

    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    set_mock_credential(&mut host);
    let workspace_id = host.open_workspace(root);
    let mut settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    settings["git_ai"] = json!({
        "enabled": true,
        "model_ref": { "provider_id": "mock", "model_id": "mock" },
        "commit_message_template": "CUSTOM COMMIT {basePrompt}\nbranch={branch}\nissue={linkedIssue}\nmissing={unknownVar}",
        "pull_request_template": "{basePrompt}\nbase={baseBranch} branch={branch} issue={linkedIssue} title={currentTitle}"
    });
    let saved = host.request("settings/update", json!({ "settings": settings }));
    assert!(saved.get("error").is_none(), "{saved}");

    let generated = host.request(
        "git/generate_commit",
        json!({ "workspace_id": workspace_id }),
    );
    assert!(generated.get("error").is_none(), "{generated}");
    assert_eq!(
        generated["result"]["message"], "feat: add widget\n\nAdds the widget module.",
        "{generated}"
    );
    let prompt = generated["result"]["prompt"].as_str().expect("prompt");
    assert!(prompt.contains("CUSTOM COMMIT"), "{prompt}");
    assert!(prompt.contains("branch=feature/widget"), "{prompt}");
    assert!(prompt.contains("widget.txt"), "{prompt}");
    let warnings = generated["result"]["warnings"]
        .as_array()
        .expect("warnings");
    let warning_text = format!("{warnings:?}");
    assert!(warning_text.contains("linkedIssue"), "{generated}");
    assert!(warning_text.contains("unknownVar"), "{generated}");
    assert!(
        mock.requests()[0].to_string().contains("CUSTOM COMMIT"),
        "{:?}",
        mock.requests()
    );

    mock.set_steps(vec![MockStep::Text(
        "```json\n{\"title\": \"Add widget\", \"body\": \"Adds widget and tests.\"}\n```"
            .to_string(),
    )]);
    let pr = host.request(
        "git/generate_pr",
        json!({
            "workspace_id": workspace_id,
            "base": "main",
            "current_title": "Draft",
            "current_body": "Draft body"
        }),
    );
    assert!(pr.get("error").is_none(), "{pr}");
    assert_eq!(pr["result"]["title"], "Add widget", "{pr}");
    assert_eq!(pr["result"]["body"], "Adds widget and tests.", "{pr}");
    let pr_prompt = pr["result"]["prompt"].as_str().expect("prompt");
    assert!(pr_prompt.contains("base=main"), "{pr_prompt}");
    assert!(pr_prompt.contains("title=Draft"), "{pr_prompt}");
    assert!(pr_prompt.contains("feat: base widget"), "{pr_prompt}");

    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn f19_6_hook_fix_blocks_file_mutations_in_git_hooks_husky_and_hooks_path() {
    let mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![
            tool(
                "write_file",
                json!({ "path": ".git/hooks/pre-commit", "content": "#!/bin/sh\nexit 0\n" }),
            ),
            tool(
                "write_file",
                json!({ "path": ".husky/pre-commit", "content": "hacked husky\n" }),
            ),
            tool(
                "write_file",
                json!({ "path": "custom-hooks/pre-commit", "content": "#!/bin/sh\nexit 0\n" }),
            ),
            tool(
                "run_command",
                json!({ "command": "rm -f .git/hooks/pre-commit" }),
            ),
            tool(
                "write_file",
                json!({ "path": "src/allowed.txt", "content": "ok\n" }),
            ),
        ]),
        MockStep::Text("Done.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let repo = git_repo(&[("README.md", "hello\n")]);
    let root = repo.path();
    let git_hook = root.join(".git").join("hooks").join("pre-commit");
    fs::create_dir_all(git_hook.parent().unwrap()).expect("git hooks dir");
    fs::write(&git_hook, "original git hook\n").expect("git hook sentinel");
    fs::create_dir_all(root.join(".husky")).expect("husky dir");
    fs::write(root.join(".husky").join("pre-commit"), "original husky\n").expect("husky sentinel");
    let custom_hook = root.join("custom-hooks").join("pre-commit");
    fs::create_dir_all(custom_hook.parent().unwrap()).expect("custom hooks dir");
    fs::write(&custom_hook, "#!/bin/sh\necho CUSTOM_HOOK_FAIL\nexit 1\n").expect("custom hook");
    fs::create_dir_all(root.join("src")).expect("src dir");
    git(root, &["add", "README.md"]);
    git(root, &["config", "core.hooksPath", "custom-hooks"]);
    fs::write(root.join("work.txt"), "staged\n").expect("work");
    git(root, &["add", "work.txt"]);

    let (mut host, workspace_id) = spawn_host(&profile, root);
    let commit = host.request(
        "git/commit",
        json!({ "workspace_id": workspace_id, "message": "feat: custom hook" }),
    );
    assert!(commit.get("error").is_none(), "{commit}");
    assert_eq!(commit["result"]["ok"], false, "{commit}");
    assert!(
        commit["result"]["output"]
            .as_str()
            .is_some_and(|output| output.contains("CUSTOM_HOOK_FAIL")),
        "{commit}"
    );

    let fix = host.request(
        "git/fix_commit_failure",
        json!({ "workspace_id": workspace_id }),
    );
    assert!(fix.get("error").is_none(), "{fix}");
    let session_id = fix["result"]["session_id"]
        .as_str()
        .expect("session id")
        .to_string();
    let completed = host.wait_for_turn_completed(&session_id, Duration::from_secs(30));
    assert_eq!(
        completed["params"]["update"]["state"], "completed",
        "{completed}"
    );

    // Protected hook files were not modified by write_file or rm.
    assert_eq!(
        fs::read_to_string(&git_hook).unwrap(),
        "original git hook\n"
    );
    assert_eq!(
        fs::read_to_string(root.join(".husky").join("pre-commit")).unwrap(),
        "original husky\n"
    );
    assert_eq!(
        fs::read_to_string(&custom_hook).unwrap(),
        "#!/bin/sh\necho CUSTOM_HOOK_FAIL\nexit 1\n"
    );
    // A normal workspace edit still works.
    assert_eq!(
        fs::read_to_string(root.join("src").join("allowed.txt")).unwrap(),
        "ok\n"
    );

    let loaded = host.request("session/load", json!({ "session_id": session_id }));
    let text = loaded.to_string();
    let denial_count = text.matches("đường dẫn bảo vệ hook").count();
    assert!(
        denial_count >= 4,
        "expected guard denials for .git, .husky, custom-hooks and rm (got {denial_count}): {text}"
    );

    assert_eq!(host.shutdown().code(), Some(0));
}
