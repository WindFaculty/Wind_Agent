//! API v4 `git.*` and `worktree.*` on the real host, on a throwaway Git
//! repository. No command here opens a window or runs `git --help`.

mod common;

use std::path::Path;
use std::process::{Command, Stdio};

use common::v4::Client;
use common::{ProfileFixture, WorkspaceFixture};
use serde_json::{Value, json};

fn git(dir: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    command
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PAGER", "cat")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .env("LC_ALL", "C");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(0x0800_0000);
    }
    let output = command.output().expect("run git");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn init_repo(dir: &Path) {
    git(dir, &["init", "-q"]);
    git(dir, &["config", "user.name", "Test"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
}

fn open_workspace(client: &mut Client, workspace: &WorkspaceFixture) -> String {
    let opened = client.call(
        "workspace.open",
        json!({ "path": workspace.path().to_string_lossy() }),
    );
    opened["workspace_id"]
        .as_str()
        .unwrap_or_else(|| panic!("workspace id: {opened}"))
        .to_owned()
}

fn readable(error: &Value) -> String {
    let message = error["message"].as_str().unwrap_or_default().to_owned();
    assert!(message.len() > 3, "{error}");
    assert!(!message.contains("fatal:"), "raw git stderr in {error}");
    assert!(!message.contains("hint:"), "raw git stderr in {error}");
    message
}

#[test]
fn git_status_commit_and_errors_keep_readable_messages() {
    let profile = ProfileFixture::new();
    let workspace = WorkspaceFixture::new(&[("README.md", "one\n")]);
    init_repo(workspace.path());
    git(workspace.path(), &["add", "README.md"]);
    let (mut client, _) = Client::open(&profile);
    let id = open_workspace(&mut client, &workspace);

    let commit = client.call(
        "git.commit.create",
        json!({ "workspace_id": id, "message": "first commit" }),
    );
    assert_eq!(commit["ok"], true, "{commit}");
    let sha = commit["commit_sha"]
        .as_str()
        .expect("commit sha")
        .to_owned();
    assert_eq!(sha.len(), 40, "{commit}");
    assert_eq!(commit["hook_failed"], false, "{commit}");
    assert_eq!(commit["failure_saved"], false, "{commit}");
    assert_eq!(commit["output_truncated"], false, "{commit}");
    let staged = commit["staged_files"].as_array().expect("staged files");
    assert_eq!(staged.len(), 1, "{commit}");
    assert_eq!(staged[0]["path"], "README.md", "{commit}");
    assert_eq!(staged[0]["status"], "added", "{commit}");
    let output = client.call("blob.read", json!({ "blob_id": commit["output"] }));
    assert_eq!(output["encoding"], "utf8", "{output}");
    assert!(
        output["total_bytes"]
            .as_u64()
            .is_some_and(|bytes| bytes > 0),
        "{output}"
    );
    assert!(
        output["data"]
            .as_str()
            .unwrap_or_default()
            .contains("first commit"),
        "{output}"
    );

    let status = client.call("git.status", json!({ "workspace_id": id }));
    assert_eq!(status["is_repo"], true, "{status}");
    assert_eq!(status["workspace_id"], id, "{status}");
    assert_eq!(status["head_sha"], sha.as_str(), "{status}");
    assert_eq!(status["detached"], false, "{status}");
    assert!(
        status["branch"]
            .as_str()
            .is_some_and(|name| !name.is_empty()),
        "{status}"
    );
    assert_eq!(status["ahead"], 0, "{status}");
    assert_eq!(status["behind"], 0, "{status}");
    assert_eq!(status["staged"], json!([]), "{status}");
    assert_eq!(status["unstaged"], json!([]), "{status}");
    assert_eq!(status["untracked"], json!([]), "{status}");
    assert_eq!(status["conflicts"], json!([]), "{status}");
    assert!(status["operation"].is_null(), "{status}");
    assert!(status["commit_failure"].is_null(), "{status}");
    assert!(
        status["watermark"]["epoch"]
            .as_str()
            .is_some_and(|epoch| !epoch.is_empty()),
        "{status}"
    );

    workspace.write("README.md", "two\n");
    let changed = client.call("git.status", json!({ "workspace_id": id }));
    let unstaged = changed["unstaged"].as_array().expect("unstaged");
    assert_eq!(unstaged.len(), 1, "{changed}");
    assert_eq!(unstaged[0]["path"], "README.md", "{changed}");
    assert_eq!(unstaged[0]["status"], "modified", "{changed}");
    assert!(unstaged[0]["old_path"].is_null(), "{changed}");
    assert_eq!(changed["staged"], json!([]), "{changed}");

    let unknown = client.error("git.status", json!({ "workspace_id": "ws_none" }));
    assert_eq!(unknown["code"], "not_found", "{unknown}");
    let message = readable(&unknown);
    assert!(message.contains("Không"), "{unknown}");

    let push = client.error(
        "git.push",
        json!({ "workspace_id": id, "mode": "force_with_lease" }),
    );
    assert_eq!(push["code"], "invalid_params", "{push}");
    assert_eq!(push["details"]["field"], "confirm", "{push}");
    let push = client.error(
        "git.push",
        json!({ "workspace_id": id, "mode": "force_with_lease", "confirm": false }),
    );
    assert_eq!(push["code"], "invalid_params", "{push}");
    assert_eq!(push["details"]["field"], "confirm", "{push}");

    let pr = client.error("git.pr.draft", json!({ "workspace_id": id, "base": "  " }));
    assert_eq!(pr["code"], "invalid_params", "{pr}");
    assert_eq!(pr["details"]["field"], "base", "{pr}");

    let nothing_staged = client.error(
        "git.commit.create",
        json!({ "workspace_id": id, "message": "không có gì" }),
    );
    assert_eq!(nothing_staged["code"], "invalid_state", "{nothing_staged}");
    assert!(
        readable(&nothing_staged).contains("stage"),
        "{nothing_staged}"
    );

    let continue_op = client.error("git.continue", json!({ "workspace_id": id }));
    assert_eq!(continue_op["code"], "invalid_state", "{continue_op}");
    assert!(readable(&continue_op).starts_with("Không"), "{continue_op}");

    let ci_log = client.error("git.ci.log", json!({ "workspace_id": id, "run_id": "abc" }));
    assert_eq!(ci_log["code"], "invalid_params", "{ci_log}");
    assert!(readable(&ci_log).contains("run_id"), "{ci_log}");

    let fix = client.error("git.fix.commit", json!({ "workspace_id": id }));
    readable(&fix);
    let fix_conflict = client.error("git.fix.conflict", json!({ "workspace_id": id }));
    let message = readable(&fix_conflict);
    assert!(
        message.contains("xung đột") || message.contains("Không") || message.contains("Git AI"),
        "{fix_conflict}"
    );
    client.close();
}

#[test]
fn worktree_list_preview_and_apply_on_an_empty_registry() {
    let profile = ProfileFixture::new();
    let (mut client, _) = Client::open(&profile);

    let listed = client.call("worktree.list", json!({}));
    assert_eq!(listed["items"], json!([]), "{listed}");
    assert!(listed["generated_ms"].as_u64().is_some(), "{listed}");

    let preview = client.call("worktree.cleanup.preview", json!({}));
    assert_eq!(preview["items"], json!([]), "{preview}");
    assert_eq!(preview["eligible_ids"], json!([]), "{preview}");
    assert_eq!(preview["total_eligible_bytes"], 0, "{preview}");
    assert_eq!(preview["rules"]["older_than_days"], 0, "{preview}");
    assert_eq!(
        preview["rules"]["states"],
        json!(["leftover", "discarded"]),
        "{preview}"
    );
    assert_eq!(preview["rules"]["include_dirty"], false, "{preview}");
    assert!(preview["generated_ms"].as_u64().is_some(), "{preview}");

    let filtered = client.call(
        "worktree.cleanup.preview",
        json!({ "workspace_id": "ws_none", "older_than_days": 7, "include_dirty": true }),
    );
    assert_eq!(filtered["items"], json!([]), "{filtered}");
    assert_eq!(filtered["rules"]["older_than_days"], 7, "{filtered}");
    assert_eq!(filtered["rules"]["include_dirty"], true, "{filtered}");
    assert_eq!(filtered["rules"]["workspace_id"], "ws_none", "{filtered}");

    let empty = client.error("worktree.cleanup.apply", json!({ "worktree_ids": [] }));
    assert_eq!(empty["code"], "invalid_params", "{empty}");
    assert_eq!(empty["details"]["field"], "worktree_ids", "{empty}");

    let applied = client.call(
        "worktree.cleanup.apply",
        json!({ "worktree_ids": ["wt_none"] }),
    );
    assert_eq!(applied["deleted"], json!([]), "{applied}");
    assert_eq!(applied["kept"], json!([]), "{applied}");
    let failed = applied["failed"].as_array().expect("failed");
    assert_eq!(failed.len(), 1, "{applied}");
    assert_eq!(failed[0]["worktree_id"], "wt_none", "{applied}");
    assert_eq!(failed[0]["error"], "Không tìm thấy worktree.", "{applied}");
    client.close();
}
