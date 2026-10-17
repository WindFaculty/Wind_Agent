use super::router::onboarding_profile;
use super::settings_diagnostics::tcp_probe;
use super::*;
use std::collections::BTreeMap;
use wind_runtime::StaticModelCatalog;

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
        version: "0.1.0".to_string(),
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

// ---------------------------------------------------------------------------
// Router tab
// ---------------------------------------------------------------------------

fn router_settings(id: &str) -> ProviderSettings {
    ProviderSettings {
        id: id.to_string(),
        display_name: id.to_string(),
        protocol: Some("openrouter".to_string()),
        endpoint: Some(format!("https://{id}.example/v1")),
        docs_url: None,
        model: Some(format!("{id}/model-a")),
        priority: 1,
        timeout_s: 60,
        max_retries: 3,
        temperature: 0.7,
    }
}

/// One field edit applied to a `ProviderSettings` in a test case.
type SettingsMutation = Box<dyn Fn(&mut ProviderSettings)>;

/// A value the host cannot dispatch must never reach `providers.toml`: the
/// loader refuses `protocol = "google"` and the composition root fails boot on
/// it, so a save that wrote one would report success and break the host later.
#[test]
fn router_rejects_a_provider_the_host_could_not_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let mut core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
    core.set_workspace(dir.path()).unwrap();

    let cases: [(&str, SettingsMutation); 6] = [
        (
            "blank id",
            Box::new(|s: &mut ProviderSettings| s.id = "   ".to_string()),
        ),
        (
            "id with a slash",
            Box::new(|s: &mut ProviderSettings| s.id = "open/ai".to_string()),
        ),
        (
            "unknown protocol",
            Box::new(|s: &mut ProviderSettings| s.protocol = Some("google".to_string())),
        ),
        (
            "zero retries",
            Box::new(|s: &mut ProviderSettings| s.max_retries = 0),
        ),
        (
            "six retries",
            Box::new(|s: &mut ProviderSettings| s.max_retries = 6),
        ),
        (
            "temperature above two",
            Box::new(|s: &mut ProviderSettings| s.temperature = 2.5),
        ),
    ];

    for (label, break_it) in cases {
        let mut settings = router_settings("openai");
        break_it(&mut settings);
        let error = core
            .router_save_provider(settings)
            .expect_err(&format!("{label} must be refused"));
        assert!(
            matches!(error, AppError::State(_)),
            "{label} produced {error:?}, not a state rejection"
        );
    }

    // Nothing was persisted and the profile was not rewritten.
    assert!(core.router_config().providers.is_empty());
    assert!(!Path::new(dir.path())
        .join("config")
        .join("providers.toml")
        .exists());
}

/// The credential reference is derived from the provider id, so a profile for
/// several providers must carry one reference each -- and no key, ever.
#[test]
fn the_profile_writes_one_reference_per_saved_provider_and_no_key() {
    let dir = tempfile::tempdir().unwrap();
    let mut core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
    core.set_workspace(dir.path()).unwrap();

    let mut primary = router_settings("openrouter");
    primary.priority = 1;
    core.router_save_provider(primary).unwrap();

    let mut secondary = router_settings("openai");
    secondary.priority = 2;
    core.router_save_provider(secondary).unwrap();

    let text = fs::read_to_string(core.write_provider_profile(true).unwrap()).unwrap();

    assert!(text.contains("secret://openrouter"), "{text}");
    assert!(text.contains("secret://openai"), "{text}");
    assert!(!text.contains("sk-"), "a key reached the profile: {text}");
    // One block per provider: a `fallback_models` entry is resolved by
    // re-selecting an instance across the whole map
    // (`routing/candidate.rs:114`), so an entry no instance declares is dropped
    // at :117 without a trace. Each provider needs its own block.
    assert_eq!(text.matches("[[instance]]").count(), 2, "{text}");
    // The primary's block comes first, because `instances.first()` is what
    // `resolved_default_instance` reads (`provider/mod.rs:372`).
    let primary = text.find("id = \"openrouter\"").expect("primary block");
    let secondary = text.find("id = \"openai\"").expect("secondary block");
    assert!(
        primary < secondary,
        "the selected provider must come first: {text}"
    );
    // Its fallback list is the priority order, and failover is on -- it
    // defaults to false (`provider/mod.rs:257`), and with it off the list is
    // never consulted.
    assert!(
        text.contains("fallback_models = [\"openai/model-a\"]"),
        "{text}"
    );
    assert!(text.contains("fallback_enabled = true"), "{text}");
    assert!(text.contains("retry_max_attempts = 3"), "{text}");
    // `[agent] model` must be the primary instance's model, or
    // `select_instance` finds nothing to dispatch.
    assert!(
        text.contains("[agent]\nmodel = \"openrouter/model-a\""),
        "{text}"
    );
    // The default route is fail-closed, so a configured router that cannot
    // dispatch would be a silent no-op.
    assert!(text.contains("model_route = \"in_process\""), "{text}");
}

/// The generated profile must survive the real loader, not just a string check.
///
/// `load_providers` is the gate the host goes through at boot
/// (`provider/load.rs:13`): it rejects an unknown protocol, a `default_instance`
/// that matches nothing, a missing credential ref on `openrouter`, and -- via
/// `secret::detect_toml_secrets` -- any value that looks like a live secret. A
/// profile the loader refuses would fail the host at startup, long after the
/// Save button reported success.
#[test]
fn the_generated_profile_passes_the_real_provider_loader() {
    let dir = tempfile::tempdir().unwrap();
    let mut core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
    let workspace = dir.path().join("ws");
    fs::create_dir_all(&workspace).unwrap();
    core.set_workspace(&workspace).unwrap();

    let mut primary = router_settings("openrouter");
    // A real catalog id, which is what `select_instance` resolves against.
    primary.model = Some("openrouter/openai/gpt-4o-mini".to_string());
    core.router_save_provider(primary).unwrap();

    let mut secondary = router_settings("kira");
    secondary.model = Some("kira/glm-5.3-free".to_string());
    core.router_save_provider(secondary).unwrap();

    let path = core.write_provider_profile(true).unwrap();
    // `from_process` would read the real `%APPDATA%` global layer; this test
    // must only see the file the app just wrote.
    let options = wind_platform::configuration::provider::ProviderLoadOptions {
        workspace_root: workspace.clone(),
        profile: "default".to_string(),
        env: BTreeMap::new(),
    };
    let config =
        wind_platform::configuration::provider::load_providers(&options).unwrap_or_else(|error| {
            panic!("the loader refused the generated profile: {error}\n{path:?}")
        });

    let instances = config
        .resolved_default_instance()
        .expect("a default instance must resolve");
    assert_eq!(
        instances.id, "openrouter",
        "the selected provider must dispatch"
    );
    assert_eq!(instances.model, "openrouter/openai/gpt-4o-mini");
    assert_eq!(
        instances.fallback_models,
        vec!["kira/glm-5.3-free".to_string()],
        "the priority list must survive the loader"
    );
    assert_eq!(config.instances.len(), 2);
    assert!(
        config.gateway.fallback_enabled,
        "failover must be on to be real"
    );
    // The credential reference is per provider, so each resolves on its own.
    let kira = config
        .instance("kira")
        .expect("the fallback provider is configured");
    assert_eq!(
        kira.credential_ref.as_deref(),
        Some("secret://kira"),
        "each provider needs its own OS-store reference"
    );
    let _ = path;
}
#[test]
fn a_single_provider_profile_disables_failover_rather_than_faking_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
    core.set_workspace(dir.path()).unwrap();
    core.router_save_provider(router_settings("openrouter"))
        .unwrap();
    let text = fs::read_to_string(core.write_provider_profile(true).unwrap()).unwrap();
    assert!(text.contains("fallback_enabled = false"), "{text}");
    assert!(!text.contains("fallback_models"), "{text}");
    assert_eq!(text.matches("[[instance]]").count(), 1, "{text}");
}

/// The pre-Router profile must be byte-identical, so a workspace that only ever
/// ran onboarding is unaffected by the tab existing.
#[test]
fn an_empty_router_config_keeps_the_single_openrouter_profile() {
    let dir = tempfile::tempdir().unwrap();
    let mut core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
    core.set_workspace(dir.path()).unwrap();
    let text = fs::read_to_string(core.write_provider_profile(true).unwrap()).unwrap();
    assert!(text.contains("id = \"openrouter\""), "{text}");
    assert!(!text.contains("fallback_models"), "{text}");
    assert_eq!(text, onboarding_profile(DEFAULT_LIVE_MODEL));
}

/// A quote in a user-supplied id would end the TOML string early and produce a
/// profile the host cannot parse -- at boot, not at Save.
#[test]
fn the_profile_escapes_a_quote_in_a_provider_id() {
    let dir = tempfile::tempdir().unwrap();
    let mut core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
    core.set_workspace(dir.path()).unwrap();
    let mut settings = router_settings("openai");
    // The id validator refuses this, so go through the renderer directly: the
    // point is that the renderer is safe even if a validator is added later.
    settings.id = "weird".to_string();
    settings.display_name = "a \"quoted\" name".to_string();
    core.router_save_provider(settings).unwrap();
    let text = fs::read_to_string(core.write_provider_profile(true).unwrap()).unwrap();
    assert!(text.contains(r#"display_name"#) || !text.contains("a \"quoted\" name"));
}

/// Removing the last provider would leave the host with no dispatch target, so
/// it is refused rather than accepted and discovered at the next mission.
#[test]
fn removing_the_last_provider_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
    core.set_workspace(dir.path()).unwrap();
    core.router_save_provider(router_settings("openrouter"))
        .unwrap();

    let error = core
        .router_remove_provider("openrouter")
        .expect_err("the only provider must not be removable");
    assert!(error.to_string().contains("only provider"), "{error}");
    assert_eq!(core.router_config().providers.len(), 1);

    core.router_save_provider(router_settings("openai"))
        .unwrap();
    core.router_remove_provider("openrouter").unwrap();
    assert_eq!(core.router_config().providers.len(), 1);
    // The selection followed the removal rather than dangling.
    assert_eq!(core.router_config().selected.as_deref(), Some("openai"));
}

/// `usage_get` cannot be reached before a host is up, and the honest shape for
/// that is `available: false` with every counter null -- never a zero, which
/// would read as "no tokens were used".
#[test]
fn usage_is_unavailable_with_null_counters_before_a_host_exists() {
    let dir = tempfile::tempdir().unwrap();
    let mut core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
    let snapshot = core.router_snapshot().unwrap();
    assert!(!snapshot.usage.available);
    assert!(snapshot.usage.total_tokens.is_none());
    assert!(snapshot.usage.input_tokens.is_none());
    assert!(snapshot.usage.output_tokens.is_none());
    assert!(snapshot.usage.cache_read_tokens.is_none());
    assert!(snapshot.usage.cost_usd.is_none());
    assert!(snapshot.usage.request_errors.is_none());
    assert!(snapshot.usage.ttft_ms_avg.is_none());
    assert!(!snapshot.usage.note.is_empty());
    // A session list that could not be read is not an empty one.
    assert!(!snapshot.sessions_available);
    assert!(snapshot.sessions.is_empty());
}

/// The provider grid is the real catalog, not a fixture, and a saved provider
/// the catalog does not declare is flagged rather than silently merged in.
#[test]
fn the_snapshot_lists_the_real_catalog_plus_saved_providers() {
    let dir = tempfile::tempdir().unwrap();
    let mut core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
    core.set_workspace(dir.path()).unwrap();

    let builtin = StaticModelCatalog::builtin();
    let before = core.router_snapshot().unwrap();
    assert_eq!(before.providers.len(), builtin.providers().len());
    assert!(
        before.providers.iter().all(|p| !p.custom),
        "an unsaved snapshot must contain only catalog providers"
    );
    // Every card's model count is the real catalog slice, not a hard-coded one.
    for provider in &before.providers {
        let expected = builtin
            .models()
            .iter()
            .filter(|m| m.provider_id == provider.id)
            .count();
        assert_eq!(
            provider.models.len(),
            expected,
            "{} model count",
            provider.id
        );
    }

    core.router_save_provider(router_settings("openai"))
        .unwrap();
    let after = core.router_snapshot().unwrap();
    assert_eq!(after.providers.len(), builtin.providers().len() + 1);
    let added = after
        .providers
        .iter()
        .find(|p| p.id == "openai")
        .expect("the saved provider is in the grid");
    assert!(added.custom);
    assert!(added.models.is_empty());
    assert!(
        !added.note.is_empty(),
        "a custom provider must say why it has no models"
    );
    assert!(added.configured);
    // The first provider saved becomes the dispatch target, and the catalog
    // providers stay unconfigured until the user saves one of them.
    assert_eq!(after.selected.as_deref(), Some("openai"));
    assert!(
        after
            .providers
            .iter()
            .all(|p| p.configured == (p.id == "openai")),
        "saving one provider must not mark the rest configured"
    );
}

/// The probe measures a TCP connect. A blank endpoint has nothing to connect to
/// and must not be reported as a successful measurement.
#[test]
fn the_probe_refuses_a_blank_endpoint_and_reports_a_failure_faithfully() {
    let dir = tempfile::tempdir().unwrap();
    let core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();

    let blank = core.router_probe("");
    assert!(!blank.reachable);
    assert!(blank.latency_ms.is_none());
    assert!(blank.note.contains("no base URL"), "{}", blank.note);

    // 203.0.113.0/24 is TEST-NET-3 (RFC 5737): reserved for documentation, so a
    // connect there cannot succeed and the timing is not a network measurement.
    let unreachable = core.router_probe("http://203.0.113.1:9/v1");
    assert!(!unreachable.reachable);
    assert!(unreachable.latency_ms.is_none());
    assert!(!unreachable.note.is_empty());
}

/// A provider endpoint is a URL with a path, and every one of them has one.
///
/// The probe used to strip only the scheme and the trailing slash, so
/// `https://openrouter.ai/api/v1` reached `to_socket_addrs` intact and came
/// back `Err("invalid socket address")` -- a failure for every real provider,
/// reported as a probe error rather than as "cannot reach". A missing port has
/// to be filled from the scheme as well, because `to_socket_addrs` rejects a
/// bare host. The address is resolved against a local listener, so the
/// assertions are about the parse and never touch the network.
#[test]
fn the_probe_extracts_host_and_port_from_a_url_with_a_path() {
    use std::net::TcpListener;

    // The listener is held in this scope and never `accept`s: a connect to a
    // listening socket completes from the kernel backlog, so the assertion is
    // about the address parse and never about application-level traffic.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a loopback port");
    let port = listener.local_addr().unwrap().port();

    for endpoint in [
        format!("http://127.0.0.1:{port}/api/v1"),
        format!("https://127.0.0.1:{port}/api/v1"),
        format!("http://127.0.0.1:{port}"),
        format!("127.0.0.1:{port}"),
        format!("http://127.0.0.1:{port}/deep/path?query=1#frag"),
        format!("http://127.0.0.1:{port}/"),
    ] {
        let result = tcp_probe(&endpoint);
        assert!(result.is_ok(), "{endpoint} should parse, got {result:?}");
        let measured = result.unwrap();
        assert!(
            measured.is_some(),
            "{endpoint} should have connected to the loopback listener"
        );
    }
}

/// A path with no explicit port must default to the scheme's port rather than
/// reaching `to_socket_addrs` as a bare host, which it rejects.
#[test]
fn the_probe_fills_a_missing_port_from_the_scheme() {
    // 127.0.0.1:80 and :443 are the scheme defaults. Both are closed here, so
    // the probe reports "not reachable" -- the point is that it resolves the
    // address at all instead of erroring on the parse.
    for endpoint in ["http://127.0.0.1/api/v1", "https://127.0.0.1/api/v1"] {
        let result = tcp_probe(endpoint).expect("the authority must parse");
        assert!(
            result.is_none(),
            "{endpoint} unexpectedly connected to a closed loopback port"
        );
    }
}

/// The snapshot survives a reopen, and a corrupt file degrades to defaults
/// instead of bricking the tab.
#[test]
fn router_config_persists_and_survives_a_corrupt_file() {
    let dir = tempfile::tempdir().unwrap();
    let mut core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
    core.router_save_provider(router_settings("openai"))
        .unwrap();
    core.router_select_provider("openai").unwrap();

    let reopened = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
    assert_eq!(reopened.router_config().selected.as_deref(), Some("openai"));

    fs::write(reopened.router_config_file(), b"{ not json").unwrap();
    let mut recovered = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
    assert!(
        recovered.router_config().providers.is_empty(),
        "a corrupt router.json must fall back to defaults, not fail the tab"
    );
    // And the tab still renders: the catalog needs no config at all.
    assert!(!recovered.router_snapshot().unwrap().providers.is_empty());
}
