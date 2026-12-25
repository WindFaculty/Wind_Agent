//! F19 (TASK-ORCH-019): host Git RPCs, hook-fix AI session with policy
//! enforcement, conflict resolution, push rejection without force, and CI
//! fix tasks, using temporary git repositories and a stub `gh` (no network).

use crate::common;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture, tool};
use serde_json::{Value, json};
use windagent_testkit::git::{
    git_repo_on_main as git_repo, output as git_allow_fail, stdout as git,
};

fn read_blob(client: &mut Client, blob_id: &Value) -> String {
    client.call("blob.read", json!({ "blob_id": blob_id }))["data"]
        .as_str()
        .expect("blob text")
        .to_string()
}

fn wait_session_turn_completed(
    client: &mut Client,
    session_id: &str,
    turn_id: &str,
    timeout: Duration,
) -> Value {
    let loaded = client.call("session.get", json!({ "session_id": session_id }));
    if let Some(turn) = loaded["turns"].as_array().and_then(|turns| {
        turns.iter().find(|turn| {
            turn["turn_id"] == turn_id
                && matches!(
                    turn["state"].as_str(),
                    Some("completed" | "cancelled" | "failed" | "interrupted")
                )
        })
    }) {
        return turn.clone();
    }
    let topic = format!("session:{session_id}");
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": topic, "since": loaded["watermark"] }] }),
    );
    client.wait_for_turn_end(session_id, turn_id, timeout)
}

fn enable_git_ai(client: &mut Client, orchestration: bool) {
    let current = client.call("setting.get", json!({}));
    let mut git_ai = current["setting"]["git_ai"].clone();
    git_ai["enabled"] = json!(true);
    git_ai["model_ref"] = json!({ "provider_id": "mock", "model_id": "mock" });
    let mut patch = json!({
        "expected_revision": current["setting"]["revision"],
        "git_ai": git_ai,
    });
    if orchestration {
        let mut orch = current["setting"]["orchestration"].clone();
        orch["enabled"] = json!(true);
        orch["min_free_disk_gb"] = json!(0);
        patch["orchestration"] = orch;
    }
    client.call("setting.update", patch);
}

fn spawn_host(profile: &ProfileFixture, workspace: &Path) -> (Client, String) {
    let (mut client, _) = Client::open(profile);
    let workspace_id = client.open_workspace(workspace);
    enable_git_ai(&mut client, false);
    (client, workspace_id)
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
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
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

    let (mut client, workspace_id) = spawn_host(&profile, root);
    let commit = client.call(
        "git.commit.create",
        json!({ "workspace_id": workspace_id, "message": "feat: test hook failure" }),
    );
    assert_eq!(commit["ok"], false, "{commit}");
    assert_eq!(commit["hook_failed"], true, "{commit}");
    assert_eq!(commit["failure_saved"], true, "{commit}");
    let output = read_blob(&mut client, &commit["output"]);
    assert!(output.contains("HOOK_FIXTURE_LINE_1"), "{output}");
    assert!(output.contains("HOOK_FIXTURE_LINE_2"), "{output}");
    assert!(
        commit["staged_files"]
            .as_array()
            .is_some_and(|files| files.iter().any(|file| file["path"] == "work.txt")),
        "{commit}"
    );

    let status = client.call("git.status", json!({ "workspace_id": workspace_id }));
    assert!(status["commit_failure"].is_object(), "{status}");

    let fix = client.call("git.fix.commit", json!({ "workspace_id": workspace_id }));
    let session_id = fix["session_id"].as_str().expect("session id").to_string();
    let turn_id = fix["turn_id"].as_str().expect("turn id").to_string();
    let prompt = fix["prompt"].as_str().expect("prompt");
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
    assert!(!turn_id.is_empty());

    let completed =
        wait_session_turn_completed(&mut client, &session_id, &turn_id, Duration::from_secs(30));
    assert_eq!(completed["state"], "completed", "{completed}");

    // The first user message recorded in the new session carries the full hook output.
    let loaded = client.call("session.get", json!({ "session_id": session_id }));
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

    let sessions = client.call("session.list", json!({ "workspace_id": workspace_id }));
    assert!(
        sessions["items"].as_array().is_some_and(|list| list
            .iter()
            .any(|session| session["session_id"] == session_id)),
        "{sessions}"
    );

    client.close();
}

#[test]
fn f19_2_push_rejected_when_branch_behind_and_force_requires_confirm() {
    let mock = MockProvider::start(vec![MockStep::Text("ok".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);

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

    let (mut client, workspace_id) = spawn_host(&profile, local_root);
    let push = client.call("git.push", json!({ "workspace_id": workspace_id }));
    assert_eq!(push["ok"], false, "{push}");
    assert_eq!(push["rejected"], true, "{push}");
    assert_eq!(push["mode"], "normal", "{push}");
    let output = read_blob(&mut client, &push["output"]).to_ascii_lowercase();
    assert!(
        output.contains("rejected")
            || output.contains("non-fast-forward")
            || output.contains("fetch first"),
        "{push}: {output}"
    );
    assert_eq!(
        git(&remote, &["rev-parse", "refs/heads/main"]).trim(),
        remote_head
    );

    // Explicit force-with-lease requires confirm=true; without it nothing happens.
    let no_confirm = client.error(
        "git.push",
        json!({ "workspace_id": workspace_id, "mode": "force_with_lease" }),
    );
    assert_eq!(no_confirm["code"], "invalid_params", "{no_confirm}");
    assert_eq!(
        git(&remote, &["rev-parse", "refs/heads/main"]).trim(),
        remote_head
    );
    let false_confirm = client.error(
        "git.push",
        json!({ "workspace_id": workspace_id, "mode": "force_with_lease", "confirm": false }),
    );
    assert_eq!(false_confirm["code"], "invalid_params", "{false_confirm}");
    assert_eq!(
        git(&remote, &["rev-parse", "refs/heads/main"]).trim(),
        remote_head
    );

    client.close();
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
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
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

    let (mut client, workspace_id) = spawn_host(&profile, root);
    let status = client.call("git.status", json!({ "workspace_id": workspace_id }));
    assert_eq!(status["operation"], "merge", "{status}");
    let conflicts = status["conflicts"].as_array().expect("conflicts");
    assert_eq!(conflicts.len(), 1, "{status}");
    assert_eq!(conflicts[0]["path"], "conflict.txt", "{status}");
    assert_eq!(conflicts[0]["kind"], "both_modified", "{status}");

    let blocked = client.error("git.continue", json!({ "workspace_id": workspace_id }));
    assert_eq!(blocked["code"], "invalid_state", "{blocked}");
    assert_eq!(blocked["details"]["state"], "conflicts", "{blocked}");

    let resolve = client.call("git.fix.conflict", json!({ "workspace_id": workspace_id }));
    let session_id = resolve["session_id"]
        .as_str()
        .expect("session id")
        .to_string();
    let turn_id = resolve["turn_id"].as_str().expect("turn id").to_string();
    let prompt = resolve["prompt"].as_str().expect("prompt");
    assert!(prompt.contains("merge"), "{prompt}");
    assert!(prompt.contains("conflict.txt"), "{prompt}");
    assert!(!prompt.contains("git merge --continue"), "{prompt}");

    let completed =
        wait_session_turn_completed(&mut client, &session_id, &turn_id, Duration::from_secs(30));
    assert_eq!(completed["state"], "completed", "{completed}");
    let loaded = client.call("session.get", json!({ "session_id": session_id }));
    assert!(
        loaded.to_string().contains("chính sách PH19"),
        "continue must be blocked by policy: {loaded}"
    );
    let after_ai = client.call("git.status", json!({ "workspace_id": workspace_id }));
    assert_eq!(after_ai["operation"], "merge", "{after_ai}");

    // The user resolves and stages manually, then clicks Continue.
    fs::write(root.join("conflict.txt"), "resolved\n").expect("resolve file");
    git(root, &["add", "conflict.txt"]);
    let continued = client.call("git.continue", json!({ "workspace_id": workspace_id }));
    assert_eq!(continued["ok"], true, "{continued}");
    assert_eq!(continued["completed"], true, "{continued}");
    assert!(continued["operation"].is_null(), "{continued}");
    assert_eq!(
        continued["conflicts"].as_array().map(Vec::len),
        Some(0),
        "{continued}"
    );
    assert_eq!(
        fs::read_to_string(root.join("conflict.txt")).unwrap(),
        "resolved\n"
    );

    client.close();
}

fn wait_for_orch_completion(client: &mut Client, run_id: &str, timeout: Duration) -> Value {
    let deadline = Instant::now() + timeout;
    loop {
        let result = client.call("orchestration.run.get", json!({ "run_id": run_id }));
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
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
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
    let (mut client, _) = Client::open_with_env(&profile, &[("PATH", path)]);
    let workspace_id = client.open_workspace(repo.path());
    enable_git_ai(&mut client, true);

    let failures = client.call("git.ci.list", json!({ "workspace_id": workspace_id }));
    assert_eq!(failures["available"], true, "{failures}");
    let runs = failures["items"].as_array().expect("items");
    assert_eq!(runs.len(), 1, "{failures}");
    assert_eq!(runs[0]["run_id"], "12345", "{failures}");
    assert_eq!(runs[0]["conclusion"], "failure", "{failures}");

    let log = client.call(
        "git.ci.log",
        json!({ "workspace_id": workspace_id, "run_id": "12345" }),
    );
    assert_eq!(log["ok"], true, "{log}");
    let log_output = read_blob(&mut client, &log["output"]);
    assert!(
        log_output.contains("FAIL_FIXTURE_MARKER"),
        "{log}: {log_output}"
    );

    let task = client.call(
        "git.ci.fix",
        json!({ "workspace_id": workspace_id, "run_id": "12345" }),
    );
    let run_id = task["run_id"].as_str().expect("run id").to_string();
    assert!(task["session_id"].as_str().is_some(), "{task}");
    assert!(task["task_id"].as_str().is_some(), "{task}");
    assert!(task["worker_id"].as_str().is_some(), "{task}");

    let detail = wait_for_orch_completion(&mut client, &run_id, Duration::from_secs(60));
    assert_eq!(detail["tasks"][0]["state"], "completed", "{detail}");
    assert_eq!(
        detail["tasks"][0]["workers"][0]["state"], "succeeded",
        "{detail}"
    );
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

    client.close();
}

#[test]
fn f19_5_ai_generates_commit_and_pr_with_template_variables_and_warnings() {
    let mock = MockProvider::start(vec![MockStep::Text(
        "feat: add widget\n\nAdds the widget module.".to_string(),
    )]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
    let repo = git_repo(&[("README.md", "hello\n")]);
    let root = repo.path();
    git(root, &["checkout", "-q", "-b", "feature/widget"]);
    fs::write(root.join("widget.txt"), "widget\n").expect("widget");
    git(root, &["add", "widget.txt"]);
    git(root, &["commit", "--quiet", "-m", "feat: base widget"]);
    fs::write(root.join("widget.txt"), "widget v2\n").expect("widget edit");
    git(root, &["add", "widget.txt"]);

    let (mut client, _) = Client::open(&profile);
    let workspace_id = client.open_workspace(root);
    let current = client.call("setting.get", json!({}));
    client.call(
        "setting.update",
        json!({
            "expected_revision": current["setting"]["revision"],
            "git_ai": {
                "enabled": true,
                "model_ref": { "provider_id": "mock", "model_id": "mock" },
                "commit_message_template": "CUSTOM COMMIT {basePrompt}\nbranch={branch}\nissue={linkedIssue}\nmissing={unknownVar}",
                "pull_request_template": "{basePrompt}\nbase={baseBranch} branch={branch} issue={linkedIssue} title={currentTitle}"
            }
        }),
    );

    let generated = client.call("git.commit.draft", json!({ "workspace_id": workspace_id }));
    assert_eq!(
        generated["message"], "feat: add widget\n\nAdds the widget module.",
        "{generated}"
    );
    let prompt = generated["prompt"].as_str().expect("prompt");
    assert!(prompt.contains("CUSTOM COMMIT"), "{prompt}");
    assert!(prompt.contains("branch=feature/widget"), "{prompt}");
    assert!(prompt.contains("widget.txt"), "{prompt}");
    let warnings = generated["warnings"].as_array().expect("warnings");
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
    let pr = client.call(
        "git.pr.draft",
        json!({
            "workspace_id": workspace_id,
            "base": "main",
            "current_title": "Draft",
            "current_body": "Draft body"
        }),
    );
    assert_eq!(pr["title"], "Add widget", "{pr}");
    assert_eq!(pr["body"], "Adds widget and tests.", "{pr}");
    let pr_prompt = pr["prompt"].as_str().expect("prompt");
    assert!(pr_prompt.contains("base=main"), "{pr_prompt}");
    assert!(pr_prompt.contains("title=Draft"), "{pr_prompt}");
    assert!(pr_prompt.contains("feat: base widget"), "{pr_prompt}");

    client.close();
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
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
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

    let (mut client, workspace_id) = spawn_host(&profile, root);
    let commit = client.call(
        "git.commit.create",
        json!({ "workspace_id": workspace_id, "message": "feat: custom hook" }),
    );
    assert_eq!(commit["ok"], false, "{commit}");
    let commit_output = read_blob(&mut client, &commit["output"]);
    assert!(
        commit_output.contains("CUSTOM_HOOK_FAIL"),
        "{commit}: {commit_output}"
    );

    let fix = client.call("git.fix.commit", json!({ "workspace_id": workspace_id }));
    let session_id = fix["session_id"].as_str().expect("session id").to_string();
    let turn_id = fix["turn_id"].as_str().expect("turn id").to_string();
    let completed =
        wait_session_turn_completed(&mut client, &session_id, &turn_id, Duration::from_secs(30));
    assert_eq!(completed["state"], "completed", "{completed}");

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

    let loaded = client.call("session.get", json!({ "session_id": session_id }));
    let text = loaded.to_string();
    let denial_count = text.matches("đường dẫn bảo vệ hook").count();
    assert!(
        denial_count >= 4,
        "expected guard denials for .git, .husky, custom-hooks and rm (got {denial_count}): {text}"
    );

    client.close();
}
