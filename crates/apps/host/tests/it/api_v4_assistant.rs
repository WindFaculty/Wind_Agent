//! `assistant.*` và `voice.call.*` trên host thật.

use crate::common;

use common::ProfileFixture;
use common::v4::Client;
use serde_json::{Value, json};

fn has_method(hello: &Value, name: &str) -> bool {
    hello["methods"]
        .as_array()
        .is_some_and(|methods| methods.iter().any(|method| method == name))
}

#[test]
fn assistant_status_mode_and_errors_work() {
    let profile = ProfileFixture::new();
    let (mut client, hello) = Client::open(&profile);
    for method in [
        "assistant.status",
        "assistant.history.list",
        "assistant.mode.set",
        "assistant.confirm",
        "voice.call.start",
        "voice.call.stop",
        "voice.call.get",
    ] {
        assert!(has_method(&hello, method), "missing {method}: {hello}");
    }
    let status = client.call("assistant.status", json!({}));
    assert_eq!(status["status"]["state"], "idle", "{status}");
    assert!(status["watermark"]["seq"].as_u64().is_some(), "{status}");
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "assistant", "since": status["watermark"] }] }),
    );
    let changed = client.call("assistant.mode.set", json!({ "mode": "guide" }));
    assert_eq!(changed["mode"], "guide", "{changed}");
    let event = client.event("assistant", "status.changed");
    assert_eq!(event["mode"], "guide", "{event}");
    let status = client.call("assistant.status", json!({}));
    assert_eq!(status["status"]["mode"], "guide", "{status}");

    let history = client.call("assistant.history.list", json!({}));
    assert!(history["items"].is_array(), "{history}");
    assert!(history["watermark"]["seq"].as_u64().is_some(), "{history}");

    let expired = client.error(
        "assistant.confirm",
        json!({ "confirm_id": "không-có", "approved": true }),
    );
    assert_eq!(expired["code"], "approval_expired", "{expired}");

    let unsupported = client.error(
        "assistant.config.set",
        json!({ "model_id": "gemini-other" }),
    );
    assert_eq!(unsupported["code"], "unsupported", "{unsupported}");
    assert_eq!(unsupported["details"]["field"], "model_id", "{unsupported}");
    client.close();
}

#[test]
fn voice_calls_refuse_unknown_sessions_and_roll_back_a_failed_assistant_start() {
    let profile = ProfileFixture::new();
    let (mut client, _) = Client::open(&profile);
    let before = client.call("voice.call.get", json!({}));
    assert!(before["active"].is_null(), "{before}");
    assert!(before["paused"].is_null(), "{before}");
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "voice", "since": before["watermark"] }] }),
    );
    let refused = client.error(
        "voice.call.start",
        json!({ "target": { "kind": "session", "session_id": "ses_1" } }),
    );
    assert_eq!(refused["code"], "not_found", "{refused}");
    let after_refusal = client.call("voice.call.get", json!({}));
    assert!(after_refusal["active"].is_null(), "{after_refusal}");
    assert!(after_refusal["paused"].is_null(), "{after_refusal}");

    // Không có khóa Gemini trong test: kết nối trợ lý hỏng, cuộc gọi phải được
    // dọn sạch và báo trạng thái ended kèm lý do.
    let failed = client.error(
        "voice.call.start",
        json!({ "target": { "kind": "assistant" } }),
    );
    assert_eq!(failed["code"], "provider_auth", "{failed}");
    let ended = client.event("voice", "call.updated");
    assert_eq!(ended["state"], "ended", "{ended}");
    assert!(
        ended["reason"]
            .as_str()
            .is_some_and(|text| !text.is_empty()),
        "{ended}"
    );
    let now = client.call("voice.call.get", json!({}));
    assert!(now["active"].is_null(), "{now}");
    assert!(now["paused"].is_null(), "{now}");

    // Gọi khi đã không còn cuộc gọi vẫn thành công (idempotent).
    let stopped = client.call("voice.call.stop", json!({ "call_id": "vc_missing" }));
    assert_eq!(stopped, json!({}), "{stopped}");
    client.close();
}

#[test]
fn a_silent_assistant_names_what_is_wrong_and_watches_nothing() {
    let profile = ProfileFixture::new();
    let (mut client, _) = Client::open(&profile);
    let code = |client: &mut Client, method: &str, params: Value| {
        client.error(method, params)["code"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    };

    // Âm thanh cần một cuộc trò chuyện; tin gõ tay thì tự mở, và ở đây thiếu khóa.
    assert_eq!(
        code(
            &mut client,
            "assistant.audio.send",
            json!({ "pcm16k_base64": "AAAA" })
        ),
        "invalid_state"
    );
    assert_eq!(
        code(
            &mut client,
            "assistant.text.send",
            json!({ "text": "Chào" })
        ),
        "provider_auth"
    );
    for (method, params) in [
        ("assistant.text.send", json!({ "text": "  " })),
        ("assistant.task.run", json!({ "text": "  " })),
        ("assistant.transcribe", json!({ "pcm16k_base64": "không" })),
        ("assistant.transcribe", json!({ "pcm16k_base64": "" })),
    ] {
        let found = code(&mut client, method, params.clone());
        assert_eq!(found, "invalid_params", "{method} {params}");
    }
    let history = client.call("assistant.history.list", json!({}));
    assert_eq!(history["items"], json!([]), "{history}");

    // Cửa sổ đã mất không được thay bằng cửa sổ khác.
    for mode in ["window", "screen"] {
        let found = code(
            &mut client,
            "assistant.capture.set",
            json!({ "mode": mode, "target_id": "không-có" }),
        );
        assert_eq!(found, "not_found", "{mode}");
    }
    let status = client.call("assistant.capture.set", json!({ "mode": "off" }));
    assert_eq!(status["capture"]["mode"], "off", "{status}");

    let sources = client.call("assistant.source.list", json!({}));
    for source in sources["items"].as_array().expect("sources") {
        assert!(
            source["kind"] == "screen" || source["kind"] == "window",
            "{source}"
        );
    }
    let status = client.call("assistant.context.set", json!({}));
    assert_eq!(status["state"], "error", "{status}");
    let status = client.call("assistant.task.stop", json!({}));
    assert_eq!(status["tasks"], json!([]), "{status}");
    client.close();
}
