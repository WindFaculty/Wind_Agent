//! API v4: `skill.*`, `mcp.*`, `hook.*`, `agent.*` and topic `extension`.

mod common;

use common::v4::Client;
use common::{HostProcess, ProfileFixture, WorkspaceFixture};
use serde_json::json;

fn open_workspace(profile: &ProfileFixture, workspace: &WorkspaceFixture) -> String {
    let mut opener = HostProcess::spawn(profile);
    opener.initialize();
    let workspace_id = opener.open_workspace(workspace.path());
    assert!(opener.shutdown().success());
    workspace_id
}

fn skill_file(name: &str, description: &str) -> String {
    format!("---\nname: {name}\ndescription: {description}\n---\n\nNội dung skill.\n")
}

#[test]
fn skills_are_listed_and_changed_with_full_events() {
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_owned(), 1)]);
    let workspace = WorkspaceFixture::new(&[
        ("README.md", "demo\n"),
        (
            ".agents/skills/ws-demo/SKILL.md",
            &skill_file("ws-demo", "Skill của workspace"),
        ),
    ]);
    let workspace_id = open_workspace(&profile, &workspace);
    let (mut client, _) = Client::open(&profile);

    let initial = client.call("skill.list", json!({ "workspace_id": workspace_id }));
    let items = initial["items"].as_array().expect("skills");
    let ws_skill = items
        .iter()
        .find(|item| item["name"] == "ws-demo")
        .unwrap_or_else(|| panic!("workspace skill missing: {initial}"));
    assert_eq!(ws_skill["source"], "workspace_agents", "{initial}");
    assert_eq!(ws_skill["enabled"], true, "{initial}");
    assert_eq!(ws_skill["shadowed"], false, "{initial}");
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "extension", "since": initial["watermark"] }] }),
    );

    let first = client.call(
        "skill.upsert",
        json!({ "name": "demo-skill", "description": "Bản đầu", "body": "Quy tắc một" }),
    );
    assert_eq!(first["name"], "demo-skill", "{first}");
    assert_eq!(first["note"], "upsert", "{first}");
    assert_eq!(first["version"].as_str().map(str::len), Some(64), "{first}");
    let created = client.event_where("extension", "skill.updated", |data| {
        data["skill"]["name"] == "demo-skill"
    });
    assert_eq!(created["workspace_id"], workspace_id, "{created}");
    assert_eq!(created["skill"]["source"], "profile", "{created}");
    assert_eq!(created["skill"]["description"], "Bản đầu", "{created}");
    assert_eq!(created["skill"]["enabled"], true, "{created}");

    let second = client.call(
        "skill.upsert",
        json!({ "name": "demo-skill", "description": "Bản sau", "body": "Quy tắc hai" }),
    );
    assert_ne!(second["version"], first["version"], "{second}");
    let updated = client.event_where("extension", "skill.updated", |data| {
        data["skill"]["name"] == "demo-skill" && data["skill"]["description"] == "Bản sau"
    });
    assert_eq!(updated["workspace_id"], workspace_id, "{updated}");
    let listed = client.call("skill.list", json!({ "workspace_id": workspace_id }));
    let demo = listed["items"]
        .as_array()
        .expect("skills")
        .iter()
        .find(|item| item["name"] == "demo-skill")
        .expect("demo-skill listed");
    assert_eq!(demo["source"], "profile", "{listed}");
    assert_eq!(demo["description"], "Bản sau", "{listed}");

    let versions = client.call("skill.version.list", json!({ "name": "demo-skill" }));
    let versions = versions["items"].as_array().expect("versions");
    assert_eq!(versions.len(), 2, "{versions:?}");
    assert_eq!(versions[0]["version"], second["version"], "{versions:?}");
    assert_eq!(versions[0]["note"], "upsert", "{versions:?}");
    assert!(versions[0]["created_ms"].as_u64().is_some(), "{versions:?}");
    assert_eq!(versions[1]["version"], first["version"], "{versions:?}");

    let restored = client.call(
        "skill.version.restore",
        json!({
            "name": "demo-skill",
            "version": first["version"],
            "expected_version": second["version"],
        }),
    );
    assert_eq!(restored["version"], first["version"], "{restored}");
    assert_eq!(restored["name"], "demo-skill", "{restored}");
    let reverted = client.event_where("extension", "skill.updated", |data| {
        data["skill"]["name"] == "demo-skill" && data["skill"]["description"] == "Bản đầu"
    });
    assert_eq!(reverted["workspace_id"], workspace_id, "{reverted}");
    let stale = client.error(
        "skill.version.restore",
        json!({
            "name": "demo-skill",
            "version": second["version"],
            "expected_version": second["version"],
        }),
    );
    assert_eq!(stale["code"], "conflict", "{stale}");

    let disabled = client.call(
        "skill.enabled.set",
        json!({
            "name": "demo-skill",
            "source": "profile",
            "workspace_id": workspace_id,
            "enabled": false,
        }),
    );
    assert_eq!(disabled["name"], "demo-skill", "{disabled}");
    assert_eq!(disabled["enabled"], false, "{disabled}");
    let toggled = client.event_where("extension", "skill.updated", |data| {
        data["skill"]["name"] == "demo-skill" && data["skill"]["enabled"] == false
    });
    assert_eq!(toggled["workspace_id"], workspace_id, "{toggled}");
    let after = client.call("skill.list", json!({ "workspace_id": workspace_id }));
    assert!(
        after["items"]
            .as_array()
            .expect("skills")
            .iter()
            .any(|item| item["name"] == "demo-skill" && item["enabled"] == false),
        "{after}"
    );

    let removed = client.reply("skill.remove", json!({ "name": "demo-skill" }));
    assert!(removed.get("error").is_none(), "{removed}");
    let gone = client.event_where("extension", "skill.removed", |data| {
        data["name"] == "demo-skill"
    });
    assert_eq!(gone["workspace_id"], workspace_id, "{gone}");
    assert_eq!(gone["source"], "profile", "{gone}");
    let missing = client.error("skill.remove", json!({ "name": "demo-skill" }));
    assert_eq!(missing["code"], "not_found", "{missing}");
    client.close();

    // Versions and the installed skill list survive a restart.
    let (mut client, _) = Client::open(&profile);
    let kept = client.call("skill.version.list", json!({ "name": "demo-skill" }));
    assert_eq!(kept["items"].as_array().map(Vec::len), Some(2), "{kept}");
    let again = client.call(
        "skill.upsert",
        json!({
            "name": "demo-skill",
            "description": "Sau khởi động lại",
            "body": "Quy tắc ba",
        }),
    );
    assert_eq!(again["note"], "upsert", "{again}");
    client.close();
}

#[test]
fn mcp_servers_hide_secrets_and_publish_events() {
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_owned(), 1)]);
    let (mut client, _) = Client::open(&profile);
    let initial = client.call("mcp.list", json!({}));
    assert_eq!(initial["items"], json!([]), "{initial}");
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "extension", "since": initial["watermark"] }] }),
    );

    let created = client.call(
        "mcp.upsert",
        json!({
            "server": {
                "server_id": "echo-test",
                "transport": {
                    "type": "stdio",
                    "command": "windagent-khong-co-lenh-nay",
                    "args": [],
                    "env": ["API_TOKEN"],
                },
                "enabled": true,
            },
            "secrets": { "API_TOKEN": "bi-mat-khong-duoc-lo" },
        }),
    );
    assert_eq!(created["server_id"], "echo-test", "{created}");
    assert_eq!(created["enabled"], true, "{created}");
    assert_eq!(created["transport"]["type"], "stdio", "{created}");
    assert_eq!(
        created["transport"]["command"], "windagent-khong-co-lenh-nay",
        "{created}"
    );
    assert_eq!(
        created["transport"]["env"],
        json!([{ "name": "API_TOKEN", "has_value": true }]),
        "{created}"
    );
    assert!(
        !created.to_string().contains("bi-mat-khong-duoc-lo"),
        "{created}"
    );
    let revision = created["revision"].clone();
    assert!(
        revision.as_u64().is_some_and(|value| value > 0),
        "{created}"
    );
    let updated_event = client.event_where("extension", "mcp.updated", |data| {
        data["server_id"] == "echo-test"
    });
    assert_eq!(updated_event["revision"], revision, "{updated_event}");
    assert_eq!(updated_event["enabled"], true, "{updated_event}");

    let stale = client.error(
        "mcp.upsert",
        json!({
            "server": {
                "server_id": "echo-test",
                "transport": { "type": "stdio", "command": "khac", "args": [], "env": [] },
                "enabled": false,
            },
            "expected_revision": 1,
        }),
    );
    assert_eq!(stale["code"], "conflict", "{stale}");
    assert_eq!(stale["details"]["current_revision"], revision, "{stale}");

    let changed = client.call(
        "mcp.upsert",
        json!({
            "server": {
                "server_id": "echo-test",
                "transport": {
                    "type": "stdio",
                    "command": "windagent-khong-co-lenh-nay",
                    "args": ["--co"],
                    "env": ["API_TOKEN"],
                },
                "enabled": false,
            },
            "expected_revision": revision,
        }),
    );
    assert_eq!(changed["enabled"], false, "{changed}");
    assert_ne!(changed["revision"], revision, "{changed}");
    assert_eq!(
        changed["transport"]["env"],
        json!([{ "name": "API_TOKEN", "has_value": true }]),
        "{changed}"
    );
    let disabled = client.event_where("extension", "mcp.updated", |data| {
        data["server_id"] == "echo-test" && data["enabled"] == false
    });
    assert_eq!(disabled["revision"], changed["revision"], "{disabled}");

    let listed = client.call("mcp.list", json!({}));
    assert_eq!(
        listed["items"].as_array().map(Vec::len),
        Some(1),
        "{listed}"
    );
    assert_eq!(listed["items"][0]["server_id"], "echo-test", "{listed}");
    assert_eq!(
        listed["items"][0]["revision"], changed["revision"],
        "{listed}"
    );

    let imported = client.call(
        "mcp.import",
        json!({
            "config_json": json!({
                "mcpServers": {
                    "Local Echo": { "command": "windagent-khong-co-lenh-nay", "env": { "TOKEN": "giu-kin" } }
                }
            }).to_string(),
        }),
    );
    let servers = imported["servers"].as_array().expect("servers");
    assert_eq!(servers.len(), 1, "{imported}");
    let imported_server = &servers[0];
    assert_eq!(imported_server["server_id"], "local-echo", "{imported}");
    assert_eq!(imported_server["enabled"], false, "{imported}");
    assert_eq!(
        imported_server["transport"]["env"],
        json!([{ "name": "TOKEN", "has_value": true }]),
        "{imported}"
    );
    assert!(!imported.to_string().contains("giu-kin"), "{imported}");

    let bad = client.error("mcp.import", json!({ "config_json": "{}" }));
    assert_eq!(bad["code"], "invalid_params", "{bad}");

    let removed = client.reply("mcp.remove", json!({ "server_id": "echo-test" }));
    assert!(removed.get("error").is_none(), "{removed}");
    let gone = client.event_where("extension", "mcp.removed", |data| {
        data["server_id"] == "echo-test"
    });
    assert_eq!(gone["server_id"], "echo-test", "{gone}");
    let missing = client.error("mcp.remove", json!({ "server_id": "echo-test" }));
    assert_eq!(missing["code"], "not_found", "{missing}");
    let after = client.call("mcp.list", json!({}));
    assert!(
        after["items"]
            .as_array()
            .expect("servers")
            .iter()
            .all(|item| item["server_id"] != "echo-test"),
        "{after}"
    );
    client.close();
}

#[test]
fn profile_and_workspace_hooks_are_listed_approved_and_switched() {
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_owned(), 1)]);
    let mut settings =
        serde_json::to_value(windagent_runtime_host::base::settings::default_settings())
            .expect("default settings");
    settings["hooks"] = json!({
        "profile_hooks": [{
            "event": "PreToolUse",
            "type": "command",
            "command": "echo profile-hook",
        }],
    });
    std::fs::write(
        profile.root().join("config").join("settings.json"),
        serde_json::to_vec_pretty(&settings).expect("encode"),
    )
    .expect("write settings");
    let workspace_settings = json!({
        "hooks": {
            "PreToolUse": [{
                "matcher": "*",
                "hooks": [{ "type": "command", "command": "echo workspace-hook" }],
            }],
        },
    });
    let workspace = WorkspaceFixture::new(&[
        ("README.md", "demo\n"),
        (".claude/settings.json", &workspace_settings.to_string()),
    ]);
    let workspace_id = open_workspace(&profile, &workspace);
    let (mut client, _) = Client::open(&profile);

    let listed = client.call("hook.list", json!({ "workspace_id": workspace_id }));
    assert_eq!(listed["warnings"], json!([]), "{listed}");
    let items = listed["items"].as_array().expect("hooks");
    assert_eq!(items.len(), 2, "{listed}");
    let workspace_hook = items
        .iter()
        .find(|item| item["source"] == "workspace")
        .expect("workspace hook");
    let profile_hook = items
        .iter()
        .find(|item| item["source"] == "profile")
        .expect("profile hook");
    assert_eq!(workspace_hook["event"], "PreToolUse", "{listed}");
    assert_eq!(workspace_hook["approved"], false, "{listed}");
    assert_eq!(workspace_hook["enabled"], true, "{listed}");
    assert_eq!(workspace_hook["on_failure"], "ignore", "{listed}");
    assert_eq!(profile_hook["approved"], true, "{listed}");
    assert_eq!(profile_hook["command"], "echo profile-hook", "{listed}");
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "extension", "since": listed["watermark"] }] }),
    );

    let wrong = client.error(
        "hook.approve",
        json!({
            "workspace_id": workspace_id,
            "hook_id": workspace_hook["hook_id"],
            "approved_hash": "sai-hash",
        }),
    );
    assert_eq!(wrong["code"], "conflict", "{wrong}");

    let approved = client.call(
        "hook.approve",
        json!({
            "workspace_id": workspace_id,
            "hook_id": workspace_hook["hook_id"],
            "approved_hash": workspace_hook["hash"],
        }),
    );
    assert_eq!(approved["hook_id"], workspace_hook["hook_id"], "{approved}");
    assert_eq!(approved["approved"], true, "{approved}");
    assert_eq!(
        approved["approved_hash"], workspace_hook["hash"],
        "{approved}"
    );
    let approval_event = client.event_where("extension", "hook.updated", |data| {
        data["hook"]["hook_id"] == workspace_hook["hook_id"] && data["hook"]["approved"] == true
    });
    assert_eq!(
        approval_event["workspace_id"], workspace_id,
        "{approval_event}"
    );

    let off = client.call(
        "hook.enabled.set",
        json!({
            "workspace_id": workspace_id,
            "hook_id": workspace_hook["hook_id"],
            "enabled": false,
        }),
    );
    assert_eq!(off["enabled"], false, "{off}");
    assert_eq!(off["approved"], true, "{off}");
    let off_event = client.event_where("extension", "hook.updated", |data| {
        data["hook"]["hook_id"] == workspace_hook["hook_id"] && data["hook"]["enabled"] == false
    });
    assert_eq!(off_event["workspace_id"], workspace_id, "{off_event}");

    let profile_off = client.call(
        "hook.enabled.set",
        json!({
            "hook_id": profile_hook["hook_id"],
            "enabled": false,
        }),
    );
    assert_eq!(profile_off["enabled"], false, "{profile_off}");
    let profile_event = client.event_where("extension", "hook.updated", |data| {
        data["hook"]["hook_id"] == profile_hook["hook_id"] && data["hook"]["enabled"] == false
    });
    assert!(
        profile_event["workspace_id"].is_null(),
        "profile hook events carry no workspace: {profile_event}"
    );

    let after = client.call("hook.list", json!({ "workspace_id": workspace_id }));
    let items = after["items"].as_array().expect("hooks");
    assert!(
        items
            .iter()
            .find(|item| item["source"] == "workspace")
            .is_some_and(|item| item["enabled"] == false && item["approved"] == true),
        "{after}"
    );
    client.close();
}

#[test]
fn agents_are_listed_and_an_unknown_external_agent_is_refused() {
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_owned(), 1)]);
    let (mut client, _) = Client::open_with_env(
        &profile,
        &[(
            "WINDAGENT_ACP_REGISTRY_URL",
            "http://127.0.0.1:1/registry.json".to_string(),
        )],
    );
    let agents = client.call("agent.list", json!({}));
    assert!(agents["items"].is_array(), "{agents}");
    assert!(agents["watermark"].is_object(), "{agents}");

    let external = client.call("agent.external.list", json!({}));
    let items = external["items"].as_array().expect("agents");
    let opencode = items
        .iter()
        .find(|item| item["agent_id"] == "opencode")
        .unwrap_or_else(|| panic!("opencode preset missing: {external}"));
    assert_eq!(opencode["source"], "preset", "{external}");
    assert_eq!(opencode["enabled"], true, "{external}");
    assert_eq!(opencode["probed"], false, "{external}");
    assert!(opencode["command"].is_string(), "{external}");

    let missing = client.error(
        "agent.external.probe",
        json!({ "agent_id": "khong-co-agent-nay" }),
    );
    assert_eq!(missing["code"], "not_found", "{missing}");
    client.close();
}

#[test]
fn skill_install_reports_bad_address_and_unreachable_source_in_plain_words() {
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_owned(), 1)]);
    let (mut client, _) = Client::open(&profile);

    let bad = client.error(
        "skill.install.start",
        json!({ "source_url": "http://example.com/skill.git" }),
    );
    assert_eq!(bad["code"], "invalid_params", "{bad}");
    assert_eq!(bad["details"]["field"], "source_url", "{bad}");
    assert!(
        bad["message"]
            .as_str()
            .is_some_and(|text| text.contains("https://") && text.contains("Git")),
        "the message must say which address form is needed: {bad}"
    );
    assert!(
        !bad["message"]
            .as_str()
            .unwrap_or_default()
            .contains("bản ghim"),
        "{bad}"
    );

    let started = client.call(
        "skill.install.start",
        json!({ "source_url": "https://127.0.0.1:1/skill.git" }),
    );
    let job_id = started["job_id"].clone();
    assert!(job_id.is_string(), "{started}");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let job = loop {
        let job = client.call("job.get", json!({ "job_id": job_id }));
        let state = job["state"].as_str().unwrap_or_default();
        if state != "running" && state != "queued" {
            break job;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "job still running: {job}"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    assert_eq!(job["state"], "failed", "{job}");
    assert_eq!(job["error"]["code"], "download_failed", "{job}");
    assert_eq!(
        job["error"]["message"], "Không tải được skill từ địa chỉ này.",
        "{job}"
    );
    client.close();
}

#[test]
fn a_hook_removed_from_disk_is_published_on_the_next_read() {
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_owned(), 1)]);
    let workspace_settings = json!({
        "hooks": {
            "PreToolUse": [{
                "matcher": "*",
                "hooks": [{ "type": "command", "command": "echo workspace-hook" }],
            }],
        },
    });
    let workspace = WorkspaceFixture::new(&[
        ("README.md", "demo\n"),
        (".claude/settings.json", &workspace_settings.to_string()),
    ]);
    let workspace_id = open_workspace(&profile, &workspace);
    let (mut client, _) = Client::open(&profile);
    let listed = client.call("hook.list", json!({ "workspace_id": workspace_id }));
    let hook_id = listed["items"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["source"] == "workspace"))
        .and_then(|hook| hook["hook_id"].as_str())
        .expect("workspace hook")
        .to_string();
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "extension", "since": listed["watermark"] }] }),
    );

    std::fs::write(
        workspace.path().join(".claude").join("settings.json"),
        r#"{"hooks":{}}"#,
    )
    .expect("remove hook from disk");
    let after = client.call("hook.list", json!({ "workspace_id": workspace_id }));
    assert!(
        after["items"]
            .as_array()
            .is_none_or(|items| items.iter().all(|item| item["hook_id"] != hook_id.as_str())),
        "{after}"
    );
    let removed = client.event_where("extension", "hook.removed", |data| {
        data["hook_id"] == hook_id.as_str()
    });
    assert_eq!(removed["workspace_id"], workspace_id, "{removed}");
    client.close();
}

fn write_fake_agent(dir: &std::path::Path, version: &str) {
    #[cfg(windows)]
    std::fs::write(
        dir.join("codex.cmd"),
        format!("@echo off\r\necho codex {version}\r\n"),
    )
    .expect("fake codex.cmd");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("codex");
        std::fs::write(&path, format!("#!/bin/sh\necho codex {version}\n")).expect("fake codex");
        let mut permissions = std::fs::metadata(&path).expect("meta").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions).expect("chmod codex");
    }
}

#[test]
fn agent_changes_are_published_on_the_next_read() {
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_owned(), 1)]);
    let bin = tempfile::tempdir().expect("bin dir");
    write_fake_agent(bin.path(), "1.0.0");
    let path = bin.path().to_string_lossy().into_owned();
    let (mut client, _) = Client::open_with_env(&profile, &[("PATH", path)]);
    let first = client.call("agent.list", json!({}));
    let codex = first["items"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["name"] == "codex"))
        .expect("codex in first list");
    assert_eq!(codex["version"], "1.0.0", "{first}");
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "extension", "since": first["watermark"] }] }),
    );

    write_fake_agent(bin.path(), "2.0.0");
    let second = client.call("agent.list", json!({}));
    let updated = second["items"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["name"] == "codex"))
        .expect("codex in second list");
    assert_eq!(updated["version"], "2.0.0", "{second}");
    let event = client.event_where("extension", "agent.updated", |data| {
        data["name"] == "codex" && data["version"] == "2.0.0"
    });
    assert_eq!(event["enabled"], true, "{event}");
    client.close();
}

#[test]
fn acp_offline_registry_preset_agy_and_probe_behavior() {
    let profile = ProfileFixture::new();
    let local_only = profile.root().to_string_lossy().into_owned();
    let (mut client, _) = Client::open_with_env(
        &profile,
        &[
            (
                "WINDAGENT_ACP_REGISTRY_URL",
                "http://127.0.0.1:9/registry.json".to_string(),
            ),
            ("APPDATA", local_only),
        ],
    );

    let agents_res = client.call("agent.external.list", json!({}));
    let agents = agents_res["items"].as_array().expect("agents array");
    let by_id = |id: &str| {
        agents
            .iter()
            .find(|agent| agent["agent_id"] == id)
            .unwrap_or_else(|| panic!("agent {id} missing from {agents_res}"))
    };
    let opencode = by_id("opencode").clone();
    assert_eq!(opencode["source"], "preset", "{opencode}");
    assert_eq!(opencode["enabled"], true, "{opencode}");
    assert_eq!(opencode["probed"], false, "{opencode}");
    let agy = by_id("agy").clone();
    assert_eq!(agy["source"], "preset", "{agy}");
    assert_eq!(agy["enabled"], false, "{agy}");
    assert_eq!(agy["probed"], false, "{agy}");

    // With no network and no cache, force_refresh reports download_failed.
    let registry = client.error("agent.registry.list", json!({ "force_refresh": true }));
    assert_eq!(registry["code"], "download_failed", "{registry}");

    // Probing agy runs a real initialize handshake; reachability is machine-dependent.
    let probe = client.call("agent.external.probe", json!({ "agent_id": "agy" }));
    assert_eq!(probe["agent"]["agent_id"], "agy", "{probe}");
    let reachable = probe["reachable"].as_bool().expect("reachable flag");
    if reachable {
        assert!(probe["protocol_version"].is_number(), "{probe}");
    } else {
        assert!(
            probe["error"].as_str().is_some_and(|e| !e.is_empty()),
            "{probe}"
        );
    }
    client.close();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_registry_fixture_is_exposed_in_registry_and_agent_list() {
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let profile = ProfileFixture::new();
    let bin = profile.root().join("bin");
    std::fs::create_dir(&bin).expect("create fixture PATH directory");
    std::fs::write(bin.join("fixture-local-acp.exe"), []).expect("local executable marker");
    std::fs::write(bin.join("npx.cmd"), "@echo off\r\n").expect("local runner marker");

    let platform = format!("windows-{}", std::env::consts::ARCH);
    let binary = |cmd: &str| {
        json!({"binary": {(&platform): {
            "archive": "https://example.invalid/fixture.zip",
            "sha256": "0072544b2a8bc9c8abbd866c7989bf41e70e8ff003b077acec8edbe63e7fe430",
            "cmd": cmd, "args": ["acp"]
        }}})
    };
    let fixture = json!({"version":"1.0.0", "extensions":[], "agents":[
        {"id":"fixture-local", "name":"Fixture Local", "distribution":binary("./fixture-local-acp.exe")},
        {"id":"antigravity-acp", "name":"Antigravity ACP", "distribution":binary("./agy_acp_server.exe")},
        {"id":"fixture-npx", "name":"Fixture Npx", "distribution":{"npx":{"package":"fixture-acp@1.2.3", "args":["--acp"]}}},
        {"id":"fixture-floating", "name":"Fixture Floating", "distribution":{"npx":{"package":"fixture-unpinned", "args":[]}}}
    ]})
    .to_string();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fixture HTTP server");
    let url = format!("http://{}/registry.json", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        tokio::time::timeout(Duration::from_secs(10), async move {
            let (stream, _) = listener.accept().await.expect("receive registry request");
            let mut stream = BufReader::new(stream);
            let mut line = String::new();
            stream.read_line(&mut line).await.expect("read request line");
            assert_eq!(line, "GET /registry.json HTTP/1.1\r\n");
            loop {
                line.clear();
                let count = stream.read_line(&mut line).await.expect("read request header");
                assert_ne!(count, 0, "truncated HTTP headers");
                if line == "\r\n" {
                    break;
                }
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{fixture}",
                fixture.len()
            );
            stream
                .get_mut()
                .write_all(response.as_bytes())
                .await
                .expect("send registry fixture");
        })
        .await
        .expect("serve registry fixture within timeout");
    });

    let (mut client, _) = Client::open_with_env(
        &profile,
        &[
            ("WINDAGENT_ACP_REGISTRY_URL", url),
            ("PATH", bin.to_string_lossy().into_owned()),
            ("APPDATA", profile.root().to_string_lossy().into_owned()),
        ],
    );
    let registry = client.call("agent.registry.list", json!({ "force_refresh": true }));
    server.await.expect("fixture server finished");
    let agents = registry["items"]
        .as_array()
        .unwrap_or_else(|| panic!("{registry}"));
    assert_eq!(registry["stale"], false, "{registry}");
    assert!(registry["fetched_at_ms"].is_number(), "{registry}");
    assert_eq!(agents.len(), 4, "{registry}");
    assert_eq!(agents[0]["agent_id"], "fixture-local");
    assert_eq!(agents[0]["command"], "./fixture-local-acp.exe");
    assert!(
        agents[0]["description"]
            .as_str()
            .unwrap()
            .starts_with("available")
    );
    assert_eq!(agents[1]["agent_id"], "antigravity-acp");
    assert_eq!(agents[1]["install_method"], "binary");
    let reason = agents[1]["description"].as_str().unwrap();
    assert!(reason.starts_with("needs_install"), "{reason}");
    assert!(reason.contains("https://example.invalid/fixture.zip") && reason.contains("SHA-256"));
    assert_eq!(agents[2]["command"], "npx");
    assert_eq!(agents[2]["args"], json!(["fixture-acp@1.2.3", "--acp"]));
    assert!(
        agents[3]["description"]
            .as_str()
            .unwrap()
            .contains("chưa ghim phiên bản chính xác")
    );

    // The single HTTP response has been consumed. The list uses the saved cache.
    let list = client.call("agent.external.list", json!({}));
    let listed = list["items"].as_array().unwrap_or_else(|| panic!("{list}"));
    for (id, available, reason) in [
        ("fixture-local", true, "available"),
        ("antigravity-acp", false, "needs_install"),
        ("fixture-npx", true, "available"),
        ("fixture-floating", false, "chưa ghim phiên bản chính xác"),
    ] {
        let agent = listed
            .iter()
            .find(|agent| agent["agent_id"] == id)
            .unwrap_or_else(|| panic!("{id}: {list}"));
        assert_eq!(agent["source"], "registry");
        assert_eq!(agent["enabled"], available, "{agent}");
        assert_eq!(agent["probed"], false, "{agent}");
        assert!(agent["name"].as_str().unwrap().contains(reason), "{agent}");
    }
    client.close();
}
