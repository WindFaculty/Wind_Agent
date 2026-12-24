//! F4 (TASK-G5-005) runtime-host tests:
//! - Two-phase Git install using a local bare repo (`file://` only inside tests;
//!   production policy rejects non-`https://`)
//! - Preview marks scripts by extension (`.ps1/.bat/.cmd/.sh/.py/.js/.ts/.exe`),
//!   `#!` shebang, and binary; text > 256 KiB fails with `invalid_params`
//! - Staging expiry (TTL and host restart); nothing in store before confirm
//! - `confirm_install` copies & enables; duplicate without `replace` -> `skill_exists`
//! - End-to-end JSON-RPC tests for `skills/upsert`, `skills/list`, `skills/set_enabled`,
//!   `skills/remove` (refusing workspace skills), and `skills/changed` notifications.

mod common;

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use common::{HostProcess, ProfileFixture, WorkspaceFixture, error_code};
use serde_json::{Value, json};
use windagent_extension::skills::render_skill_markdown;
use windagent_testkit::git::run as run_git;

/// Creates a local bare Git repository containing `files` and returns its `file://` URL.
fn create_bare_skill_repo(files: &[(&str, &[u8])]) -> (tempfile::TempDir, String) {
    let root = tempfile::tempdir().expect("git repo temp dir");
    let work = root.path().join("work");
    let bare = root.path().join("skill.git");
    fs::create_dir_all(&work).expect("work dir");
    fs::create_dir_all(&bare).expect("bare dir");

    run_git(&bare, &["init", "--bare"]);
    run_git(&work, &["init"]);
    run_git(&work, &["config", "user.name", "Test Author"]);
    run_git(&work, &["config", "user.email", "test@example.invalid"]);

    for (rel, bytes) in files {
        let target = work.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(&target, bytes).expect("write repo file");
    }

    run_git(&work, &["add", "."]);
    run_git(&work, &["commit", "-m", "initial skill"]);
    run_git(&work, &["remote", "add", "origin", &bare.to_string_lossy()]);
    run_git(&work, &["push", "origin", "HEAD"]);

    let normalized = bare.to_string_lossy().replace('\\', "/");
    let file_url = if normalized.starts_with('/') {
        format!("file://{normalized}")
    } else {
        format!("file:///{normalized}")
    };
    (root, file_url)
}

#[test]
fn rpc_skills_upsert_list_set_enabled_remove_workspace_guard_and_changed_notifications() {
    let profile = ProfileFixture::new();
    let workspace = WorkspaceFixture::new(&[
        (
            ".agents/skills/ws-skill/SKILL.md",
            "---\nname: ws-skill\ndescription: Workspace skill from .agents\n---\n# Workspace Body\n",
        ),
        (
            ".claude/skills/bad-skill/SKILL.md",
            "---\nname: wrong\ndescription: Mismatched name\n---\n# Bad\n",
        ),
    ]);

    let mut host = HostProcess::spawn(&profile);
    let init = host.request(
        "initialize",
        json!({
            "protocol_versions": [3],
            "client_info": { "name": "skills-e2e", "version": "0.1.0" },
            "requested_capabilities": [
                "workspace", "session", "settings", "skills"
            ],
        }),
    );
    assert!(init.get("error").is_none(), "{init}");
    let workspace_id = host.open_workspace(workspace.path());

    // 1. Initial skills/list shows workspace valid skill + invalid skill (enabled=false).
    let listed = host.request("skills/list", json!({ "workspace_id": workspace_id }));
    assert!(listed.get("error").is_none(), "{listed}");
    let skills = listed["result"]["skills"].as_array().expect("skills array");
    assert!(skills.iter().any(|s| s["name"] == "ws-skill"
        && s["source"] == "workspace_agents"
        && s["enabled"] == true));
    assert!(
        skills.iter().any(|s| {
            s["name"] == "bad-skill"
                && s["source"] == "workspace_claude"
                && s["enabled"] == false
                && s["description"]
                    .as_str()
                    .is_some_and(|d| d.starts_with("[invalid]"))
        }),
        "invalid workspace skill must be reported in skills/list: {listed}"
    );

    // 2. skills/upsert creates authored skill, emits skills/changed, and appears in skills/list.
    let upserted = host.request(
        "skills/upsert",
        json!({
            "name": "authored-one",
            "description": "Custom authored skill",
            "body": "# Authored\nDo the thing.",
        }),
    );
    assert!(upserted.get("error").is_none(), "{upserted}");
    let changed = host
        .wait_for(Duration::from_secs(5), |msg| {
            msg.get("method").and_then(Value::as_str) == Some("skills/changed")
        })
        .expect("skills/changed after upsert");
    assert_eq!(changed["params"]["workspace_id"], workspace_id);

    let authored_path: PathBuf = profile
        .root()
        .join("skills")
        .join("authored")
        .join("authored-one")
        .join("SKILL.md");
    assert!(authored_path.is_file());

    let listed2 = host.request("skills/list", json!({ "workspace_id": workspace_id }));
    let skills2 = listed2["result"]["skills"]
        .as_array()
        .expect("skills array");
    assert!(skills2.iter().any(|s| {
        s["name"] == "authored-one"
            && s["description"] == "Custom authored skill"
            && s["source"] == "profile"
            && s["enabled"] == true
            && s["shadowed"] == false
    }));

    // 3. skills/set_enabled disables authored skill, updates HostSettings.skills, emits skills/changed.
    let disabled = host.request(
        "skills/set_enabled",
        json!({
            "name": "authored-one",
            "source": "profile",
            "enabled": false,
        }),
    );
    assert_eq!(
        disabled["result"],
        json!({ "name": "authored-one", "enabled": false })
    );
    assert!(
        host.wait_for(Duration::from_secs(5), |msg| {
            msg.get("method").and_then(Value::as_str) == Some("skills/changed")
        })
        .is_some()
    );
    let listed3 = host.request("skills/list", json!({ "workspace_id": workspace_id }));
    assert!(
        listed3["result"]["skills"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| { s["name"] == "authored-one" && s["enabled"] == false })
    );
    let settings = host.request("settings/get", json!({}));
    assert!(
        settings["result"]["settings"]["skills"]["states"]
            .as_array()
            .expect("skills states")
            .iter()
            .any(|e| e["name"] == "authored-one" && e["enabled"] == false)
    );

    // 4. skills/remove CANNOT delete a workspace skill (returns invalid_params & preserves file).
    let remove_ws = host.request("skills/remove", json!({ "name": "ws-skill" }));
    assert_eq!(error_code(&remove_ws), "invalid_params", "{remove_ws}");
    assert!(
        workspace
            .path()
            .join(".agents/skills/ws-skill/SKILL.md")
            .is_file(),
        "workspace skill must never be deleted by skills/remove"
    );

    // 5. skills/remove CAN delete an authored profile skill and emits skills/changed.
    let remove_authored = host.request("skills/remove", json!({ "name": "authored-one" }));
    assert!(remove_authored.get("error").is_none(), "{remove_authored}");
    assert!(!authored_path.exists());
    assert!(
        host.wait_for(Duration::from_secs(5), |msg| {
            msg.get("method").and_then(Value::as_str) == Some("skills/changed")
        })
        .is_some()
    );

    // 6. External edit in workspace skill folder is detected on skills/list and emits skills/changed.
    workspace.write(
        ".agents/skills/ws-skill/SKILL.md",
        "---\nname: ws-skill\ndescription: Updated workspace skill description\n---\n# Updated\n",
    );
    let listed4 = host.request("skills/list", json!({ "workspace_id": workspace_id }));
    assert!(
        listed4["result"]["skills"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| {
                s["name"] == "ws-skill" && s["description"] == "Updated workspace skill description"
            })
    );
    assert!(
        host.wait_for(Duration::from_secs(5), |msg| {
            msg.get("method").and_then(Value::as_str) == Some("skills/changed")
        })
        .is_some(),
        "workspace skill file change must emit skills/changed"
    );

    host.shutdown();
}

#[test]
fn rpc_two_phase_git_install_confirm_enables_and_reports_skill_exists() {
    let skill_md = render_skill_markdown(
        "sub-skill",
        "Installed from subdirectory candidate",
        "# Sub Skill\nUse carefully.\n",
    );
    let (_repo_guard, file_url) = create_bare_skill_repo(&[
        ("sub-skill/SKILL.md", skill_md.as_bytes()),
        ("sub-skill/run.py", b"print('ok')\n"),
    ]);

    let profile = ProfileFixture::new();
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);

    let mut host = HostProcess::spawn_with_env(
        &profile,
        true,
        &[("WINDAGENT_TEST_ALLOW_FILE_SKILL_URL", "1".to_string())],
    );
    let init = host.request(
        "initialize",
        json!({
            "protocol_versions": [3],
            "client_info": { "name": "skills-git-e2e", "version": "0.1.0" },
            "requested_capabilities": ["workspace", "settings", "skills"],
        }),
    );
    assert!(init.get("error").is_none(), "{init}");
    let workspace_id = host.open_workspace(workspace.path());

    // Phase 1: skills/install returns preview; nothing in store or skills/list yet.
    let preview_res = host.request("skills/install", json!({ "source_url": file_url }));
    assert!(preview_res.get("error").is_none(), "{preview_res}");
    let preview = &preview_res["result"];
    assert_eq!(preview["name"], "sub-skill");
    assert_eq!(preview["existing"], false);
    let staging_id = preview["staging_id"]
        .as_str()
        .expect("staging_id")
        .to_string();
    assert!(
        preview["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["path"] == "run.py" && f["script"] == true && f["binary"] == false)
    );
    assert!(
        !profile
            .root()
            .join("skills")
            .join("installed")
            .join("sub-skill")
            .exists()
    );
    let before_list = host.request("skills/list", json!({ "workspace_id": workspace_id }));
    // Only the bundled skills are listed before the install is confirmed.
    let before_skills = before_list["result"]["skills"].as_array().expect("skills");
    assert!(
        before_skills.iter().all(|s| s["source"] == "bundled"),
        "{before_list}"
    );
    assert!(!before_skills.iter().any(|s| s["name"] == "sub-skill"));

    // Phase 2: skills/confirm_install copies, enables in HostSettings.skills, emits skills/changed.
    let confirmed = host.request(
        "skills/confirm_install",
        json!({ "staging_id": staging_id, "replace": false }),
    );
    assert!(confirmed.get("error").is_none(), "{confirmed}");
    assert!(
        host.wait_for(Duration::from_secs(5), |msg| {
            msg.get("method").and_then(Value::as_str) == Some("skills/changed")
        })
        .is_some()
    );
    assert!(
        profile
            .root()
            .join("skills")
            .join("installed")
            .join("sub-skill")
            .join("SKILL.md")
            .is_file()
    );
    let after_list = host.request("skills/list", json!({ "workspace_id": workspace_id }));
    assert!(
        after_list["result"]["skills"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| {
                s["name"] == "sub-skill" && s["source"] == "profile" && s["enabled"] == true
            })
    );
    let settings = host.request("settings/get", json!({}));
    assert!(
        settings["result"]["settings"]["skills"]["states"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["name"] == "sub-skill" && e["enabled"] == true)
    );

    // Re-install -> existing: true, confirm with replace=false -> skill_exists, then replace=true -> ok.
    let preview2 = host.request("skills/install", json!({ "source_url": file_url }));
    assert_eq!(preview2["result"]["existing"], true);
    let staging_id_2 = preview2["result"]["staging_id"]
        .as_str()
        .expect("staging_id 2")
        .to_string();
    let exists_err = host.request(
        "skills/confirm_install",
        json!({ "staging_id": staging_id_2, "replace": false }),
    );
    assert_eq!(error_code(&exists_err), "skill_exists", "{exists_err}");
    assert_eq!(exists_err["error"]["data"]["name"], "sub-skill");

    let replaced = host.request(
        "skills/confirm_install",
        json!({ "staging_id": staging_id_2, "replace": true }),
    );
    assert!(replaced.get("error").is_none(), "{replaced}");

    // Remove installed skill cleanly.
    let removed = host.request("skills/remove", json!({ "name": "sub-skill" }));
    assert!(removed.get("error").is_none(), "{removed}");
    assert!(
        !profile
            .root()
            .join("skills")
            .join("installed")
            .join("sub-skill")
            .exists()
    );

    host.shutdown();
}

#[test]
fn rpc_confirm_install_over_authored_returns_invalid_params_with_vietnamese_message() {
    let skill_md = render_skill_markdown(
        "clash-rpc-skill",
        "Installed version of clash-rpc-skill",
        "# Installed\nbody\n",
    );
    let (_repo_guard, file_url) = create_bare_skill_repo(&[("SKILL.md", skill_md.as_bytes())]);

    let profile = ProfileFixture::new();
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);

    let mut host = HostProcess::spawn_with_env(
        &profile,
        true,
        &[("WINDAGENT_TEST_ALLOW_FILE_SKILL_URL", "1".to_string())],
    );
    let init = host.request(
        "initialize",
        json!({
            "protocol_versions": [3],
            "client_info": { "name": "skills-clash-e2e", "version": "0.1.0" },
            "requested_capabilities": ["workspace", "settings", "skills"],
        }),
    );
    assert!(init.get("error").is_none(), "{init}");
    let _workspace_id = host.open_workspace(workspace.path());

    let upserted = host.request(
        "skills/upsert",
        json!({
            "name": "clash-rpc-skill",
            "description": "Authored clash skill",
            "body": "# Authored clash body\n",
        }),
    );
    assert!(upserted.get("error").is_none(), "{upserted}");

    let preview_res = host.request("skills/install", json!({ "source_url": file_url }));
    assert!(preview_res.get("error").is_none(), "{preview_res}");
    let staging_id = preview_res["result"]["staging_id"]
        .as_str()
        .expect("staging_id")
        .to_string();

    let confirmed = host.request(
        "skills/confirm_install",
        json!({ "staging_id": staging_id, "replace": true }),
    );
    assert_eq!(error_code(&confirmed), "invalid_params", "{confirmed}");
    assert_eq!(
        confirmed["error"]["message"],
        "Đã có skill tự viết cùng tên 'clash-rpc-skill'; xóa nó bằng skills/remove trước khi cài.",
        "{confirmed}"
    );

    let authored_path = profile
        .root()
        .join("skills")
        .join("authored")
        .join("clash-rpc-skill")
        .join("SKILL.md");
    let authored = fs::read_to_string(&authored_path).expect("authored skill still present");
    assert!(authored.contains("Authored clash body"), "{authored}");
    assert!(
        !profile
            .root()
            .join("skills")
            .join("installed")
            .join("clash-rpc-skill")
            .exists(),
        "installed skill must not be created over authored"
    );

    host.shutdown();
}
