//! Skill manager behavior without a host: URL policy, staged Git installs,
//! authored skills, rollback and locking.

use std::fs;
use std::sync::{Arc, Barrier};
use std::time::Duration;

use windagent_disk::ProfileRoot;
use windagent_extension::SkillManager;
use windagent_skill::{SKILL_FILE_NAME, parse_skill_markdown, render_skill_markdown};
use windagent_testkit::git::run as run_git;
use windagent_types::ErrorCode;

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
fn concurrent_upsert_same_skill_both_succeed_and_leave_one_valid_body() {
    let dir = tempfile::tempdir().expect("temp profile");
    let manager = Arc::new(SkillManager::new(ProfileRoot::new(dir.path())));
    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for marker in ["ALPHA-BODY", "BETA-BODY"] {
        let manager = Arc::clone(&manager);
        let barrier = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            manager.upsert_authored(
                "race-skill",
                "Race test skill",
                &format!("# {marker}\ncontent"),
            )
        }));
    }
    for handle in handles {
        handle
            .join()
            .expect("upsert thread")
            .expect("concurrent upsert must succeed");
    }
    let raw = fs::read_to_string(
        dir.path()
            .join("skills")
            .join("authored")
            .join("race-skill")
            .join(SKILL_FILE_NAME),
    )
    .expect("read SKILL.md");
    let parsed = parse_skill_markdown(&raw, Some("race-skill")).expect("valid SKILL.md");
    assert!(
        parsed.body.contains("ALPHA-BODY") ^ parsed.body.contains("BETA-BODY"),
        "exactly one whole body must survive: {}",
        parsed.body
    );
}

#[test]
fn restore_content_with_rolls_back_file_when_cas_rejects() {
    let dir = tempfile::tempdir().expect("temp profile");
    let manager = SkillManager::new(ProfileRoot::new(dir.path()));
    manager
        .upsert_authored("rollback-skill", "Desc", "old body")
        .unwrap();
    let path = dir
        .path()
        .join("skills")
        .join("authored")
        .join("rollback-skill")
        .join(SKILL_FILE_NAME);
    let before = fs::read_to_string(&path).expect("read original");

    let outcome = manager
        .restore_content_with(
            "rollback-skill",
            "new body",
            || Ok(false),
            |restored| *restored,
        )
        .unwrap();
    assert!(!outcome);
    assert_eq!(
        fs::read_to_string(&path).expect("read restored"),
        before,
        "a rejected CAS must put the previous content back"
    );

    // With no previous file, a rejected CAS removes the file it created.
    let outcome = manager
        .restore_content_with("brand-new", "body", || Ok(false), |restored| *restored)
        .unwrap();
    assert!(!outcome);
    let new_path = dir
        .path()
        .join("skills")
        .join("authored")
        .join("brand-new")
        .join(SKILL_FILE_NAME);
    assert!(!new_path.exists());
}

#[test]
fn restore_holds_skill_store_mutex_across_cas_and_file_write() {
    let dir = tempfile::tempdir().expect("temp profile");
    let manager = Arc::new(SkillManager::new(ProfileRoot::new(dir.path())));
    manager
        .upsert_authored("lock-skill", "Desc", "old body")
        .unwrap();
    let path = dir
        .path()
        .join("skills")
        .join("authored")
        .join("lock-skill")
        .join(SKILL_FILE_NAME);
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let restorer = Arc::clone(&manager);
    let restore = std::thread::spawn(move || {
        restorer.restore_content_with(
            "lock-skill",
            "restored body",
            || {
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                Ok(false)
            },
            |restored| *restored,
        )
    });
    entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("restore entered CAS");
    assert!(
        fs::read_to_string(&path)
            .expect("read speculative write")
            .contains("restored body")
    );
    let (start_tx, start_rx) = std::sync::mpsc::channel::<()>();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let upserter = Arc::clone(&manager);
    let upsert = std::thread::spawn(move || {
        start_rx.recv().unwrap();
        let result = upserter.upsert_authored("lock-skill", "Desc", "upserted body");
        done_tx.send(result).unwrap();
    });
    start_tx.send(()).unwrap();
    assert!(
        done_rx.recv_timeout(Duration::from_millis(300)).is_err(),
        "upsert must wait while restore holds the skill-store mutex"
    );
    release_tx.send(()).unwrap();
    restore.join().unwrap().unwrap();
    upsert.join().unwrap();
    done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("upsert completes")
        .unwrap();
}
