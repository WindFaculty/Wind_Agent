//! API v4: model, provider, credential and the topic `model`, on a real host.

mod common;

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture};
use serde_json::{Value, json};

fn profile_with_mock(mock: &MockProvider) -> ProfileFixture {
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_owned(), mock.port)]);
    profile
}

fn model_ref(provider_id: &str, model_id: &str) -> Value {
    json!({ "provider_id": provider_id, "model_id": model_id })
}

#[test]
fn the_handshake_lists_the_model_namespace_and_reads_are_consistent() {
    let mock = MockProvider::start(vec![]);
    let profile = profile_with_mock(&mock);
    let (mut client, hello) = Client::open(&profile);
    let methods: Vec<String> = hello["methods"]
        .as_array()
        .expect("methods")
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    for method in [
        "provider.list",
        "model.list",
        "model.auto.get",
        "model.enabled.set",
        "model.auto.set",
        "provider.upsert",
        "provider.remove",
        "provider.enabled.set",
        "provider.test",
        "credential.status",
        "credential.prompt",
        "credential.delete",
        "model.local.status",
        "model.local.pull",
        "model.refresh",
    ] {
        assert!(
            methods.iter().any(|name| name == method),
            "missing {method}: {hello}"
        );
    }

    let providers = client.call("provider.list", json!({}));
    let items = providers["items"].as_array().expect("providers");
    let mock_provider = items
        .iter()
        .find(|item| item["provider_id"] == "mock")
        .unwrap_or_else(|| panic!("no mock provider in {providers}"));
    assert_eq!(mock_provider["name"], "Mock mock");
    assert_eq!(mock_provider["protocol"], "openai_chat");
    assert_eq!(mock_provider["auth"], "bearer");
    assert_eq!(mock_provider["enabled"], true);
    assert_eq!(mock_provider["credential_saved"], false);
    assert!(
        mock_provider["revision"]
            .as_u64()
            .is_some_and(|value| value > 0),
        "{mock_provider}"
    );
    assert_eq!(
        mock_provider["health"]["state"], "unknown",
        "{mock_provider}"
    );

    let watermark = providers["watermark"].clone();
    let listed = client.call("model.list", json!({}));
    assert_eq!(listed["watermark"], watermark, "{listed}");
    let models = listed["items"].as_array().expect("models");
    let mock_model = models
        .iter()
        .find(|item| item["provider_id"] == "mock" && item["model_id"] == "mock")
        .unwrap_or_else(|| panic!("no mock model in {listed}"));
    assert_eq!(mock_model["display_name"], "Mock mock");
    assert_eq!(mock_model["protocol"], "openai_chat");
    assert_eq!(mock_model["context_window"], 128000);
    assert_eq!(mock_model["max_output_tokens"], 4096);
    assert_eq!(mock_model["supports_tools"], true);
    assert_eq!(mock_model["enabled"], true, "{mock_model}");
    assert!(
        mock_model.get("tier").is_none_or(Value::is_null),
        "{mock_model}"
    );

    let filtered = client.call("model.list", json!({ "provider_id": "mock" }));
    assert!(
        filtered["items"]
            .as_array()
            .expect("filtered")
            .iter()
            .all(|item| item["provider_id"] == "mock"),
        "{filtered}"
    );
    let none = client.call("model.list", json!({ "provider_id": "khong_co" }));
    assert_eq!(none["items"], json!([]), "{none}");

    let auto = client.call("model.auto.get", json!({}));
    assert_eq!(auto["enabled"], true, "{auto}");
    assert_eq!(auto["mode"], "tiers", "{auto}");
    assert_eq!(auto["otherwise"], json!({ "kind": "tiers" }), "{auto}");
    assert!(auto["tiers"]["light"].is_array(), "{auto}");
    assert!(auto["rules"].is_array(), "{auto}");
    assert!(auto["deadline_ms"].as_u64().is_some(), "{auto}");
    assert!(auto["revision"].as_u64().is_some(), "{auto}");
    client.close();
}

#[test]
fn model_changes_publish_full_objects_on_topic_model() {
    let mock = MockProvider::start(vec![]);
    let profile = profile_with_mock(&mock);
    let (mut client, _) = Client::open(&profile);

    let listed = client.call("model.list", json!({}));
    let since = listed["watermark"].clone();
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "model", "since": since }] }),
    );

    let auto = client.call("model.auto.get", json!({}));
    let next = json!({
        "expected_revision": auto["revision"],
        "enabled": true,
        "mode": "rules",
        "tiers": {
            "light": [model_ref("mock", "mock")],
            "standard": [],
            "strong": [],
            "fallback": [model_ref("mock", "mock")],
        },
        "rules": [{
            "enabled": true,
            "when": { "kind": "task_kind", "task_kind": "code" },
            "model_ref": model_ref("mock", "mock"),
        }],
        "otherwise": { "kind": "tiers" },
        "deadline_ms": 900,
    });
    let saved = client.call("model.auto.set", next.clone());
    assert_ne!(saved["revision"], auto["revision"], "{saved}");
    assert_eq!(saved["mode"], "rules", "{saved}");
    assert_eq!(saved["deadline_ms"], 900, "{saved}");
    assert_eq!(saved["rules"], next["rules"], "{saved}");
    assert_eq!(saved["tiers"], next["tiers"], "{saved}");
    let event = client.event("model", "auto_model.updated");
    assert_eq!(event, saved, "auto event carries the full object");
    assert_eq!(client.call("model.auto.get", json!({})), saved);
    let retiered = client.event("model", "model.updated");
    assert_eq!(retiered["tier"], "light", "{retiered}");

    let stale = client.error("model.auto.set", next);
    assert_eq!(stale["code"], "conflict", "{stale}");
    assert_eq!(
        stale["details"]["current_revision"], saved["revision"],
        "{stale}"
    );

    let disabled = client.call(
        "model.enabled.set",
        json!({ "provider_id": "mock", "models": [{ "model_id": "mock", "enabled": false }] }),
    );
    let updated = client.event("model", "model.updated");
    assert_eq!(updated["provider_id"], "mock");
    assert_eq!(updated["model_id"], "mock");
    assert_eq!(updated["enabled"], false, "{updated}");
    assert_eq!(disabled["items"][0], updated, "{disabled}");
    assert_ne!(disabled["watermark"], since, "{disabled}");
    let after = client.call("model.list", json!({ "provider_id": "mock" }));
    assert_eq!(after["items"][0]["enabled"], false, "{after}");
    assert_eq!(after["watermark"], disabled["watermark"], "{after}");

    let enabled_again = client.call(
        "model.enabled.set",
        json!({ "provider_id": "mock", "models": [{ "model_id": "mock", "enabled": true }] }),
    );
    assert_eq!(
        enabled_again["items"][0]["enabled"], true,
        "{enabled_again}"
    );
    assert_eq!(client.event("model", "model.updated")["enabled"], true);

    let revision = saved_provider_revision(&mut client);
    let switched = client.call(
        "provider.enabled.set",
        json!({
            "provider_id": "mock",
            "enabled": false,
            "expected_revision": revision,
        }),
    );
    assert_eq!(switched["enabled"], false, "{switched}");
    let provider_event = client.event("model", "provider.updated");
    assert_eq!(
        provider_event, switched,
        "provider event carries the full object"
    );
    let stale_provider = client.error(
        "provider.enabled.set",
        json!({ "provider_id": "mock", "enabled": true, "expected_revision": 1 }),
    );
    assert_eq!(stale_provider["code"], "conflict", "{stale_provider}");
    let back = client.call(
        "provider.enabled.set",
        json!({ "provider_id": "mock", "enabled": true, "expected_revision": switched["revision"] }),
    );
    assert_eq!(back["enabled"], true, "{back}");
    assert_eq!(client.event("model", "provider.updated"), back);
    client.close();
}

fn saved_provider_revision(client: &mut Client) -> Value {
    let listed = client.call("provider.list", json!({}));
    listed["items"]
        .as_array()
        .expect("providers")
        .iter()
        .find(|item| item["provider_id"] == "mock")
        .expect("mock provider")["revision"]
        .clone()
}

#[test]
fn unknown_targets_and_bad_values_are_refused_without_writing() {
    let mock = MockProvider::start(vec![]);
    let profile = profile_with_mock(&mock);
    let (mut client, _) = Client::open(&profile);
    let settings_before = std::fs::read(profile.root().join("config").join("settings.json")).ok();
    let providers_before = client.call("provider.list", json!({}));

    let unknown = client.error(
        "provider.enabled.set",
        json!({ "provider_id": "khong_co", "enabled": false }),
    );
    assert_eq!(unknown["code"], "not_found", "{unknown}");
    let unknown_model = client.error(
        "model.enabled.set",
        json!({ "provider_id": "mock", "models": [{ "model_id": "khong_co", "enabled": false }] }),
    );
    assert_eq!(unknown_model["code"], "not_found", "{unknown_model}");
    let zero_deadline = client.error(
        "model.auto.set",
        json!({
            "enabled": true,
            "mode": "tiers",
            "tiers": { "light": [], "standard": [], "strong": [], "fallback": [] },
            "rules": [],
            "otherwise": { "kind": "tiers" },
            "deadline_ms": 0,
        }),
    );
    assert_eq!(zero_deadline["code"], "invalid_params", "{zero_deadline}");
    let empty_models = client.error(
        "model.enabled.set",
        json!({ "provider_id": "mock", "models": [] }),
    );
    assert_eq!(empty_models["code"], "invalid_params", "{empty_models}");

    let settings_after = std::fs::read(profile.root().join("config").join("settings.json")).ok();
    assert_eq!(
        settings_before, settings_after,
        "refused commands do not write settings"
    );
    assert_eq!(client.call("provider.list", json!({})), providers_before);
    client.close();
}

#[test]
fn the_saved_auto_model_survives_a_restart() {
    let mock = MockProvider::start(vec![]);
    let profile = profile_with_mock(&mock);
    let (mut client, _) = Client::open(&profile);
    let auto = client.call("model.auto.get", json!({}));
    let saved = client.call(
        "model.auto.set",
        json!({
            "expected_revision": auto["revision"],
            "enabled": false,
            "mode": "tiers",
            "tiers": { "light": [], "standard": [], "strong": [], "fallback": [] },
            "rules": [],
            "otherwise": { "kind": "tiers" },
            "deadline_ms": 400,
        }),
    );
    assert_eq!(saved["enabled"], false, "{saved}");
    client.close();

    let (mut client, _) = Client::open(&profile);
    let reloaded = client.call("model.auto.get", json!({}));
    assert_eq!(reloaded, saved, "saved auto model is kept");
    let resumed = client.call(
        "model.auto.set",
        json!({
            "expected_revision": reloaded["revision"],
            "enabled": true,
            "mode": "tiers",
            "tiers": { "light": [], "standard": [], "strong": [], "fallback": [] },
            "rules": [],
            "otherwise": { "kind": "tiers" },
            "deadline_ms": 400,
        }),
    );
    assert_eq!(resumed["enabled"], true, "{resumed}");
    assert_ne!(resumed["revision"], reloaded["revision"]);
    client.close();
}

#[test]
fn a_model_turn_is_recorded_as_a_usage_event() {
    let mock = MockProvider::start(vec![MockStep::Text("Chào bạn.".to_owned())]);
    // A provider that needs no key, so the v4-only run can call it without the
    // in-memory test credential of the v3 process.
    let profile = ProfileFixture::new();
    std::fs::write(
        profile.root().join("catalog").join("models.user.json"),
        serde_json::to_vec(&json!({
            "providers": [{
                "id": "mock",
                "name": "Mock mock",
                "protocol": "openai_chat",
                "base_url": format!("http://127.0.0.1:{}/v1", mock.port),
                "auth": "none",
                "include_usage": false,
            }],
            "models": [{
                "provider_id": "mock",
                "model_id": "mock",
                "display_name": "Mock mock",
                "context_window": 128000,
                "max_output_tokens": 4096,
                "supports_tools": true,
                "supports_reasoning": false,
            }],
        }))
        .expect("encode catalog"),
    )
    .expect("write catalog");
    let workspace = common::WorkspaceFixture::new(&[("README.md", "demo\n")]);
    // Opening a workspace is still a v3 call; the session and turn are v4.
    let mut opener = common::HostProcess::spawn(&profile);
    opener.initialize();
    let workspace_id = opener.open_workspace(workspace.path());
    assert!(opener.shutdown().success());
    let (mut client, _) = Client::open(&profile);
    let listed = client.call("model.list", json!({}));
    let since = listed["watermark"].clone();
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "model", "since": since }] }),
    );
    let created = client.call(
        "session.create",
        json!({
            "workspace_id": workspace_id,
            "model_ref": model_ref("mock", "mock"),
            "execution": "host",
            "permission": "auto",
        }),
    );
    let session_id = created["session"]["session_id"].clone();
    let _ = client.reply(
        "turn.start",
        json!({ "session_id": session_id, "content": [{ "type": "text", "text": "xin chào" }] }),
    );
    let recorded = client.event("model", "usage.recorded");
    assert_eq!(recorded["provider_id"], "mock", "{recorded}");
    assert_eq!(recorded["model_id"], "mock", "{recorded}");
    assert_eq!(recorded["session_id"], session_id, "{recorded}");
    assert_eq!(recorded["ok"], true, "{recorded}");
    assert_eq!(recorded["caller"], json!({ "kind": "main" }), "{recorded}");
    assert!(
        recorded["usage"]["input_tokens"].as_u64().is_some(),
        "{recorded}"
    );
    client.close();
}

// ---------------------------------------------------------------------------
// Slow local Ollama and catalogue refresh (round 3)
// ---------------------------------------------------------------------------

/// Holds every connection open without answering, like an Ollama that hangs.
fn start_hanging_ollama() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind hanging ollama");
    let port = listener.local_addr().expect("hanging address").port();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for stream in listener.incoming() {
            match stream {
                Ok(stream) => held.push(stream),
                Err(_) => break,
            }
        }
    });
    port
}

/// Answers `/api/tags` and `/api/show` after `delay`, like a slow Ollama.
fn start_delayed_ollama(delay: std::time::Duration) -> u16 {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind delayed ollama");
    let port = listener.local_addr().expect("delayed address").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            std::thread::spawn(move || {
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                let mut request = Vec::new();
                let mut chunk = [0u8; 1024];
                while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                    match stream.read(&mut chunk) {
                        Ok(0) | Err(_) => return,
                        Ok(read) => request.extend_from_slice(&chunk[..read]),
                    }
                }
                let head = String::from_utf8_lossy(&request).to_string();
                let body = if head.starts_with("GET /api/tags") {
                    std::thread::sleep(delay);
                    json!({
                        "models": [{
                            "name": "qwen3:8b",
                            "model": "qwen3:8b",
                            "size": 5_000_000_000u64,
                        }],
                    })
                    .to_string()
                } else {
                    json!({
                        "capabilities": ["completion", "tools", "thinking"],
                        "model_info": {
                            "general.architecture": "qwen3",
                            "qwen3.context_length": 40960,
                        },
                    })
                    .to_string()
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            });
        }
    });
    port
}

/// A custom provider whose `/v1/models` returns `models` with zero prices.
fn start_catalog_server(models: Value) -> u16 {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind catalog server");
    let port = listener.local_addr().expect("catalog address").port();
    let body = json!({ "data": models }).to_string();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let body = body.clone();
            std::thread::spawn(move || {
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                let mut request = Vec::new();
                let mut chunk = [0u8; 1024];
                while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                    match stream.read(&mut chunk) {
                        Ok(0) | Err(_) => return,
                        Ok(read) => request.extend_from_slice(&chunk[..read]),
                    }
                }
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            });
        }
    });
    port
}

fn profile_with_provider(provider: &str, port: u16) -> ProfileFixture {
    let profile = ProfileFixture::new();
    std::fs::write(
        profile.root().join("catalog").join("models.user.json"),
        serde_json::to_vec(&json!({
            "providers": [{
                "id": provider,
                "name": "Lab",
                "protocol": "openai_chat",
                "base_url": format!("http://127.0.0.1:{port}/v1"),
                "auth": "none",
                "include_usage": false,
            }],
            "models": [],
        }))
        .expect("encode catalog"),
    )
    .expect("write catalog");
    profile
}

fn run_refresh(client: &mut Client, provider_id: &str) -> Value {
    let started = client.call("model.refresh", json!({ "provider_id": provider_id }));
    let job_id = started["job_id"].clone();
    assert!(job_id.is_string(), "{started}");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let job = client.call("job.get", json!({ "job_id": job_id }));
        let state = job["state"].as_str().unwrap_or_default();
        if state != "running" && state != "queued" {
            assert_eq!(state, "succeeded", "{job}");
            return job["result"].clone();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "refresh still running: {job}"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[test]
fn model_list_answers_from_cache_before_a_slow_ollama_answers() {
    let hanging = start_hanging_ollama();
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_owned(), 1)]);
    let (mut client, _) = Client::open_with_env(
        &profile,
        &[(
            "WINDAGENT_TEST_OLLAMA_BASE",
            format!("http://127.0.0.1:{hanging}"),
        )],
    );
    let started = std::time::Instant::now();
    let listed = client.call("model.list", json!({}));
    let elapsed = started.elapsed();
    assert!(
        listed["items"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["model_id"] == "mock")),
        "{listed}"
    );
    assert!(
        elapsed < std::time::Duration::from_millis(200),
        "model.list waited {elapsed:?} on the hanging Ollama"
    );

    let delayed = start_delayed_ollama(std::time::Duration::from_millis(400));
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_owned(), 1)]);
    let (mut client, _) = Client::open_with_env(
        &profile,
        &[(
            "WINDAGENT_TEST_OLLAMA_BASE",
            format!("http://127.0.0.1:{delayed}"),
        )],
    );
    let first = client.call("model.list", json!({}));
    assert!(
        !first["items"]
            .as_array()
            .expect("items")
            .iter()
            .any(|item| item["provider_id"] == "ollama"),
        "discovery cannot be done before it answered: {first}"
    );
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "model", "since": first["watermark"] }] }),
    );
    let discovered = client.event_where("model", "model.updated", |data| {
        data["provider_id"] == "ollama" && data["model_id"] == "qwen3:8b"
    });
    assert_eq!(discovered["protocol"], "ollama", "{discovered}");
    assert_eq!(discovered["local"], true, "{discovered}");
    assert_eq!(discovered["free"], true, "{discovered}");
    assert_eq!(discovered["enabled"], true, "{discovered}");
    assert_eq!(discovered["vram_mib"], 4769, "{discovered}");
    let after = client.call("model.list", json!({}));
    assert!(
        after["items"]
            .as_array()
            .expect("items")
            .iter()
            .any(|item| item["provider_id"] == "ollama" && item["model_id"] == "qwen3:8b"),
        "{after}"
    );
    client.close();
}

#[test]
fn refresh_turns_nothing_on_and_keeps_manual_choices() {
    let models = json!([
        {
            "id": "lab-chat:free",
            "name": "Lab Chat",
            "pricing": { "prompt": "0", "completion": "0" },
            "architecture": { "modality": "text->text", "output_modalities": ["text"] },
        },
        {
            "id": "looks-like-chat",
            "name": "Looks Like Chat",
            "pricing": { "prompt": "0", "completion": "0" },
            "architecture": { "modality": "text->embedding", "output_modalities": ["embedding"] },
        },
        {
            "id": "text-embedding-3-small:free",
            "name": "Text Embedding 3 Small",
            "pricing": { "prompt": "0", "completion": "0" },
        },
        {
            "id": "omni-moderation-latest:free",
            "name": "Omni Moderation Latest",
            "pricing": { "prompt": "0", "completion": "0" },
        },
        {
            "id": "rerank-v3:free",
            "name": "Rerank v3",
            "pricing": { "prompt": "0", "completion": "0" },
        },
        {
            "id": "whisper-1:free",
            "name": "Whisper",
            "pricing": { "prompt": "0", "completion": "0" },
        },
    ]);
    let port = start_catalog_server(models);
    let profile = profile_with_provider("lab", port);
    let known = profile.root().join("catalog").join("models.user.json");
    let mut catalog: Value =
        serde_json::from_slice(&std::fs::read(&known).expect("read catalog")).expect("catalog");
    catalog["models"] = json!([{
        "provider_id": "lab",
        "model_id": "known-chat:free",
        "display_name": "Known Chat",
    }]);
    std::fs::write(&known, catalog.to_string()).expect("write catalog");
    let (mut client, _) = Client::open(&profile);
    run_refresh(&mut client, "lab");
    let listed = client.call("model.list", json!({ "provider_id": "lab" }));
    let enabled = |id: &str| -> Option<bool> {
        listed["items"]
            .as_array()
            .expect("items")
            .iter()
            .find(|item| item["model_id"] == id)
            .and_then(|item| item["enabled"].as_bool())
    };
    assert_eq!(enabled("known-chat:free"), Some(true), "{listed}");
    assert_eq!(enabled("lab-chat:free"), Some(false), "{listed}");
    assert_eq!(enabled("looks-like-chat"), Some(false), "{listed}");
    assert_eq!(
        enabled("text-embedding-3-small:free"),
        Some(false),
        "{listed}"
    );
    assert_eq!(
        enabled("omni-moderation-latest:free"),
        Some(false),
        "{listed}"
    );
    assert_eq!(enabled("rerank-v3:free"), Some(false), "{listed}");
    assert_eq!(enabled("whisper-1:free"), Some(false), "{listed}");

    let enabled_manual = client.call(
        "model.enabled.set",
        json!({
            "provider_id": "lab",
            "models": [{ "model_id": "text-embedding-3-small:free", "enabled": true }],
        }),
    );
    assert_eq!(
        enabled_manual["items"]
            .as_array()
            .and_then(|items| items
                .iter()
                .find(|item| item["model_id"] == "text-embedding-3-small:free"))
            .and_then(|item| item["enabled"].as_bool()),
        Some(true),
        "{enabled_manual}"
    );
    let disabled_manual = client.call(
        "model.enabled.set",
        json!({
            "provider_id": "lab",
            "models": [
                { "model_id": "known-chat:free", "enabled": false },
                { "model_id": "lab-chat:free", "enabled": true },
            ],
        }),
    );
    assert_eq!(
        disabled_manual["items"]
            .as_array()
            .and_then(|items| items
                .iter()
                .find(|item| item["model_id"] == "known-chat:free"))
            .and_then(|item| item["enabled"].as_bool()),
        Some(false),
        "{disabled_manual}"
    );

    run_refresh(&mut client, "lab");
    let after = client.call("model.list", json!({ "provider_id": "lab" }));
    let enabled_after = |id: &str| -> Option<bool> {
        after["items"]
            .as_array()
            .expect("items")
            .iter()
            .find(|item| item["model_id"] == id)
            .and_then(|item| item["enabled"].as_bool())
    };
    assert_eq!(
        enabled_after("text-embedding-3-small:free"),
        Some(true),
        "{after}"
    );
    assert_eq!(enabled_after("lab-chat:free"), Some(true), "{after}");
    assert_eq!(enabled_after("known-chat:free"), Some(false), "{after}");
    assert_eq!(enabled_after("looks-like-chat"), Some(false), "{after}");
    assert_eq!(enabled_after("whisper-1:free"), Some(false), "{after}");
    client.close();
}

#[test]
fn credentials_status_includes_search_keys_and_needs_no_ollama_lookup() {
    let profile = ProfileFixture::new();
    let (mut client, _) = Client::open(&profile);
    let response = client.call("credential.status", json!({}));
    let statuses = response["items"].as_array().expect("statuses array");
    for id in ["gemini", "exa"] {
        assert!(
            statuses.iter().any(|status| status["provider_id"] == id),
            "missing {id}: {response}"
        );
    }
    let ollama = statuses
        .iter()
        .find(|status| status["provider_id"] == "ollama")
        .expect("ollama status");
    assert_eq!(ollama["has_key"], true, "{response}");
    client.close();
}

#[test]
fn local_model_defaults_builtin_ollama_and_unreachable_pull_job() {
    let profile = ProfileFixture::new();
    let (mut client, _) = Client::open(&profile);

    let ollama = client.call("model.local.status", json!({}));
    assert_eq!(ollama["running"], false, "{ollama}");
    assert_eq!(ollama["loaded"], json!([]), "{ollama}");

    let listed = client.call("provider.list", json!({}));
    let providers = listed["items"].as_array().expect("providers array");
    let ollama = providers
        .iter()
        .find(|provider| provider["provider_id"] == "ollama")
        .expect("built-in ollama provider");
    assert_eq!(ollama["protocol"], "ollama");
    assert_eq!(ollama["base_url"], "http://127.0.0.1:11434");
    assert_eq!(ollama["auth"], "none");
    assert_eq!(ollama["builtin"], true);

    // The test host points Ollama at an unreachable port, so the pull job fails
    // with `provider_error`.
    let accepted = client.call("model.local.pull", json!({ "model": "qwen3:4b" }));
    let job_id = accepted["job_id"].clone();
    assert!(job_id.is_string(), "{accepted}");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let job = loop {
        let job = client.call("job.get", json!({ "job_id": job_id }));
        let state = job["state"].as_str().unwrap_or_default();
        if state != "running" && state != "queued" {
            break job;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "pull job still running: {job}"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert_eq!(job["state"], "failed", "{job}");
    assert_eq!(job["error"]["code"], "provider_error", "{job}");
    client.close();
}
