use std::fs;
use std::time::Duration;

use windagent_extension_api::{HookKind, HookOnFailure, HookSource};
use windagent_text::sha256_hex;
use windagent_types::WorkspaceId;

use super::*;
use tempfile::tempdir;

fn sample_hook() -> NormalizedHook {
    NormalizedHook {
        source: HookSource::Workspace,
        event: HookEvent::PreToolUse,
        matcher: Some("Edit|Write".to_string()),
        kind: HookKind::Command,
        command: "scripts/check.sh".to_string(),
        command_windows: Some("pwsh -File scripts/check.ps1".to_string()),
        timeout_secs: Some(60),
        on_failure: Some(HookOnFailure::Block),
    }
}

#[test]
fn hook_id_canonicalisation_ignores_field_order_and_each_listed_field_changes_id() {
    // Different JSON key orders and whitespace in .claude/settings.json yield identical hook_id.
    let ws1 = tempdir().unwrap();
    let ws2 = tempdir().unwrap();
    fs::create_dir_all(ws1.path().join(".claude")).unwrap();
    fs::create_dir_all(ws2.path().join(".claude")).unwrap();
    fs::write(
        ws1.path().join(".claude/settings.json"),
        r#"{
          "hooks": {
            "PreToolUse": [{
              "matcher": "Edit|Write",
              "hooks": [{
                "onFailure": "block",
                "timeout": 60,
                "commandWindows": "pwsh -File scripts/check.ps1",
                "command": "scripts/check.sh",
                "type": "command"
              }]
            }]
          }
        }"#,
    )
    .unwrap();
    fs::write(
        ws2.path().join(".claude/settings.json"),
        r#"{"hooks":{"PreToolUse":[{"hooks":[{"type":"command","command":"scripts/check.sh","commandWindows":"pwsh -File scripts/check.ps1","timeout":60,"onFailure":"block"}],"matcher":"Edit|Write"}]}}"#,
    )
    .unwrap();

    let h1 = &load_workspace_hooks(ws1.path()).hooks[0];
    let h2 = &load_workspace_hooks(ws2.path()).hooks[0];
    assert_eq!(h1.hook_id(), h2.hook_id());
    assert_eq!(h1.hook_id().len(), 64);
    assert!(
        h1.hook_id()
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    );

    // Canonical JSON has keys sorted and absent fields omitted.
    let minimal = NormalizedHook {
        source: HookSource::Workspace,
        event: HookEvent::Stop,
        matcher: None,
        kind: HookKind::Command,
        command: "echo done".to_string(),
        command_windows: None,
        timeout_secs: None,
        on_failure: None,
    };
    assert_eq!(
        minimal.canonical_json(),
        r#"{"command":"echo done","event":"Stop","source":"workspace","type":"command"}"#
    );

    // Changing every listed field changes hook_id.
    let base = sample_hook();
    let base_id = base.hook_id();

    let mut diff_source = base.clone();
    diff_source.source = HookSource::Profile;
    assert_ne!(diff_source.hook_id(), base_id, "source must change hook_id");

    let mut diff_event = base.clone();
    diff_event.event = HookEvent::PostToolUse;
    assert_ne!(diff_event.hook_id(), base_id, "event must change hook_id");

    let mut diff_matcher = base.clone();
    diff_matcher.matcher = Some("Edit".to_string());
    assert_ne!(
        diff_matcher.hook_id(),
        base_id,
        "matcher must change hook_id"
    );

    let mut absent_matcher = base.clone();
    absent_matcher.matcher = None;
    assert_ne!(
        absent_matcher.hook_id(),
        base_id,
        "omitting matcher must change hook_id"
    );

    let mut diff_cmd = base.clone();
    diff_cmd.command = "scripts/other.sh".to_string();
    assert_ne!(diff_cmd.hook_id(), base_id, "command must change hook_id");

    let mut diff_cmd_win = base.clone();
    diff_cmd_win.command_windows = Some("pwsh -File scripts/other.ps1".to_string());
    assert_ne!(
        diff_cmd_win.hook_id(),
        base_id,
        "commandWindows must change hook_id"
    );

    let mut absent_cmd_win = base.clone();
    absent_cmd_win.command_windows = None;
    assert_ne!(
        absent_cmd_win.hook_id(),
        base_id,
        "omitting commandWindows must change hook_id"
    );

    let mut diff_timeout = base.clone();
    diff_timeout.timeout_secs = Some(30);
    assert_ne!(
        diff_timeout.hook_id(),
        base_id,
        "timeout must change hook_id"
    );

    let mut diff_on_failure = base.clone();
    diff_on_failure.on_failure = Some(HookOnFailure::Ignore);
    assert_ne!(
        diff_on_failure.hook_id(),
        base_id,
        "onFailure must change hook_id"
    );

    // Verify `type` is in canonical JSON and changing it changes the SHA-256.
    assert!(base.canonical_json().contains(r#""type":"command""#));
    let mutated_type_json = base
        .canonical_json()
        .replace(r#""type":"command""#, r#""type":"other""#);
    assert_ne!(sha256_hex(mutated_type_json.as_bytes()), base_id);
}

#[test]
fn script_analysis_hashes_in_workspace_scripts_and_warns_on_unresolved_or_outside() {
    let outer = tempdir().unwrap();
    let ws = outer.path().join("repo");
    fs::create_dir_all(ws.join("scripts")).unwrap();
    fs::create_dir_all(ws.join("tools")).unwrap();
    fs::write(ws.join("scripts/check.ps1"), "exit 0\n").unwrap();
    fs::write(ws.join("tools/x.py"), "print('{}')\n").unwrap();
    fs::write(ws.join("a.js"), "console.log('{}')\n").unwrap();
    fs::write(ws.join("a.sh"), "echo '{}'\n").unwrap();
    fs::write(ws.join("x.cmd"), "@echo off\n").unwrap();
    fs::write(outer.path().join("outside.ps1"), "exit 0\n").unwrap();

    for (cmd, expected_path) in [
        ("pwsh -File scripts/check.ps1", "scripts/check.ps1"),
        ("python tools/x.py", "tools/x.py"),
        ("node a.js", "a.js"),
        ("bash a.sh", "a.sh"),
        ("./x.cmd", "x.cmd"),
    ] {
        let analysis = analyze_command_scripts(cmd, &ws);
        assert_eq!(analysis.scripts.len(), 1, "cmd={cmd} -> {analysis:?}");
        assert_eq!(analysis.scripts[0].path, expected_path);
        assert!(analysis.warnings.is_empty(), "cmd={cmd} -> {analysis:?}");
    }

    // One-byte edit changes approval hash.
    let hook_id = sample_hook().hook_id();
    let before = analyze_command_scripts("pwsh -File scripts/check.ps1", &ws);
    let hash_before = compute_approval_hash(&hook_id, &before.scripts);
    fs::write(ws.join("scripts/check.ps1"), "exit 1\n").unwrap();
    let after = analyze_command_scripts("pwsh -File scripts/check.ps1", &ws);
    let hash_after = compute_approval_hash(&hook_id, &after.scripts);
    assert_ne!(hash_before, hash_after);

    // Unresolved and outside-workspace scripts emit warnings and are not hashed.
    let missing = analyze_command_scripts("pwsh -File scripts/missing.ps1", &ws);
    assert!(missing.scripts.is_empty());
    assert_eq!(missing.warnings.len(), 1);

    let outside = analyze_command_scripts("pwsh -File ../outside.ps1", &ws);
    assert!(outside.scripts.is_empty());
    assert_eq!(outside.warnings.len(), 1);

    // Plain cmd /c without script paths produces no spurious warnings.
    let plain = analyze_command_scripts("cmd /c echo ok", &ws);
    assert!(plain.scripts.is_empty());
    assert!(plain.warnings.is_empty());
}

#[test]
fn event_timeouts_match_des_g5_110_defaults_and_caps() {
    assert_eq!(
        HookEvent::SessionStart.timeout(None),
        Duration::from_secs(30)
    );
    assert_eq!(HookEvent::Stop.timeout(None), Duration::from_secs(30));
    assert_eq!(HookEvent::Stop.timeout(Some(999)), Duration::from_secs(600));
    assert_eq!(HookEvent::Stop.timeout(Some(0)), Duration::from_secs(1));

    assert_eq!(
        HookEvent::UserPromptSubmit.timeout(None),
        Duration::from_secs(60)
    );
    assert_eq!(HookEvent::PreToolUse.timeout(None), Duration::from_secs(60));
    assert_eq!(
        HookEvent::PostToolUse.timeout(None),
        Duration::from_secs(60)
    );
    assert_eq!(
        HookEvent::PreToolUse.timeout(Some(1200)),
        Duration::from_secs(600)
    );

    assert_eq!(HookEvent::SessionEnd.timeout(None), Duration::from_secs(1));
    assert_eq!(HookEvent::Interrupt.timeout(None), Duration::from_secs(1));
    assert_eq!(
        HookEvent::SessionEnd.timeout(Some(30)),
        Duration::from_secs(3)
    );
    assert_eq!(
        HookEvent::Interrupt.timeout(Some(10)),
        Duration::from_secs(3)
    );
}

#[test]
fn invalid_settings_and_unsupported_events_produce_warnings_without_breaking_valid_hooks() {
    let dir = tempdir().unwrap();
    fs::create_dir_all(dir.path().join(".claude")).unwrap();

    fs::write(dir.path().join(".claude/settings.json"), "{ not json").unwrap();
    let broken = load_workspace_hooks(dir.path());
    assert!(broken.hooks.is_empty());
    assert_eq!(broken.warnings.len(), 1);

    fs::write(
        dir.path().join(".claude/settings.json"),
        r#"{
          "hooks": {
            "PreCompact": [{"hooks": [{"type": "command", "command": "echo no"}]}],
            "PreToolUse": [
              {"matcher": "[invalid", "hooks": [{"type": "command", "command": "echo bad"}]},
              {"matcher": "read_file", "hooks": [{"type": "command", "command": "echo ok"}]}
            ]
          }
        }"#,
    )
    .unwrap();
    let partial = load_workspace_hooks(dir.path());
    assert_eq!(partial.hooks.len(), 1);
    assert_eq!(partial.hooks[0].command, "echo ok");
    assert_eq!(partial.warnings.len(), 2);
}

#[test]
fn oversized_script_marks_analysis_without_reading() {
    let dir = tempdir().unwrap();
    fs::create_dir_all(dir.path().join("scripts")).unwrap();
    fs::write(
        dir.path().join("scripts/big.cmd"),
        vec![b'a'; HOOK_SCRIPT_MAX_BYTES + 1],
    )
    .unwrap();

    let analysis = analyze_command_scripts("./scripts/big.cmd", dir.path());
    assert!(analysis.oversized);
    assert!(analysis.scripts.is_empty());
    assert!(
        analysis
            .warnings
            .iter()
            .any(|w| w.contains("lớn hơn 1 MiB")),
        "{analysis:?}"
    );

    // Exactly at the limit is still approved-hashable.
    fs::write(
        dir.path().join("scripts/big.cmd"),
        vec![b'a'; HOOK_SCRIPT_MAX_BYTES],
    )
    .unwrap();
    let at_limit = analyze_command_scripts("./scripts/big.cmd", dir.path());
    assert!(!at_limit.oversized);
    assert_eq!(at_limit.scripts.len(), 1);
    assert_eq!(at_limit.scripts[0].content.len(), HOOK_SCRIPT_MAX_BYTES);
}

#[test]
fn pathext_probe_hashes_extensionless_command_match() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("check.cmd"), "@echo off\r\n").unwrap();

    let analysis = analyze_command_scripts("check", dir.path());
    assert_eq!(analysis.scripts.len(), 1, "{analysis:?}");
    assert_eq!(analysis.scripts[0].path, "check.cmd");
    assert!(analysis.warnings.is_empty(), "{analysis:?}");

    let hook_id = sample_hook().hook_id();
    let before = compute_approval_hash(&hook_id, &analysis.scripts);
    fs::write(dir.path().join("check.cmd"), "@echo off\r\necho x\r\n").unwrap();
    let after_analysis = analyze_command_scripts("check", dir.path());
    let after = compute_approval_hash(&hook_id, &after_analysis.scripts);
    assert_ne!(before, after);
}

#[test]
fn approval_set_failure_leaves_previous_value() {
    let dir = tempdir().unwrap();
    let store = HookApprovalStore::open(dir.path().join("config/hook-approvals.json"));
    let ws = WorkspaceId::from("ws-1");
    store.set(&ws, "h1", "hash-old").unwrap();
    assert_eq!(store.get(&ws, "h1").as_deref(), Some("hash-old"));

    // Point the store at a path whose parent is a regular file, so the
    // persist step cannot create its directory.
    let blocker = dir.path().join("blocker");
    fs::write(&blocker, "x").unwrap();
    let mut store = store;
    store.path = blocker.join("hook-approvals.json");
    assert!(store.set(&ws, "h1", "hash-new").is_err());
    assert_eq!(store.get(&ws, "h1").as_deref(), Some("hash-old"));
}
