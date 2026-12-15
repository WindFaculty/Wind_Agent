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
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use common::{HostProcess, ProfileFixture, WorkspaceFixture, error_code};
use serde_json::{Value, json};
use windagent_agent::skills::render_skill_markdown;
use windagent_protocol::v3::ErrorCode;
use windagent_runtime_host::skills::SkillManager;
use windagent_store::ProfileRoot;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn run_git(cwd: &Path, args: &[&str]) {
    let mut cmd = Command::new("git");
    cmd.current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let output = cmd.output().expect("run git");
    assert!(
        output.status.success(),
        "git {:?} failed: stdout={} stderr={}",
        args,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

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

#[tokio::test]
async fn production_url_policy_rejects_non_https_urls() {
    let dir = tempfile::tempdir().expect("profile dir");
    let manager = SkillManager::new(ProfileRoot::new(dir.path()));

    for bad_url in [
        "file:///C:/repo.git",
        "http://example.invalid/skill.git",
        "ssh://git@example.invalid/skill.git",
        "git@example.invalid:org/skill.git",
        r"C:\local\repo",
        "--upload-pack=calc.exe",
        "",
        "https://",
        "https:///path",
        "https://example.invalid/has space.git",
    ] {
        let err = manager
            .install_preview(bad_url)
            .await
            .expect_err(&format!("expected rejection for {bad_url}"));
        assert_eq!(err, ErrorCode::InvalidParams, "url={bad_url}");
    }
}

#[tokio::test]
async fn git_install_preview_flags_scripts_shebang_binary_and_two_phase_confirm() {
    let skill_md = render_skill_markdown(
        "git-demo",
        "Skill installed from local bare Git repo",
        "# Usage\n\nFollow these steps.\n",
    );
    let (_repo_guard, file_url) = create_bare_skill_repo(&[
        ("SKILL.md", skill_md.as_bytes()),
        ("notes.md", b"# Notes\nPlain documentation.\n"),
        ("scripts/build.ps1", b"Write-Host 'hi'\n"),
        ("scripts/run.bat", b"@echo off\n"),
        ("scripts/run.cmd", b"@echo off\n"),
        ("scripts/run.sh", b"echo hi\n"),
        ("scripts/tool.py", b"print('hi')\n"),
        ("scripts/tool.js", b"console.log('hi')\n"),
        ("scripts/tool.ts", b"const x: number = 1;\n"),
        ("scripts/tool.exe", b"fake-exe-text"),
        (
            "scripts/shebang-runner",
            b"#!/usr/bin/env bash\necho shebang\n",
        ),
        ("assets/blob.bin", b"\x00\x01\x02\xff\xfe"),
    ]);

    let profile_dir = tempfile::tempdir().expect("profile dir");
    let profile_root = ProfileRoot::new(profile_dir.path());
    let manager = SkillManager::new(profile_root.clone()).with_allow_file_urls(true);

    // Phase 1: preview only — nothing copied to store!
    let preview = manager
        .install_preview(&file_url)
        .await
        .expect("install preview");
    assert_eq!(preview.name, "git-demo");
    assert_eq!(
        preview.description,
        "Skill installed from local bare Git repo"
    );
    assert!(!preview.existing);
    assert!(
        !profile_root
            .skills_installed_dir()
            .join("git-demo")
            .exists(),
        "nothing may be copied into the profile store before confirm_install"
    );

    let file_by_path = |path: &str| {
        preview
            .files
            .iter()
            .find(|f| f.path == path)
            .unwrap_or_else(|| panic!("missing preview file {path}"))
    };

    // Plain docs: non-binary, non-script, full content included.
    let md_file = file_by_path("SKILL.md");
    assert!(!md_file.binary);
    assert!(!md_file.script);
    assert_eq!(md_file.content.as_deref(), Some(skill_md.as_str()));

    let notes = file_by_path("notes.md");
    assert!(!notes.binary);
    assert!(!notes.script);
    assert!(
        notes
            .content
            .as_deref()
            .unwrap()
            .contains("Plain documentation")
    );

    // Extension scripts + shebang script: non-binary, script=true, full content included.
    for script_path in [
        "scripts/build.ps1",
        "scripts/run.bat",
        "scripts/run.cmd",
        "scripts/run.sh",
        "scripts/tool.py",
        "scripts/tool.js",
        "scripts/tool.ts",
        "scripts/tool.exe",
        "scripts/shebang-runner",
    ] {
        let f = file_by_path(script_path);
        assert!(!f.binary, "{script_path} should be text");
        assert!(f.script, "{script_path} must be marked script=true");
        assert!(
            f.content.is_some(),
            "{script_path} must include full content"
        );
    }

    // Binary file: binary=true, script=true, content=None.
    let bin = file_by_path("assets/blob.bin");
    assert!(bin.binary);
    assert!(bin.script, "binary files must be marked script=true");
    assert!(bin.content.is_none());

    // Phase 2: confirm_install copies into <profile>/skills/installed/<name>/ and removes staging.
    let confirmed = manager
        .confirm_install(&preview.staging_id, false)
        .expect("confirm install");
    assert_eq!(confirmed.name, "git-demo");
    assert!(!confirmed.replaced);
    assert!(
        profile_root
            .skills_installed_dir()
            .join("git-demo")
            .join("SKILL.md")
            .is_file()
    );
    assert!(
        !profile_root
            .skills_installed_dir()
            .join("git-demo")
            .join(".git")
            .exists(),
        ".git metadata must not be copied into installed skill"
    );
    assert_eq!(manager.active_staging_count(), 0);

    // Second install of same skill: existing=true; replace=false -> SkillExists; replace=true -> Ok.
    let preview2 = manager
        .install_preview(&file_url)
        .await
        .expect("second preview");
    assert!(preview2.existing);
    let dup_err = manager
        .confirm_install(&preview2.staging_id, false)
        .expect_err("duplicate without replace must fail");
    assert_eq!(
        dup_err,
        ErrorCode::SkillExists {
            name: "git-demo".to_string()
        }
    );
    let replaced = manager
        .confirm_install(&preview2.staging_id, true)
        .expect("confirm with replace=true must succeed");
    assert!(replaced.replaced);
}

#[tokio::test]
async fn git_install_rejects_text_file_over_256_kib() {
    let skill_md = render_skill_markdown("oversize-skill", "Has a huge text file", "# Body\n");
    let oversize = vec![b'a'; 256 * 1024 + 1];
    let (_repo_guard, file_url) =
        create_bare_skill_repo(&[("SKILL.md", skill_md.as_bytes()), ("huge.txt", &oversize)]);

    let profile_dir = tempfile::tempdir().expect("profile dir");
    let profile_root = ProfileRoot::new(profile_dir.path());
    let manager = SkillManager::new(profile_root.clone()).with_allow_file_urls(true);

    let err = manager
        .install_preview(&file_url)
        .await
        .expect_err("text file > 256 KiB must fail with invalid_params");
    assert_eq!(err, ErrorCode::InvalidParams);
    assert_eq!(manager.active_staging_count(), 0);
    assert!(
        !profile_root
            .skills_installed_dir()
            .join("oversize-skill")
            .exists()
    );
}

#[tokio::test]
async fn git_install_staging_expires_after_ttl_and_on_host_restart() {
    let skill_md = render_skill_markdown("expiring-skill", "Expires quickly", "# Body\n");
    let (_repo_guard, file_url) = create_bare_skill_repo(&[("SKILL.md", skill_md.as_bytes())]);

    let profile_dir = tempfile::tempdir().expect("profile dir");
    let profile_root = ProfileRoot::new(profile_dir.path());

    // 1. TTL expiry.
    let short_ttl_mgr = SkillManager::new(profile_root.clone())
        .with_allow_file_urls(true)
        .with_staging_ttl(Duration::from_millis(20));
    let preview = short_ttl_mgr
        .install_preview(&file_url)
        .await
        .expect("preview");
    let staging_path = profile_root.skills_staging_dir().join(&preview.staging_id);
    assert!(staging_path.is_dir());

    tokio::time::sleep(Duration::from_millis(50)).await;

    let err = short_ttl_mgr
        .confirm_install(&preview.staging_id, false)
        .expect_err("expired staging must fail");
    assert_eq!(err, ErrorCode::NotFound);
    assert!(
        !staging_path.exists(),
        "expired staging directory must be deleted"
    );

    // 2. Host restart cleans up any leftover staging directories on disk.
    let long_ttl_mgr = SkillManager::new(profile_root.clone()).with_allow_file_urls(true);
    let preview2 = long_ttl_mgr
        .install_preview(&file_url)
        .await
        .expect("preview 2");
    let staging_path2 = profile_root.skills_staging_dir().join(&preview2.staging_id);
    assert!(staging_path2.is_dir());

    // Simulate host restart by creating a fresh SkillManager for the same profile.
    let restarted = SkillManager::new(profile_root.clone()).with_allow_file_urls(true);
    assert!(
        !staging_path2.exists(),
        "staging directory must be purged on host startup"
    );
    assert_eq!(
        restarted
            .confirm_install(&preview2.staging_id, false)
            .expect_err("staging must not survive restart"),
        ErrorCode::NotFound
    );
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

#[tokio::test]
async fn confirm_install_over_authored_skill_fails_and_preserves_authored() {
    let skill_md = render_skill_markdown(
        "clash-skill",
        "Installed version of clash-skill",
        "# Installed\nbody\n",
    );
    let (_repo_guard, file_url) = create_bare_skill_repo(&[("SKILL.md", skill_md.as_bytes())]);

    let profile_dir = tempfile::tempdir().expect("profile dir");
    let profile_root = ProfileRoot::new(profile_dir.path());
    let manager = SkillManager::new(profile_root.clone()).with_allow_file_urls(true);
    manager
        .upsert_authored("clash-skill", "Authored desc", "# Authored body\n")
        .expect("upsert authored");
    let authored_path = profile_root
        .skills_authored_dir()
        .join("clash-skill")
        .join("SKILL.md");
    let authored_before = fs::read_to_string(&authored_path).expect("read authored");

    let preview = manager
        .install_preview(&file_url)
        .await
        .expect("install preview");
    assert!(preview.existing, "authored same-name counts as existing");

    for replace in [true, false] {
        let err = manager
            .confirm_install(&preview.staging_id, replace)
            .expect_err("authored clash must always fail");
        assert_eq!(err, ErrorCode::InvalidParams, "replace={replace}");
        assert_eq!(
            fs::read_to_string(&authored_path).expect("read authored after"),
            authored_before,
            "authored skill must be untouched (replace={replace})"
        );
        assert!(
            !profile_root
                .skills_installed_dir()
                .join("clash-skill")
                .exists(),
            "nothing may be installed over an authored skill"
        );
    }
    assert_eq!(
        manager.active_staging_count(),
        1,
        "staging kept for retry after removing authored"
    );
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
