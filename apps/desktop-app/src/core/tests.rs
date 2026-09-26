use super::*;

#[test]
fn settings_round_trip_and_validation() {
    let dir = tempfile::tempdir().unwrap();
    let mut core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
    assert!(core.set_workspace(dir.path()).is_ok());
    assert!(core.set_budget(0.0).is_err());
    assert!(core.set_budget(12.5).is_ok());
    assert!(core.set_model("  ").is_err());
    assert!(core.set_model("nex-agi/nex-n2.5-mini:free").is_ok());
    assert!(core.set_privacy_mode(PrivacyMode::LocalOnly).is_ok());
    assert!(core.set_recording_profile("720p30").is_ok());
    let reopened = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
    assert_eq!(reopened.settings().budget_usd, 12.5);
    assert_eq!(reopened.settings().model, "nex-agi/nex-n2.5-mini:free");
    assert_eq!(reopened.settings().privacy_mode, PrivacyMode::LocalOnly);
    assert_eq!(reopened.settings().recording_profile, "720p30");
}

#[test]
fn unknown_recording_profile_is_rejected_without_writing() {
    let dir = tempfile::tempdir().unwrap();
    let mut core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
    core.set_recording_profile("720p30").unwrap();
    for rejected in [
        "",
        " 720p30",
        "720p30 ",
        "1080p",
        "4k120",
        "1080p60; drop table",
    ] {
        let error = core.set_recording_profile(rejected).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("recording profile must be one of"),
            "{rejected:?} was not rejected: {error}"
        );
        assert_eq!(core.settings().recording_profile, "720p30");
    }
    let reopened = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
    assert_eq!(reopened.settings().recording_profile, "720p30");
    for choice in [
        RecordingProfileChoice::P1080p60,
        RecordingProfileChoice::Desktop1600p60,
        RecordingProfileChoice::Efficient720p30,
    ] {
        core.set_recording_profile(choice.as_str()).unwrap();
        assert_eq!(core.settings().recording_profile, choice.as_str());
    }
}

#[test]
fn settings_snapshot_carries_the_saved_privacy_mode() {
    let dir = tempfile::tempdir().unwrap();
    let mut core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
    core.set_privacy_mode(PrivacyMode::ProviderAllowed).unwrap();
    let value = serde_json::to_value(core.settings_snapshot().unwrap()).unwrap();
    assert_eq!(value["privacy_mode"], "provider_allowed");
    let reopened = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
    let mut reopened = reopened;
    assert_eq!(
        serde_json::to_value(reopened.settings_snapshot().unwrap()).unwrap()["privacy_mode"],
        "provider_allowed"
    );
}

#[test]
fn host_status_reports_the_health_contract_and_no_data_when_offline() {
    let dir = tempfile::tempdir().unwrap();
    let mut core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
    let health = HealthView {
        status: "DEGRADED".to_string(),
        pid: 4242,
        host_generation: 7,
        protocol_version: 1,
        schema_version: 3,
        task_count: 2,
        emergency_stopped: false,
        degraded: true,
        degraded_reason: Some("terminal commit failed".to_string()),
        recovery: serde_json::Value::Null,
    };
    let status = core.status_from_health(health.clone());
    assert_eq!(status.protocol_version, Some(1));
    assert!(status.degraded);
    assert_eq!(
        status.degraded_reason.as_deref(),
        Some("terminal commit failed")
    );

    let healthy = HealthView {
        degraded: false,
        degraded_reason: None,
        ..health
    };
    let status = core.status_from_health(healthy);
    assert!(!status.degraded);
    assert!(status.degraded_reason.is_none());

    let value = serde_json::to_value(core.host_status()).unwrap();
    for field in ["protocol_version", "degraded", "degraded_reason"] {
        assert!(value.get(field).is_some(), "host status is missing {field}");
    }
    let offline = core.host_status();
    assert!(!offline.reachable);
    assert_eq!(offline.protocol_version, None);
    assert!(!offline.degraded);
    assert!(offline.degraded_reason.is_none());
}

#[test]
fn stop_host_forgets_the_router_it_spawned() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("config")).unwrap();
    fs::write(dir.path().join("config").join("router.json"), "{}").unwrap();
    let mut core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
    core.set_workspace(dir.path()).unwrap();
    core.stub_router_endpoint("http://127.0.0.1:8099");
    let running = core.router_status();
    assert!(running.configured);
    assert_eq!(running.endpoint.as_deref(), Some("http://127.0.0.1:8099"));

    assert!(!core.stop_host().unwrap());
    let stopped = core.router_status();
    assert!(stopped.configured);
    assert!(
        stopped.endpoint.is_none(),
        "stop_host left a router endpoint behind"
    );
    assert!(stopped.pid.is_none());

    assert!(!core.stop_host().unwrap());
}

#[test]
fn resync_causes_are_distinguishable_in_json_and_in_the_note() {
    let labels: Vec<String> = [
        ResyncCause::HostGenerationChanged,
        ResyncCause::RunNotOpen,
        ResyncCause::SnapshotRejected,
    ]
    .into_iter()
    .map(|cause| {
        serde_json::to_value(cause)
            .unwrap()
            .as_str()
            .unwrap()
            .to_string()
    })
    .collect();
    assert_eq!(
        labels,
        [
            "host_generation_changed",
            "run_not_open",
            "snapshot_rejected"
        ]
    );
    assert_eq!(
        ResyncCause::RunNotOpen.note(),
        "run was not open; it was opened from a fresh snapshot"
    );
    assert_ne!(
        ResyncCause::HostGenerationChanged.note(),
        ResyncCause::SnapshotRejected.note()
    );
}

#[test]
fn onboarding_states_distinguish_empty_offline_error_ready() {
    let dir = tempfile::tempdir().unwrap();
    let mut core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
    let snapshot = core.onboarding().unwrap();
    assert_eq!(snapshot.state, "EMPTY");
    assert!(!snapshot.ready);
    core.set_workspace(dir.path()).unwrap();
    let snapshot = core.onboarding().unwrap();
    assert_eq!(snapshot.state, "OFFLINE");
}

#[test]
fn redaction_replaces_key_like_tokens() {
    let (text, count) = redact("key=sk-or-v1-abcdef0123456789 done");
    assert!(text.contains(wind_platform::observability::REDACTED));
    assert!(!text.contains("sk-or-v1-abcdef0123456789"));
    assert_eq!(count, 1);
}

#[test]
fn provider_profile_writes_a_reference_never_a_key() {
    let dir = tempfile::tempdir().unwrap();
    let mut core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
    core.set_workspace(dir.path()).unwrap();
    let path = core.write_provider_profile(true).unwrap();
    let text = fs::read_to_string(path).unwrap();
    assert!(text.contains("secret://openrouter"));
    assert!(!text.contains("sk-"));
    assert!(text.contains("nex-agi/nex-n2.5-mini:free"));
}

#[test]
fn mission_prompt_includes_constraints_and_acceptance_criteria() {
    let draft = MissionDraft::new("Fix the login bug")
        .with_constraint("Keep the public API stable")
        .with_constraint("Do not add dependencies")
        .with_acceptance_criterion("Existing tests pass")
        .with_acceptance_criterion("The regression is covered");
    assert_eq!(
        mission_prompt(&draft),
        "Fix the login bug\n\nConstraints (must follow):\n- Keep the public API stable\n- Do not add dependencies\n\nAcceptance criteria:\n- Existing tests pass\n- The regression is covered"
    );
}

#[test]
fn mission_prompt_preserves_legacy_goal_when_optional_fields_are_empty() {
    let draft = MissionDraft::new("  Fix the login bug  ");
    assert_eq!(mission_prompt(&draft), "Fix the login bug");
}

#[test]
fn corrupt_settings_are_preserved_not_fatal() {
    let dir = tempfile::tempdir().unwrap();
    let core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
    fs::write(&core.settings_path, "{not json").unwrap();
    let reopened = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
    assert!(reopened.settings().workspace_root.is_none());
}

#[test]
fn integration_status_reads_the_host_shape_and_refuses_anything_else() {
    let view = onboarding::integrations_view(&serde_json::json!({
        "host_generation": 7,
        "capabilities": [{
            "integration_id": "blender",
            "capability": "film",
            "state": "READY",
            "detail": "plugin handshake and tool description accepted",
            "tools": ["blender.render"],
            "application_version": "0.3.1",
        }],
    }));
    assert!(view.available);
    assert_eq!(view.healthy_count(), 1);
    assert_eq!(view.operations_for("film"), vec!["blender.render"]);
    let entry = &view.integrations[0];
    assert_eq!(entry.version, "0.3.1");
    assert_eq!(entry.health, IntegrationHealth::Healthy);
    assert!(entry.degraded_reason.is_none());
    assert!(entry.permissions.is_empty());

    for payload in [
        serde_json::json!({}),
        serde_json::json!({"capabilities": "none"}),
        serde_json::json!({"capabilities": [{"capability": "film", "state": "READY"}]}),
        serde_json::json!({"capabilities": [
            {"integration_id": "a", "capability": "b", "state": "STARTING"}
        ]}),
    ] {
        let view = onboarding::integrations_view(&payload);
        assert!(
            !view.available,
            "{payload} must not read as a capability list"
        );
        assert!(view.integrations.is_empty());
        assert!(!view.note.is_empty());
    }
}

#[test]
fn unavailable_integration_status_carries_the_reason_not_a_healthy_list() {
    let dir = tempfile::tempdir().unwrap();
    let mut core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
    let view = core.integration_status();
    assert!(!view.available);
    assert!(view.integrations.is_empty());
    assert!(!view.note.is_empty());
}

/// The approval queue is the only place the UI tells a user "nothing needs your
/// approval". A payload this build cannot read must therefore come back as
/// `available: false`, never as a shorter or empty queue.
#[test]
fn grants_read_the_host_shape_and_refuse_anything_else() {
    let view = onboarding::grants_view(&serde_json::json!({
        "tool_policy": "read-only=allow mutation=deny external=ask",
        "pending_approvals": [
            {"approval_id": "apr_1", "operation_id": "op_1", "state": "pending"},
            {"approval_id": "apr_2", "operation_id": "op_2", "state": "pending"},
        ],
    }));
    assert!(view.available);
    assert_eq!(
        view.tool_policy,
        "read-only=allow mutation=deny external=ask"
    );
    assert_eq!(view.pending.len(), 2);
    assert_eq!(view.pending[0].approval_id, "apr_1");
    assert_eq!(view.pending[0].operation_id, "op_1");
    assert_eq!(view.pending[1].state, "pending");

    for payload in [
        serde_json::json!({}),
        serde_json::json!({"pending_approvals": []}),
        serde_json::json!({"tool_policy": "p"}),
        serde_json::json!({"tool_policy": "p", "pending_approvals": "none"}),
        serde_json::json!({"tool_policy": "p", "pending_approvals": [
            {"approval_id": "apr_1", "state": "pending"}
        ]}),
        serde_json::json!({"tool_policy": "p", "pending_approvals": [
            {"approval_id": "apr_1", "operation_id": "op_1", "state": "pending"},
            {"operation_id": "op_2", "state": "pending"}
        ]}),
    ] {
        let view = onboarding::grants_view(&payload);
        assert!(
            !view.available,
            "{payload} must not read as an approval queue"
        );
        assert!(view.pending.is_empty());
        assert!(view.tool_policy.is_empty());
        assert!(!view.note.is_empty());
    }
}

#[test]
fn unavailable_grants_carry_the_reason_not_an_empty_queue() {
    let dir = tempfile::tempdir().unwrap();
    let mut core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
    let view = core.grants();
    assert!(!view.available);
    assert!(view.pending.is_empty());
    assert!(!view.note.is_empty());
}
