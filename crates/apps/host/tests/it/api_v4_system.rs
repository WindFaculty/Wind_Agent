//! API v4 `system.*` topic: service state changes and host incident notices.

use crate::common;

use std::fs;
use std::time::{Duration, Instant};

use common::ProfileFixture;
use common::v4::Client;
use serde_json::{Value, json};
use windagent_runtime_host::base::settings::default_settings;
use windagent_vm_api::VmSettings;

fn vm_service(status: &Value) -> &Value {
    status["status"]["services"]
        .as_array()
        .and_then(|services| services.iter().find(|service| service["name"] == "vm"))
        .expect("vm service")
}

#[test]
fn a_service_change_is_published_when_the_vm_probe_changes() {
    let profile = ProfileFixture::new();
    let scratch = tempfile::tempdir().expect("scratch");
    let package = scratch.path().join("package");
    let mut settings = default_settings();
    settings.vm = Some(VmSettings {
        data_root: Some(scratch.path().join("data").to_string_lossy().into_owned()),
        runtime_root: Some(package.to_string_lossy().into_owned()),
        ..VmSettings::default()
    });
    fs::write(
        profile.root().join("config").join("settings.json"),
        serde_json::to_vec_pretty(&settings).expect("settings"),
    )
    .expect("write settings");

    let (mut client, _) = Client::open(&profile);
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "system" }] }),
    );
    let before = client.call("system.status", json!({}));
    let vm = vm_service(&before);
    let initial_state = vm["state"].clone();
    let initial_reason = vm["reason"].clone();
    assert_eq!(initial_state, "disabled", "{before}");
    assert!(
        initial_reason
            .as_str()
            .is_some_and(|reason| reason.contains("gói nvx")),
        "{before}"
    );

    // Making the pinned package appear changes what the probe reports.
    fs::create_dir_all(package.join("bin")).expect("bin");
    fs::create_dir_all(package.join("guest")).expect("guest");
    fs::write(package.join("bin").join("openvmm.exe"), b"").expect("openvmm");
    fs::write(package.join("guest").join("vmlinux"), b"").expect("vmlinux");
    fs::write(package.join("SHA256SUMS"), b"").expect("sums");

    let changed = client.event_where("system", "service.changed", |data| {
        data["name"] == "vm" && (data["state"] != initial_state || data["reason"] != initial_reason)
    });
    assert!(
        changed["state"] == "ready"
            || changed["reason"]
                .as_str()
                .is_some_and(|reason| !reason.contains("gói nvx")),
        "{changed}"
    );
    client.close();
}

#[test]
fn a_failed_index_rebuild_publishes_a_user_notice() {
    let profile = ProfileFixture::new();
    // A directory where the index file should be makes the rebuild fail.
    let index_file = profile.root().join("data-v4").join("session.db");
    fs::create_dir_all(&index_file).expect("blocking index directory");

    let (mut client, _) = Client::open_with_env(
        &profile,
        &[("WINDAGENT_TEST_INDEX_DELAY_MS", "1500".to_string())],
    );
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "system" }] }),
    );
    let notice = client.event_where("system", "notice", |data| {
        data["level"] == "error"
            && data["message"]
                .as_str()
                .is_some_and(|message| message.contains("chỉ mục"))
    });
    assert!(notice["message"].as_str().is_some(), "{notice}");
    client.close();
}

#[test]
fn shutdown_completes_within_deadline_and_exits_zero() {
    let profile = ProfileFixture::new();
    let (mut client, _) = Client::open(&profile);

    assert_eq!(client.call("system.health", json!({})), json!({}));

    let started = Instant::now();
    let response = client.call("system.shutdown", json!({}));
    assert_eq!(response, json!({}));
    let status = client
        .host
        .wait_for_exit(Duration::from_millis(2500))
        .expect("host exits after system.shutdown");
    let elapsed = started.elapsed();

    assert_eq!(status.code(), Some(0));
    assert!(
        elapsed < Duration::from_millis(2500),
        "shutdown took {elapsed:?}"
    );
}

#[test]
fn a_topic_that_is_left_is_quiet_and_catches_up_when_followed_again() {
    let profile = ProfileFixture::new();
    let (mut client, _) = Client::open(&profile);
    let since = client.call("assistant.status", json!({}))["watermark"].clone();
    client.call(
        "event.subscribe",
        json!({ "topics": [
            { "topic": "assistant", "since": since },
            { "topic": "setting" },
        ] }),
    );
    client.call("event.unsubscribe", json!({ "topics": ["assistant"] }));
    client.call("assistant.mode.set", json!({ "mode": "guide" }));
    let settings = client.call("setting.get", json!({}));
    client.call(
        "setting.update",
        json!({
            "expected_revision": settings["setting"]["revision"],
            "voice": { "voice": "Kore", "read_aloud": true },
        }),
    );
    client.event("setting", "setting.updated");
    assert!(client.topic_events("assistant").is_empty());

    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "assistant", "since": since }] }),
    );
    let missed = client.event("assistant", "status.changed");
    assert_eq!(missed["mode"], "guide", "{missed}");
    client.close();
}
