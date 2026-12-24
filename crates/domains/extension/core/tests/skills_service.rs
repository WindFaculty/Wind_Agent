//! Skill operations through the domain service and a fake host.

mod common;

use std::fs;
use std::path::Path;

use common::FakeHost;
use serde_json::json;
use windagent_disk::ProfileRoot;
use windagent_extension::ExtensionAudit;
use windagent_extension::skills::render_skill_markdown;
use windagent_extension_api::{SkillSource, SkillStateEntry};
use windagent_types::{EmployeeId, ErrorCode, WorkspaceId};

fn write_skill(base: &Path, folder: &str, name: &str, description: &str, body: &str) {
    let dir = base.join(folder);
    fs::create_dir_all(&dir).expect("skill dir");
    fs::write(
        dir.join("SKILL.md"),
        render_skill_markdown(name, description, body),
    )
    .expect("write SKILL.md");
}

fn setup() -> (
    tempfile::TempDir,
    std::sync::Arc<FakeHost>,
    std::sync::Arc<windagent_extension::Extension>,
    std::path::PathBuf,
) {
    let dir = tempfile::tempdir().expect("temp dir");
    let profile_root = ProfileRoot::new(dir.path().join("profile"));
    fs::create_dir_all(profile_root.root()).expect("profile root");
    let workspace_root = dir.path().join("repo");
    fs::create_dir_all(&workspace_root).expect("workspace root");
    let host = FakeHost::new(profile_root);
    let extension = host.open();
    (dir, host, extension, workspace_root)
}

fn write_workspace_skill(workspace: &Path, source_rel: &str, name: &str, body: &str) {
    write_skill(
        &workspace.join(source_rel),
        name,
        name,
        "Workspace skill",
        body,
    );
}

#[tokio::test]
async fn list_reports_invalid_skills_audits_and_workspace_changes() {
    let (_dir, host, extension, workspace) = setup();
    let ws = host.add_workspace("ws-1", workspace.clone());
    write_workspace_skill(&workspace, ".agents/skills", "ws-skill", "# Body\n");
    let bad = workspace.join(".claude/skills/bad/SKILL.md");
    fs::create_dir_all(bad.parent().unwrap()).expect("bad dir");
    fs::write(&bad, "---\nname: wrong\ndescription: Nope\n---\n").expect("bad file");

    let listed = extension.list_skills(&ws).await;
    let ws_skill = listed
        .iter()
        .find(|skill| skill.name == "ws-skill")
        .expect("workspace skill");
    assert_eq!(ws_skill.source, SkillSource::WorkspaceAgents);
    assert!(ws_skill.enabled);
    assert!(!ws_skill.shadowed);
    let invalid = listed
        .iter()
        .find(|skill| skill.name == "bad")
        .expect("invalid entry");
    assert_eq!(invalid.source, SkillSource::WorkspaceClaude);
    assert!(!invalid.enabled);
    assert!(invalid.description.starts_with("[invalid]"));
    assert!(
        host.audits
            .lock()
            .unwrap()
            .iter()
            .any(|(kind, data)| *kind == ExtensionAudit::Skill
                && data["action"] == "invalid"
                && data["name"] == "bad")
    );
    assert!(host.changed_calls.lock().unwrap().is_empty());

    write_workspace_skill(&workspace, ".agents/skills", "ws-skill", "# Changed body\n");
    extension.list_skills(&ws).await;
    assert_eq!(
        host.changed_calls.lock().unwrap().as_slice(),
        &[Some(vec![ws])]
    );
}

#[tokio::test]
async fn upsert_versions_and_restore_keep_cas_and_audit() {
    let (_dir, host, extension, _workspace) = setup();
    extension
        .upsert_skill("my-skill", "First description", "# One\n")
        .await
        .expect("upsert one");
    assert_eq!(
        host.invalidations.load(std::sync::atomic::Ordering::SeqCst),
        2
    );
    assert!(
        host.audits
            .lock()
            .unwrap()
            .iter()
            .any(|(kind, data)| *kind == ExtensionAudit::Skill
                && data == &json!({ "action": "upsert", "name": "my-skill" }))
    );
    let v1 = extension
        .skill_versions("my-skill")
        .expect("versions")
        .first()
        .expect("v1")
        .clone();
    assert_eq!(v1.note, "upsert");

    extension
        .upsert_skill("my-skill", "Second description", "# Two\n")
        .await
        .expect("upsert two");
    let versions = extension.skill_versions("my-skill").expect("versions");
    assert_eq!(versions.len(), 2);
    let v2 = versions[0].clone();
    assert_eq!(
        extension.skill_head("my-skill").expect("head").as_deref(),
        Some(v2.version.as_str())
    );

    let restored = extension
        .restore_skill("my-skill", &v1.version, &v2.version)
        .await
        .expect("restore");
    assert_eq!(restored.version, v1.version);
    let content = fs::read_to_string(
        host.profile_root
            .skills_authored_dir()
            .join("my-skill")
            .join("SKILL.md"),
    )
    .expect("read restored");
    assert!(content.contains("# One"));
    assert_eq!(
        extension.skill_head("my-skill").expect("head").as_deref(),
        Some(v1.version.as_str())
    );
    assert!(
        host.audits
            .lock()
            .unwrap()
            .iter()
            .any(|(kind, data)| *kind == ExtensionAudit::Skill
                && data["action"] == "restore"
                && data["version"] == v1.version)
    );

    let stale = extension
        .restore_skill("my-skill", &v1.version, &v2.version)
        .await
        .expect_err("stale head must fail");
    assert_eq!(stale.code, ErrorCode::InvalidParams);
    assert!(
        stale
            .message
            .as_deref()
            .is_some_and(|message| message.contains("không khớp expected_head_version"))
    );
    assert_eq!(
        extension.skill_versions("  ").expect_err("blank name"),
        ErrorCode::InvalidParams
    );
}

#[tokio::test]
async fn set_enabled_updates_settings_and_notifies_scope() {
    let (_dir, host, extension, workspace) = setup();
    let ws = host.add_workspace("ws-1", workspace.clone());
    write_workspace_skill(&workspace, ".agents/skills", "ws-skill", "# Body\n");

    extension
        .set_skill_enabled(
            " ws-skill ",
            SkillSource::WorkspaceAgents,
            Some(ws.clone()),
            false,
        )
        .await
        .expect("disable workspace skill");
    assert_eq!(
        host.skills_settings().unwrap().states,
        vec![SkillStateEntry {
            name: "ws-skill".to_string(),
            source: SkillSource::WorkspaceAgents,
            workspace_id: Some(ws.clone()),
            enabled: false,
        }]
    );
    assert_eq!(
        host.changed_calls.lock().unwrap().last(),
        Some(&Some(vec![ws.clone()]))
    );
    assert!(host.invalidations.load(std::sync::atomic::Ordering::SeqCst) > 0);

    assert_eq!(
        extension
            .set_skill_enabled(
                "missing",
                SkillSource::WorkspaceAgents,
                Some(ws.clone()),
                true
            )
            .await,
        Err(ErrorCode::NotFound)
    );
    assert_eq!(
        extension
            .set_skill_enabled("ws-skill", SkillSource::WorkspaceClaude, None, true)
            .await,
        Err(ErrorCode::InvalidParams)
    );
    assert_eq!(
        extension
            .set_skill_enabled(
                "ws-skill",
                SkillSource::WorkspaceClaude,
                Some(ws.clone()),
                true
            )
            .await,
        Err(ErrorCode::NotFound)
    );
    let bad = workspace.join(".claude/skills/bad/SKILL.md");
    fs::create_dir_all(bad.parent().unwrap()).expect("bad dir");
    fs::write(&bad, "---\nname: wrong\ndescription: Nope\n---\n").expect("bad file");
    assert_eq!(
        extension
            .set_skill_enabled("bad", SkillSource::WorkspaceClaude, Some(ws), true)
            .await,
        Err(ErrorCode::InvalidParams)
    );
    assert_eq!(
        extension
            .set_skill_enabled(" ", SkillSource::Profile, None, true)
            .await,
        Err(ErrorCode::InvalidParams)
    );

    extension
        .upsert_skill("authored-skill", "Authored", "# Body\n")
        .await
        .expect("upsert");
    extension
        .set_skill_enabled("authored-skill", SkillSource::Profile, None, true)
        .await
        .expect("profile toggle");
    assert_eq!(host.changed_calls.lock().unwrap().last(), Some(&None));
    assert!(
        host.skills_settings()
            .unwrap()
            .states
            .iter()
            .any(|entry| entry.name == "authored-skill"
                && entry.source == SkillSource::Profile
                && entry.workspace_id.is_none()
                && entry.enabled)
    );
}

#[tokio::test]
async fn remove_refuses_workspace_skills_and_updates_profile_settings() {
    let (_dir, host, extension, workspace) = setup();
    let ws = host.add_workspace("ws-1", workspace.clone());
    write_workspace_skill(&workspace, ".agents/skills", "ws-skill", "# Body\n");
    assert_eq!(
        extension.remove_skill("ws-skill").await,
        Err(ErrorCode::InvalidParams)
    );
    assert!(workspace.join(".agents/skills/ws-skill/SKILL.md").is_file());
    assert_eq!(
        extension.remove_skill("repo-orientation").await,
        Err(ErrorCode::InvalidParams),
        "bundled-only skill is refused"
    );
    assert_eq!(
        extension.remove_skill("not-there").await,
        Err(ErrorCode::NotFound)
    );

    extension
        .upsert_skill("authored-skill", "Authored", "# Body\n")
        .await
        .expect("upsert");
    extension
        .set_skill_enabled("authored-skill", SkillSource::Profile, Some(ws), true)
        .await
        .expect("enable profile skill for workspace");
    assert_eq!(
        host.skills_settings().unwrap().states[0].workspace_id,
        Some(WorkspaceId::from("ws-1"))
    );
    extension
        .remove_skill("authored-skill")
        .await
        .expect("remove");
    assert!(
        !host
            .profile_root
            .skills_authored_dir()
            .join("authored-skill")
            .exists()
    );
    assert!(host.skills_settings().unwrap().states.is_empty());
    assert!(
        host.audits
            .lock()
            .unwrap()
            .iter()
            .any(|(kind, data)| *kind == ExtensionAudit::Skill
                && data == &json!({ "action": "remove", "name": "authored-skill" }))
    );
}

#[tokio::test]
async fn set_binding_checks_employee_version_and_eval_gate() {
    let (_dir, host, extension, _workspace) = setup();
    extension
        .upsert_skill("bind-skill", "Bind target", "# Body\n")
        .await
        .expect("upsert");
    let version = extension.skill_versions("bind-skill").unwrap()[0]
        .version
        .clone();
    let employee = EmployeeId::from("emp-1");

    let missing_employee = extension
        .set_skill_binding(&employee, "bind-skill", &version, "")
        .expect_err("missing employee");
    assert_eq!(missing_employee.code, ErrorCode::NotFound);
    host.add_employee("emp-1");

    let bad_skill = extension
        .set_skill_binding(&employee, "Bad Name", &version, "")
        .expect_err("bad skill name");
    assert_eq!(bad_skill.code, ErrorCode::InvalidParams);
    let missing_version = extension
        .set_skill_binding(&employee, "bind-skill", "not-a-version", "")
        .expect_err("missing version");
    assert_eq!(missing_version.code, ErrorCode::NotFound);

    let gated = extension
        .set_skill_binding(&employee, "bind-skill", &version, "  ")
        .expect_err("gate must require override");
    assert_eq!(gated.code, ErrorCode::InvalidParams);
    assert!(
        gated
            .message
            .as_deref()
            .is_some_and(|message| message.contains("chưa có eval run đạt"))
    );

    let overridden = extension
        .set_skill_binding(&employee, "bind-skill", &version, " owner override ")
        .expect("override binding");
    assert_eq!(overridden.override_reason, " owner override ");
    assert!(
        host.audits
            .lock()
            .unwrap()
            .iter()
            .any(|(kind, data)| *kind == ExtensionAudit::Skill
                && data["action"] == "set_binding"
                && data["employee_id"] == "emp-1")
    );

    host.add_passing_eval("emp-1", &version);
    let passed = extension
        .set_skill_binding(&employee, "bind-skill", &version, "ignored once passed")
        .expect("passing gate binding");
    assert_eq!(passed.override_reason, "");
}
