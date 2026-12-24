use std::sync::{Arc, Mutex};

use serde_json::json;
use tempfile::tempdir;
use windagent_audit::{AuditKind, AuditLog, AuditRecord};
use windagent_disk::ProfileRoot;

const JAN_2026: i64 = 1_768_435_200_000;

#[tokio::test]
async fn audit_records_are_redacted_written_monthly_and_never_truncated() {
    let dir = tempdir().unwrap();
    let profile = ProfileRoot::new(dir.path());

    let log = AuditLog::open(profile.clone()).unwrap();
    log.append(AuditRecord::at(
        AuditKind::Command,
        json!({
            "command": "curl -H 'Authorization: Bearer supersecret123' https://example.test",
            "cwd": "C:/repo",
            "exit_code": 0,
            "duration_ms": 12
        }),
        JAN_2026,
    ))
    .unwrap();
    log.append(AuditRecord::at(
        AuditKind::Credential,
        json!({"provider_id": "openai", "key": "sk-live-abcdef0123456789"}),
        JAN_2026 + 1,
    ))
    .unwrap();
    log.close().await.unwrap();

    let path = profile.audit_path(2026, 1);
    let content = std::fs::read_to_string(&path).unwrap();
    assert!(!content.contains("supersecret123"), "bearer token leaked");
    assert!(!content.contains("abcdef0123456789"), "api key leaked");
    assert!(content.contains("[REDACTED]"));
    assert_eq!(content.lines().count(), 2);

    let log = AuditLog::open(profile.clone()).unwrap();
    log.append(AuditRecord::at(
        AuditKind::Permission,
        json!({"request_id": "r1", "decision": "allow_once"}),
        JAN_2026 + 2,
    ))
    .unwrap();
    log.close().await.unwrap();

    let content = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        content.lines().count(),
        3,
        "append-only: previous lines stay"
    );
    let lines = content.lines().collect::<Vec<_>>();
    for line in &lines {
        let value: serde_json::Value = serde_json::from_str(line).unwrap();
        assert_eq!(value["v"], 1);
    }
    assert!(lines[0].contains("\"kind\":\"command\""));
    assert!(lines[2].contains("\"kind\":\"permission\""));
}

#[tokio::test]
async fn audit_kinds_use_the_documented_snake_case_names() {
    let dir = tempdir().unwrap();
    let profile = ProfileRoot::new(dir.path());
    let log = AuditLog::open(profile.clone()).unwrap();
    for kind in [
        AuditKind::Changeset,
        AuditKind::Command,
        AuditKind::WebFetch,
        AuditKind::WebSearch,
        AuditKind::Permission,
        AuditKind::ExternalAgent,
        AuditKind::Credential,
        AuditKind::Checkpoint,
        AuditKind::Process,
        AuditKind::Hook,
        AuditKind::Memory,
    ] {
        log.append(AuditRecord::at(kind, json!({}), 0)).unwrap();
    }
    log.close().await.unwrap();

    let content = std::fs::read_to_string(profile.audit_path(1970, 1)).unwrap();
    let kinds = content
        .lines()
        .map(|line| {
            let value: serde_json::Value = serde_json::from_str(line).unwrap();
            value["kind"].as_str().unwrap().to_string()
        })
        .collect::<Vec<_>>();
    assert_eq!(
        kinds,
        [
            "changeset",
            "command",
            "web_fetch",
            "web_search",
            "permission",
            "external_agent",
            "credential",
            "checkpoint",
            "process",
            "hook",
            "memory"
        ]
    );
}

#[tokio::test]
async fn sinks_observe_redacted_records_before_they_are_written() {
    let dir = tempdir().unwrap();
    let profile = ProfileRoot::new(dir.path());
    let log = AuditLog::open(profile).unwrap();
    let seen: Arc<Mutex<Vec<AuditRecord>>> = Arc::default();
    let target = Arc::clone(&seen);
    log.add_sink(Arc::new(move |record| {
        target.lock().unwrap().push(record);
    }));
    log.append(AuditRecord::new(
        AuditKind::Command,
        json!({
            "command": "echo sk-proj-1234567890abcdef",
            "session_id": "ses_1",
            "exit_code": 0,
        }),
    ))
    .unwrap();
    log.close().await.unwrap();

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].kind, AuditKind::Command);
    assert_eq!(seen[0].data["session_id"], "ses_1");
    assert!(
        !seen[0].data["command"]
            .as_str()
            .unwrap()
            .contains("sk-proj-1234567890abcdef")
    );
}
