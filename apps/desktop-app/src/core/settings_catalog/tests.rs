use super::*;

fn open(dir: &tempfile::TempDir) -> AppCore {
    AppCore::open("stable", Some(dir.path().to_path_buf())).expect("open the app core")
}

fn descriptor<'a>(catalog: &'a SettingsCatalog, key: &str) -> &'a SettingDescriptor {
    catalog
        .sections
        .iter()
        .flat_map(|section| section.settings.iter())
        .find(|setting| setting.key == key)
        .unwrap_or_else(|| panic!("no descriptor for {key}"))
}

#[test]
fn catalog_has_every_section_and_marks_unconsumed_values() {
    let dir = tempfile::tempdir().unwrap();
    let mut core = open(&dir);
    let catalog = core.settings_catalog().unwrap();

    let ids: Vec<&str> = catalog
        .sections
        .iter()
        .map(|section| section.id.as_str())
        .collect();
    assert_eq!(ids, SettingsSectionId::ALL.map(|id| id.as_str()));

    let budget = descriptor(&catalog, "runtime.budgetCeilingUsd");
    assert!(
        budget.not_consumed_reason.is_some(),
        "a stored-but-unenforced USD ceiling must say so"
    );
    assert_eq!(
        budget.value,
        serde_json::json!(wind_desktop::DEFAULT_BUDGET_USD)
    );

    let privacy = descriptor(&catalog, "security.privacyMode");
    assert!(privacy.not_consumed_reason.is_some());
    assert_eq!(privacy.value, serde_json::json!("local_only"));

    let model = descriptor(&catalog, "runtime.model");
    assert!(model.requires_restart, "the host reads the model at boot");
    assert!(!model.hot_reload);
    assert!(model.not_consumed_reason.is_none());
    assert_eq!(model.source, SettingSource::AppJson);
    assert_eq!(model.value, serde_json::json!(DEFAULT_LIVE_MODEL));

    let host = descriptor(&catalog, "runtime.hostStatus");
    assert_eq!(host.source, SettingSource::RuntimeState);
    assert_eq!(host.value, serde_json::json!("OFFLINE"));
    assert!(host.hot_reload);

    // Projections that no runtime consumes must say so rather than render
    // as working switches.
    for key in ["general.language", "appearance.density", "updates.channel"] {
        assert!(
            descriptor(&catalog, key).not_consumed_reason.is_some(),
            "{key} is a projection and must carry notConsumedReason"
        );
    }
}

#[test]
fn writable_values_round_trip_through_the_settings_file() {
    let dir = tempfile::tempdir().unwrap();
    let mut core = open(&dir);

    let catalog = core
        .settings_apply("runtime.budgetCeilingUsd", &serde_json::json!(33.5))
        .unwrap();
    assert_eq!(
        descriptor(&catalog, "runtime.budgetCeilingUsd").value,
        serde_json::json!(33.5)
    );

    core.settings_apply(
        "security.privacyMode",
        &serde_json::json!("provider_allowed"),
    )
    .unwrap();
    core.settings_apply("recording.profile", &serde_json::json!("720p30"))
        .unwrap();

    let reopened = open(&dir);
    assert_eq!(reopened.settings().budget_usd, 33.5);
    assert_eq!(
        reopened.settings().privacy_mode,
        PrivacyMode::ProviderAllowed
    );
    assert_eq!(reopened.settings().recording_profile, "720p30");

    // The write is atomic: no temporary file is left behind.
    assert!(!reopened.settings_path.with_extension("json.tmp").exists());
}

#[test]
fn read_only_and_unknown_keys_are_refused_with_a_reason() {
    let dir = tempfile::tempdir().unwrap();
    let mut core = open(&dir);
    for key in ["runtime.hostStatus", "general.language", "nonsense.key"] {
        let error = core
            .settings_apply(key, &serde_json::json!("x"))
            .expect_err("read-only keys must be refused");
        assert!(error.to_string().contains(key), "{key}: {error}");
    }
    // A refused write changes nothing.
    assert_eq!(core.settings().privacy_mode, PrivacyMode::LocalOnly);
}

#[test]
fn reset_section_restores_that_section_only() {
    let dir = tempfile::tempdir().unwrap();
    let mut core = open(&dir);
    core.settings_apply("runtime.budgetCeilingUsd", &serde_json::json!(42.0))
        .unwrap();
    core.settings_apply(
        "security.privacyMode",
        &serde_json::json!("provider_allowed"),
    )
    .unwrap();
    core.settings_apply("recording.profile", &serde_json::json!("720p30"))
        .unwrap();

    let catalog = core.settings_reset("runtime").unwrap();
    assert_eq!(
        descriptor(&catalog, "runtime.budgetCeilingUsd").value,
        serde_json::json!(wind_desktop::DEFAULT_BUDGET_USD)
    );
    assert_eq!(
        descriptor(&catalog, "runtime.model").value,
        serde_json::json!(DEFAULT_LIVE_MODEL)
    );
    // Other sections keep their values.
    assert_eq!(
        descriptor(&catalog, "security.privacyMode").value,
        serde_json::json!("provider_allowed")
    );
    assert_eq!(
        descriptor(&catalog, "recording.profile").value,
        serde_json::json!("720p30")
    );

    let catalog = core.settings_reset("security").unwrap();
    assert_eq!(
        descriptor(&catalog, "security.privacyMode").value,
        serde_json::json!("local_only")
    );
    let catalog = core.settings_reset("recording").unwrap();
    assert_eq!(
        descriptor(&catalog, "recording.profile").value,
        serde_json::json!("1080p60")
    );

    let error = core.settings_reset("nowhere").unwrap_err();
    assert!(error.to_string().contains("nowhere"), "{error}");
}

#[test]
fn setting_the_model_writes_the_file_the_host_loads() {
    let dir = tempfile::tempdir().unwrap();
    let mut core = open(&dir);
    let workspace = dir.path().join("ws");
    fs::create_dir_all(&workspace).unwrap();
    core.settings_apply(
        "workspace.root",
        &serde_json::json!(workspace.display().to_string()),
    )
    .unwrap();

    let catalog = core
        .settings_apply(
            "runtime.model",
            &serde_json::json!("openrouter/openai/gpt-4o-mini"),
        )
        .unwrap();
    let model = descriptor(&catalog, "runtime.model");
    assert_eq!(
        model.value,
        serde_json::json!("openrouter/openai/gpt-4o-mini")
    );
    assert_eq!(
        model.source,
        SettingSource::HostConfig,
        "after the rewrite the host profile is the source of truth"
    );

    let profile = fs::read_to_string(workspace.join("config").join("providers.toml")).unwrap();
    assert!(
        profile.contains("[agent]\nmodel = \"openrouter/openai/gpt-4o-mini\""),
        "{profile}"
    );
}

#[test]
fn a_router_owned_model_is_refused_rather_than_silently_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let mut core = open(&dir);
    core.set_workspace(dir.path()).unwrap();
    core.router_save_provider(ProviderSettings {
        id: "openrouter".to_string(),
        display_name: "OpenRouter".to_string(),
        model: Some("openrouter/openai/gpt-4o-mini".to_string()),
        ..ProviderSettings::default()
    })
    .unwrap();

    let error = core
        .settings_apply("runtime.model", &serde_json::json!("some/other-model"))
        .expect_err("the Router profile owns the model");
    assert!(error.to_string().contains("Router tab"), "{error}");
    // The Router profile is untouched.
    let profile = fs::read_to_string(dir.path().join("config").join("providers.toml")).unwrap();
    assert!(
        profile.contains("openrouter/openai/gpt-4o-mini"),
        "{profile}"
    );
}

#[test]
fn storage_report_measures_real_roots_and_nulls_missing_ones() {
    let dir = tempfile::tempdir().unwrap();
    let mut core = open(&dir);
    let workspace = dir.path().join("ws");
    fs::create_dir_all(workspace.join(".wind").join("state")).unwrap();
    fs::write(
        workspace.join(".wind").join("state").join("wind.db"),
        vec![7u8; 4096],
    )
    .unwrap();
    fs::write(workspace.join(".wind").join("notes.txt"), b"hello").unwrap();
    core.settings_apply(
        "workspace.root",
        &serde_json::json!(workspace.display().to_string()),
    )
    .unwrap();

    let report = core.settings_storage_report();
    let root = |key: &str| {
        report
            .roots
            .iter()
            .find(|root| root.key == key)
            .unwrap_or_else(|| panic!("no root {key}"))
    };

    let runtime_data = root("runtime-data");
    assert_eq!(runtime_data.bytes, Some(4096 + 5));
    assert_eq!(runtime_data.files, Some(2));

    // A root that was never created is unknown, never zero.
    let assets = root("assets");
    assert_eq!(assets.bytes, None);
    assert_eq!(assets.files, None);
    if std::env::var("WIND_CAPTURE_DIR").is_err() {
        assert_eq!(root("recordings").bytes, None);
    }

    // The desktop app's own directory exists and measured.
    assert!(root("desktop-data").bytes.is_some());
    assert!(report.disk_total_bytes.is_some());
    assert!(report.disk_free_bytes.unwrap_or(0) <= report.disk_total_bytes.unwrap_or(0));
    assert!(report.measured_at > 0);
}

#[test]
fn updates_and_about_are_honest_when_nothing_can_be_known() {
    let dir = tempfile::tempdir().unwrap();
    let mut core = open(&dir);

    let updates = core.settings_updates();
    assert_eq!(updates.state, "unsupported");
    assert!(updates.latest_version.is_none());
    assert!(updates.last_checked_at.is_none());
    assert!(updates.message.is_some());
    assert_eq!(updates.current_version, APP_VERSION);
    assert_eq!(updates.channel, "stable");

    let about = core.settings_about();
    assert_eq!(about.app_version, APP_VERSION);
    assert!(about.host_version.is_none(), "no host is running");
    assert!(about.router_version.is_none(), "no router was started");
    assert!(about.local_runtime_version.is_none());
    assert!(
        about.database_version.is_none(),
        "the host owns the database"
    );
    assert!(!about.build_digest.is_empty());
    assert!(!about.license.is_empty());
    assert!(about.links.is_empty(), "no URL is invented");
}

#[test]
fn agent_model_parsing_is_section_scoped_and_comment_safe() {
    let profile = "# comment\n[gateway]\nmodel = \"gateway/model\"\n\n[agent]\nmodel = \"agent/main\" # trailing\n";
    assert_eq!(
        agent_model_from_profile(profile).as_deref(),
        Some("agent/main")
    );
    assert_eq!(agent_model_from_profile("[gateway]\nmodel = \"x\"\n"), None);
    assert_eq!(agent_model_from_profile(""), None);
    assert_eq!(agent_model_from_profile("[agent]\nmodel = \n"), None);
}
