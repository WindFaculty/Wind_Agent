//! Gọi thoại với phiên trò chuyện qua một máy chủ Gemini Live giả trên 127.0.0.1.

use crate::common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture, WorkspaceFixture};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_util::sync::CancellationToken;

enum ServerAction {
    Ping(String),
    Json(Value),
    Close,
}

#[derive(Clone)]
struct LiveState {
    outbound: Arc<Mutex<Option<mpsc::UnboundedSender<ServerAction>>>>,
    setup: Arc<Mutex<Option<Value>>>,
    received: Arc<Mutex<Vec<Value>>>,
    shutdown: CancellationToken,
}

struct FakeLive {
    port: u16,
    state: LiveState,
}

impl FakeLive {
    fn start() -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind fake live");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().expect("address").port();
        let shutdown = CancellationToken::new();
        let state = LiveState {
            outbound: Arc::new(Mutex::new(None)),
            setup: Arc::new(Mutex::new(None)),
            received: Arc::new(Mutex::new(Vec::new())),
            shutdown: shutdown.clone(),
        };
        let server_state = state.clone();
        let _ = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("fake live runtime");
            runtime.block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener).expect("adopt");
                loop {
                    tokio::select! {
                        () = shutdown.cancelled() => break,
                        accepted = listener.accept() => {
                            let Ok((stream, _)) = accepted else { break };
                            let state = server_state.clone();
                            tokio::spawn(async move {
                                if let Ok(socket) = tokio_tungstenite::accept_async(stream).await {
                                    serve_socket(socket, state).await;
                                }
                            });
                        }
                    }
                }
            });
        });
        Self { port, state }
    }

    fn send_json(&self, value: Value) {
        let sender = self
            .state
            .outbound
            .lock()
            .expect("outbound")
            .clone()
            .expect("fake live is connected");
        sender
            .send(ServerAction::Json(value))
            .expect("send to fake live socket");
    }

    /// Returns once the host has fully handled every frame sent before: it reads
    /// frames in order, and only answers this ping after the last one is done.
    fn settle(&self) {
        let tag = format!("settle-{}", self.received().len());
        let sender = self.state.outbound.lock().expect("outbound").clone();
        sender
            .expect("fake live is connected")
            .send(ServerAction::Ping(tag.clone()))
            .expect("ping the host");
        self.wait_for("pong", |value| value["pong"] == tag.as_str());
    }

    fn disconnect(&self) {
        if let Some(sender) = self.state.outbound.lock().expect("outbound").clone() {
            let _ = sender.send(ServerAction::Close);
        }
    }

    fn setup(&self) -> Option<Value> {
        self.state.setup.lock().expect("setup").clone()
    }

    fn received(&self) -> Vec<Value> {
        self.state.received.lock().expect("received").clone()
    }

    fn wait_for(&self, label: &str, wanted: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(found) = self.received().into_iter().find(|value| wanted(value)) {
                return found;
            }
            assert!(Instant::now() < deadline, "fake live: no {label}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_setup(&self) -> Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(setup) = self.setup() {
                return setup;
            }
            assert!(Instant::now() < deadline, "fake live: no setup frame");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for FakeLive {
    fn drop(&mut self) {
        self.state.shutdown.cancel();
    }
}

async fn serve_socket(
    socket: tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    state: LiveState,
) {
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<ServerAction>();
    *state.outbound.lock().expect("outbound") = Some(tx);
    let setup = match tokio::time::timeout(Duration::from_secs(10), stream.next()).await {
        Ok(Some(Ok(WsMessage::Text(text)))) => serde_json::from_str::<Value>(text.as_str()).ok(),
        Ok(Some(Ok(WsMessage::Binary(bytes)))) => serde_json::from_slice(&bytes).ok(),
        _ => None,
    };
    *state.setup.lock().expect("setup") = setup;
    if sink
        .send(WsMessage::Text(
            json!({ "setupComplete": {} }).to_string().into(),
        ))
        .await
        .is_err()
    {
        return;
    }
    loop {
        tokio::select! {
            () = state.shutdown.cancelled() => break,
            action = rx.recv() => match action {
                Some(ServerAction::Json(value)) => {
                    if sink.send(WsMessage::Text(value.to_string().into())).await.is_err() {
                        break;
                    }
                }
                Some(ServerAction::Ping(tag)) => {
                    if sink.send(WsMessage::Ping(tag.into_bytes().into())).await.is_err() {
                        break;
                    }
                }
                Some(ServerAction::Close) => {
                    let _ = sink.close().await;
                    break;
                }
                None => break,
            },
            message = stream.next() => match message {
                Some(Ok(WsMessage::Text(text))) => {
                    if let Ok(value) = serde_json::from_str::<Value>(text.as_str()) {
                        state.received.lock().expect("received").push(value);
                    }
                }
                Some(Ok(WsMessage::Binary(bytes))) => {
                    if let Ok(value) = serde_json::from_slice::<Value>(&bytes) {
                        state.received.lock().expect("received").push(value);
                    }
                }
                Some(Ok(WsMessage::Pong(tag))) => {
                    let tag = String::from_utf8_lossy(&tag).into_owned();
                    state.received.lock().expect("received").push(json!({ "pong": tag }));
                }
                Some(Ok(WsMessage::Close(_))) | None | Some(Err(_)) => break,
                Some(Ok(_)) => {}
            },
        }
    }
    *state.outbound.lock().expect("outbound") = None;
}

fn write_catalog(profile: &ProfileFixture, mock_port: u16, live_port: u16) {
    let catalog = json!({
        "providers": [
            {
                "id": "mock",
                "name": "Mock",
                "protocol": "openai_chat",
                "base_url": format!("http://127.0.0.1:{mock_port}/v1"),
                "auth": "none",
                "include_usage": false,
            },
            {
                "id": "gemini",
                "name": "Gemini Live fake",
                "protocol": "gemini_live",
                "base_url": format!("http://127.0.0.1:{live_port}"),
                "auth": "none",
                "include_usage": false,
            },
        ],
        "models": [
            {
                "provider_id": "mock",
                "model_id": "mock",
                "display_name": "Mock",
                "context_window": 128000,
                "max_output_tokens": 4096,
                "supports_tools": true,
                "supports_reasoning": false,
            }
        ],
    });
    std::fs::write(
        profile.root().join("catalog").join("models.user.json"),
        serde_json::to_vec_pretty(&catalog).expect("catalog"),
    )
    .expect("write catalog");
}

fn create_session(client: &mut Client, title: &str) -> (String, String) {
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let opened = client.call(
        "workspace.open",
        json!({ "path": workspace.path().to_string_lossy() }),
    );
    let workspace_id = opened["workspace_id"]
        .as_str()
        .expect("workspace id")
        .to_string();
    let created = client.call(
        "session.create",
        json!({
            "workspace_id": workspace_id,
            "model_ref": { "provider_id": "mock", "model_id": "mock" },
            "title": title,
        }),
    );
    let session_id = created["session"]["session_id"]
        .as_str()
        .expect("session id")
        .to_string();
    // Keep the fixture alive for the lifetime of the test process.
    std::mem::forget(workspace);
    (workspace_id, session_id)
}

fn subscribe_voice_and_session(client: &mut Client, session_id: &str) -> Value {
    let voice = client.call("voice.call.get", json!({}));
    let session = client.call("session.get", json!({ "session_id": session_id }));
    client.call(
        "event.subscribe",
        json!({
            "topics": [
                { "topic": "voice", "since": voice["watermark"] },
                { "topic": format!("session:{session_id}"), "since": session["watermark"] },
            ]
        }),
    );
    voice["watermark"].clone()
}

fn input_transcript(text: &str) -> Value {
    json!({
        "serverContent": {
            "inputTranscription": { "text": text, "finished": true }
        }
    })
}

fn audio_reply(pcm: &[u8], turn_complete: bool) -> Value {
    let data = base64(pcm);
    json!({
        "serverContent": {
            "modelTurn": {
                "parts": [{
                    "inlineData": {
                        "mimeType": "audio/pcm;rate=24000",
                        "data": data,
                    }
                }]
            },
            "turnComplete": turn_complete,
        }
    })
}

fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(b2 & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

type AudioWs =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

fn next_audio_frame(rt: &tokio::runtime::Runtime, ws: &mut AudioWs) -> Vec<u8> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = rt
            .block_on(async { tokio::time::timeout(left, ws.next()).await })
            .expect("audio output timeout")
            .expect("audio socket closed")
            .expect("audio socket error");
        if let WsMessage::Binary(bytes) = message {
            return bytes.to_vec();
        }
    }
}

fn test_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime")
}

fn wait_turn_state(client: &mut Client, session_id: &str, want: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let snapshot = client.call("session.get", json!({ "session_id": session_id }));
        let state = snapshot["turns"]
            .as_array()
            .and_then(|turns| turns.last())
            .and_then(|turn| turn["state"].as_str())
            .unwrap_or("");
        if state == want {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "turn stays {state}, wanted {want}: {snapshot}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_session_call_transcribes_speaks_the_final_reply_and_stops_on_barge_in() {
    let fake = FakeLive::start();
    let mock = MockProvider::start(vec![
        MockStep::Text("Chào bạn từ agent.".to_string()),
        MockStep::Text("Mình dừng đọc.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    write_catalog(&profile, mock.port, fake.port);
    let (mut client, _) = Client::open_with_env(
        &profile,
        &[(
            "WINDAGENT_TEST_GEMINI_BASE_URL",
            format!("http://127.0.0.1:{}", fake.port),
        )],
    );
    let (workspace_id, session_id) = create_session(&mut client, "Trò chuyện");
    let _ = workspace_id;
    subscribe_voice_and_session(&mut client, &session_id);

    let started = client.call(
        "voice.call.start",
        json!({ "target": { "kind": "session", "session_id": session_id } }),
    );
    assert_eq!(started["call"]["target"]["kind"], "session", "{started}");
    assert_eq!(
        started["call"]["target"]["session_id"],
        session_id.as_str(),
        "{started}"
    );
    let call_id = started["call"]["call_id"]
        .as_str()
        .expect("call id")
        .to_string();
    let audio_url = started["audio"]["url"]
        .as_str()
        .expect("audio url")
        .to_string();
    let setup = fake.wait_setup();
    assert!(setup["setup"].get("tools").is_none(), "{setup}");
    let listening = client.event_where("voice", "call.updated", |data| {
        data["call_id"] == call_id.as_str() && data["state"] == "listening"
    });
    assert_eq!(listening["call_id"], call_id.as_str(), "{listening}");

    let rt = test_runtime();
    let (mut audio, _) = rt
        .block_on(tokio_tungstenite::connect_async(audio_url))
        .expect("connect call audio");
    rt.block_on(audio.send(WsMessage::Binary(vec![0u8; 320].into())))
        .expect("mic audio");
    fake.wait_for("mic audio", |value| {
        value.pointer("/realtimeInput/audio/data").is_some()
    });
    fake.send_json(input_transcript("Xin chào"));
    let spoken_reply = fake.wait_for("agent reply for Live", |value| {
        value
            .pointer("/clientContent/turns/0/parts/0/text")
            .and_then(Value::as_str)
            .is_some_and(|text| text.contains("Chào bạn từ agent."))
    });
    assert!(spoken_reply.to_string().contains("Chào bạn từ agent."));
    wait_turn_state(&mut client, &session_id, "completed");
    let snapshot = client.call("session.get", json!({ "session_id": session_id }));
    let items = snapshot["items"].as_array().expect("items");
    assert!(
        items.iter().any(|item| {
            item["body"]["type"] == "user_message"
                && item["body"]["content"][0]["text"] == "Xin chào"
        }),
        "{snapshot}"
    );
    assert!(
        items.iter().any(|item| {
            item["body"]["type"] == "assistant_message"
                && item["body"]["text"] == "Chào bạn từ agent."
        }),
        "{snapshot}"
    );
    client.event_where("voice", "call.updated", |data| {
        data["call_id"] == call_id.as_str() && data["state"] == "speaking"
    });
    // Barge-in: the user talks over the answer, the queued audio is dropped
    // and the session receives the interrupting words.
    fake.send_json(json!({
        "serverContent": {
            "interrupted": true,
            "inputTranscription": { "text": "Dừng lại", "finished": true }
        }
    }));
    let session_topic = format!("session:{session_id}");
    let interrupted = client.event_where(&session_topic, "audio.interrupted", |_| true);
    assert_eq!(interrupted, json!({}), "{interrupted}");
    let second = fake.wait_for("second reply for Live", |value| {
        value
            .pointer("/clientContent/turns/0/parts/0/text")
            .and_then(Value::as_str)
            .is_some_and(|text| text.contains("Mình dừng đọc."))
    });
    assert!(second.to_string().contains("Mình dừng đọc."));
    wait_turn_state(&mut client, &session_id, "completed");
    client.call("voice.call.stop", json!({ "call_id": call_id }));
    client.event_where("voice", "call.updated", |data| {
        data["call_id"] == call_id.as_str() && data["state"] == "ended"
    });
    client.close();
}

#[test]
fn output_audio_from_live_reaches_the_call_socket() {
    let fake = FakeLive::start();
    let mock = MockProvider::start(vec![MockStep::Text("Đọc câu này.".to_string())]);
    let profile = ProfileFixture::new();
    write_catalog(&profile, mock.port, fake.port);
    let (mut client, _) = Client::open_with_env(
        &profile,
        &[(
            "WINDAGENT_TEST_GEMINI_BASE_URL",
            format!("http://127.0.0.1:{}", fake.port),
        )],
    );
    let (_, session_id) = create_session(&mut client, "Đọc thử");
    subscribe_voice_and_session(&mut client, &session_id);
    let started = client.call(
        "voice.call.start",
        json!({ "target": { "kind": "session", "session_id": session_id } }),
    );
    let call_id = started["call"]["call_id"]
        .as_str()
        .expect("call id")
        .to_string();
    let url = started["audio"]["url"]
        .as_str()
        .expect("audio url")
        .to_string();
    let _ = fake.wait_setup();
    client.event_where("voice", "call.updated", |data| {
        data["call_id"] == call_id.as_str() && data["state"] == "listening"
    });
    let rt = test_runtime();
    let (mut audio, _) = rt
        .block_on(tokio_tungstenite::connect_async(url))
        .expect("connect call audio");
    rt.block_on(audio.send(WsMessage::Binary(vec![1u8; 320].into())))
        .expect("mic audio");
    fake.wait_for("mic audio", |value| {
        value.pointer("/realtimeInput/audio/data").is_some()
    });
    fake.send_json(input_transcript("Hãy đọc"));
    fake.wait_for("reply text", |value| {
        value
            .pointer("/clientContent/turns/0/parts/0/text")
            .and_then(Value::as_str)
            .is_some_and(|text| text.contains("Đọc câu này."))
    });
    fake.send_json(audio_reply(&[1, 2, 3, 4], true));
    let first = next_audio_frame(&rt, &mut audio);
    assert!(
        first.windows(4).any(|window| window == [1, 2, 3, 4]),
        "{first:?}"
    );
    client.call("voice.call.stop", json!({ "call_id": call_id }));
    client.close();
}

#[test]
fn a_dropped_live_connection_ends_the_session_call() {
    let fake = FakeLive::start();
    let mock = MockProvider::start(vec![MockStep::Text("không dùng".to_string())]);
    let profile = ProfileFixture::new();
    write_catalog(&profile, mock.port, fake.port);
    let (mut client, _) = Client::open_with_env(
        &profile,
        &[(
            "WINDAGENT_TEST_GEMINI_BASE_URL",
            format!("http://127.0.0.1:{}", fake.port),
        )],
    );
    let (_, session_id) = create_session(&mut client, "Mất kết nối");
    subscribe_voice_and_session(&mut client, &session_id);
    let started = client.call(
        "voice.call.start",
        json!({ "target": { "kind": "session", "session_id": session_id } }),
    );
    let call_id = started["call"]["call_id"]
        .as_str()
        .expect("call id")
        .to_string();
    let _ = fake.wait_setup();
    client.event_where("voice", "call.updated", |data| {
        data["call_id"] == call_id.as_str() && data["state"] == "listening"
    });
    fake.disconnect();
    let ended = client.event_where("voice", "call.updated", |data| {
        data["call_id"] == call_id.as_str() && data["state"] == "ended"
    });
    assert!(
        ended["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty()),
        "{ended}"
    );
    let now = client.call("voice.call.get", json!({}));
    assert!(now["active"].is_null(), "{now}");
    assert!(now["paused"].is_null(), "{now}");
    client.close();
}

#[test]
fn ending_the_call_while_a_turn_runs_keeps_the_turn_and_does_not_speak() {
    let fake = FakeLive::start();
    let release = Arc::new(AtomicBool::new(false));
    let mock = MockProvider::start(vec![MockStep::WaitFor(
        Arc::clone(&release),
        "Câu trả lời sau khi kết thúc.".to_string(),
    )]);
    let profile = ProfileFixture::new();
    write_catalog(&profile, mock.port, fake.port);
    let (mut client, _) = Client::open_with_env(
        &profile,
        &[(
            "WINDAGENT_TEST_GEMINI_BASE_URL",
            format!("http://127.0.0.1:{}", fake.port),
        )],
    );
    let (_, session_id) = create_session(&mut client, "Lượt đang chạy");
    subscribe_voice_and_session(&mut client, &session_id);
    let started = client.call(
        "voice.call.start",
        json!({ "target": { "kind": "session", "session_id": session_id } }),
    );
    let call_id = started["call"]["call_id"]
        .as_str()
        .expect("call id")
        .to_string();
    let url = started["audio"]["url"]
        .as_str()
        .expect("audio url")
        .to_string();
    let _ = fake.wait_setup();
    client.event_where("voice", "call.updated", |data| {
        data["call_id"] == call_id.as_str() && data["state"] == "listening"
    });
    let rt = test_runtime();
    let (mut audio, _) = rt
        .block_on(tokio_tungstenite::connect_async(url))
        .expect("connect call audio");
    rt.block_on(audio.send(WsMessage::Binary(vec![2u8; 320].into())))
        .expect("mic audio");
    fake.wait_for("mic audio", |value| {
        value.pointer("/realtimeInput/audio/data").is_some()
    });
    fake.send_json(input_transcript("Làm việc dài"));
    wait_turn_state(&mut client, &session_id, "running");
    client.call("voice.call.stop", json!({ "call_id": call_id }));
    client.event_where("voice", "call.updated", |data| {
        data["call_id"] == call_id.as_str() && data["state"] == "ended"
    });
    assert!(client.call("voice.call.get", json!({}))["active"].is_null());
    release.store(true, Ordering::SeqCst);
    wait_turn_state(&mut client, &session_id, "completed");
    let snapshot = client.call("session.get", json!({ "session_id": session_id }));
    let items = snapshot["items"].as_array().expect("items");
    assert!(
        items.iter().any(|item| {
            item["body"]["type"] == "assistant_message"
                && item["body"]["text"] == "Câu trả lời sau khi kết thúc."
        }),
        "{snapshot}"
    );
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        !fake
            .received()
            .iter()
            .any(|value| value.to_string().contains("Câu trả lời sau khi kết thúc.")),
        "a stopped call must not send the reply to Live"
    );
    client.close();
}

#[test]
fn a_second_transcript_while_a_turn_runs_is_steered_like_a_typed_message() {
    let fake = FakeLive::start();
    let release = Arc::new(AtomicBool::new(false));
    let mock = MockProvider::start(vec![
        MockStep::WaitFor(Arc::clone(&release), "Bước một.".to_string()),
        MockStep::Text("Trả lời sau chỉ dẫn.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    write_catalog(&profile, mock.port, fake.port);
    let (mut client, _) = Client::open_with_env(
        &profile,
        &[(
            "WINDAGENT_TEST_GEMINI_BASE_URL",
            format!("http://127.0.0.1:{}", fake.port),
        )],
    );
    let (_, session_id) = create_session(&mut client, "Đang chạy");
    subscribe_voice_and_session(&mut client, &session_id);
    let started = client.call(
        "voice.call.start",
        json!({ "target": { "kind": "session", "session_id": session_id } }),
    );
    let call_id = started["call"]["call_id"]
        .as_str()
        .expect("call id")
        .to_string();
    let url = started["audio"]["url"]
        .as_str()
        .expect("audio url")
        .to_string();
    let _ = fake.wait_setup();
    client.event_where("voice", "call.updated", |data| {
        data["call_id"] == call_id.as_str() && data["state"] == "listening"
    });
    let rt = test_runtime();
    let (mut audio, _) = rt
        .block_on(tokio_tungstenite::connect_async(url))
        .expect("connect call audio");
    rt.block_on(audio.send(WsMessage::Binary(vec![3u8; 320].into())))
        .expect("mic audio");
    fake.wait_for("mic audio", |value| {
        value.pointer("/realtimeInput/audio/data").is_some()
    });
    fake.send_json(input_transcript("Việc một"));
    wait_turn_state(&mut client, &session_id, "running");
    // "running" is published before the request is built; a transcript that
    // arrives in between would join the first request.
    assert!(
        common::wait_until(Duration::from_secs(20), || !mock.requests().is_empty()),
        "the first request never reached the model"
    );
    fake.send_json(input_transcript("Việc hai"));
    fake.settle();
    release.store(true, Ordering::SeqCst);
    wait_turn_state(&mut client, &session_id, "completed");
    let snapshot = client.call("session.get", json!({ "session_id": session_id }));
    assert_eq!(
        snapshot["turns"].as_array().map(Vec::len),
        Some(1),
        "{snapshot}"
    );
    let items = snapshot["items"].as_array().expect("items");
    assert!(
        items.iter().any(|item| {
            item["body"]["type"] == "user_message"
                && item["body"]["content"][0]["text"] == "Việc hai"
        }),
        "{snapshot}"
    );
    assert!(
        items.iter().any(|item| {
            item["body"]["type"] == "assistant_message"
                && item["body"]["text"] == "Trả lời sau chỉ dẫn."
        }),
        "{snapshot}"
    );
    let spoken = fake.wait_for("final steered reply", |value| {
        value
            .pointer("/clientContent/turns/0/parts/0/text")
            .and_then(Value::as_str)
            .is_some_and(|text| text.contains("Trả lời sau chỉ dẫn."))
    });
    assert!(spoken.to_string().contains("Trả lời sau chỉ dẫn."));
    client.call("voice.call.stop", json!({ "call_id": call_id }));
    client.close();
}

#[test]
fn a_session_call_without_a_gemini_key_fails_cleanly() {
    let mock = MockProvider::start(vec![MockStep::Text("không dùng".to_string())]);
    let profile = ProfileFixture::new();
    write_catalog(&profile, mock.port, 1);
    let (mut client, _) = Client::open(&profile);
    let (_, session_id) = create_session(&mut client, "Thiếu khóa");
    let before = client.call("voice.call.get", json!({}));
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "voice", "since": before["watermark"] }] }),
    );
    let error = client.error(
        "voice.call.start",
        json!({ "target": { "kind": "session", "session_id": session_id } }),
    );
    assert_eq!(error["code"], "provider_auth", "{error}");
    let ended = client.event_where("voice", "call.updated", |data| data["state"] == "ended");
    assert!(
        ended["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty()),
        "{ended}"
    );
    let now = client.call("voice.call.get", json!({}));
    assert!(now["active"].is_null(), "{now}");
    assert!(now["paused"].is_null(), "{now}");
    client.close();
}

#[test]
fn transcript_fragments_without_finished_are_flushed_once_after_silence() {
    let fake = FakeLive::start();
    let mock = MockProvider::start(vec![
        MockStep::Text("Đã nghe.".to_string()),
        MockStep::Text("Không được tạo lượt hai.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    write_catalog(&profile, mock.port, fake.port);
    let (mut client, _) = Client::open_with_env(
        &profile,
        &[(
            "WINDAGENT_TEST_GEMINI_BASE_URL",
            format!("http://127.0.0.1:{}", fake.port),
        )],
    );
    let (_, session_id) = create_session(&mut client, "Không có finished");
    subscribe_voice_and_session(&mut client, &session_id);
    let started = client.call(
        "voice.call.start",
        json!({ "target": { "kind": "session", "session_id": session_id } }),
    );
    let call_id = started["call"]["call_id"]
        .as_str()
        .expect("call id")
        .to_string();
    let _ = fake.wait_setup();
    client.event_where("voice", "call.updated", |data| {
        data["call_id"] == call_id.as_str() && data["state"] == "listening"
    });
    fake.send_json(json!({
        "serverContent": { "inputTranscription": { "text": "Xin chào" } }
    }));
    std::thread::sleep(Duration::from_millis(250));
    fake.send_json(json!({
        "serverContent": { "inputTranscription": { "text": " bạn nhỏ" } }
    }));
    wait_turn_state(&mut client, &session_id, "completed");
    let snapshot = client.call("session.get", json!({ "session_id": session_id }));
    assert_eq!(
        snapshot["turns"].as_array().map(Vec::len),
        Some(1),
        "{snapshot}"
    );
    let items = snapshot["items"].as_array().expect("items");
    assert!(
        items.iter().any(|item| {
            item["body"]["type"] == "user_message"
                && item["body"]["content"][0]["text"] == "Xin chào bạn nhỏ"
        }),
        "{snapshot}"
    );
    assert_eq!(mock.requests().len(), 1);

    // Bản chép đủ câu tới muộn không tạo thêm lượt.
    fake.send_json(json!({
        "serverContent": { "inputTranscription": { "text": "Xin chào bạn nhỏ", "finished": true } }
    }));
    std::thread::sleep(Duration::from_millis(1700));
    let snapshot = client.call("session.get", json!({ "session_id": session_id }));
    assert_eq!(
        snapshot["turns"].as_array().map(Vec::len),
        Some(1),
        "{snapshot}"
    );
    assert_eq!(mock.requests().len(), 1);
    client.call("voice.call.stop", json!({ "call_id": call_id }));
    client.close();
}

/// Cuộc gọi đang nghe, với tiếng nói đã nối vào kênh âm thanh.
struct LiveCall {
    fake: FakeLive,
    mock: MockProvider,
    profile: ProfileFixture,
    client: Client,
    session_id: String,
    call_id: String,
    rt: tokio::runtime::Runtime,
    audio: AudioWs,
}

const HOLD: &str = "WINDAGENT_TEST_VOICE_SPEAK_HOLD_MS";
const LOST: &str = "WINDAGENT_TEST_VOICE_DISCONNECT_MS";
const TICKET: &str = "WINDAGENT_TEST_VOICE_TICKET_TTL_MS";

/// Máy chủ Live giả, model giả và host dùng chúng; khoảng chờ rút ngắn theo tên.
fn open_host(
    replies: &[&str],
    waits: &[(&str, u64)],
) -> (FakeLive, MockProvider, ProfileFixture, Client) {
    let fake = FakeLive::start();
    let mock = MockProvider::start(
        replies
            .iter()
            .map(|text| MockStep::Text((*text).to_owned()))
            .collect(),
    );
    let profile = ProfileFixture::new();
    write_catalog(&profile, mock.port, fake.port);
    let mut env = vec![(
        "WINDAGENT_TEST_GEMINI_BASE_URL",
        format!("http://127.0.0.1:{}", fake.port),
    )];
    env.extend(waits.iter().map(|(name, ms)| (*name, ms.to_string())));
    let (client, _) = Client::open_with_env(&profile, &env);
    (fake, mock, profile, client)
}

fn start_call(client: &mut Client, target: &Value) -> (String, String) {
    let started = client.call("voice.call.start", json!({ "target": target }));
    let text = |value: &Value| value.as_str().expect("text").to_owned();
    (
        text(&started["call"]["call_id"]),
        text(&started["audio"]["url"]),
    )
}

fn connect_audio(rt: &tokio::runtime::Runtime, url: &str) -> AudioWs {
    rt.block_on(tokio_tungstenite::connect_async(url))
        .expect("connect call audio")
        .0
}

impl LiveCall {
    fn start(replies: &[&str], waits: &[(&str, u64)]) -> Self {
        let (fake, mock, profile, mut client) = open_host(replies, waits);
        let (_, session_id) = create_session(&mut client, "Cuộc gọi");
        subscribe_voice_and_session(&mut client, &session_id);
        let target = json!({ "kind": "session", "session_id": session_id });
        let (call_id, url) = start_call(&mut client, &target);
        fake.wait_setup();
        client.event_where("voice", "call.updated", |data| data["state"] == "listening");
        let rt = test_runtime();
        let audio = connect_audio(&rt, &url);
        Self {
            fake,
            mock,
            profile,
            client,
            session_id,
            call_id,
            rt,
            audio,
        }
    }

    fn sent_to_live(&self, text: &str) -> bool {
        self.fake.received().iter().any(|value| {
            value
                .pointer("/clientContent/turns/0/parts/0/text")
                .and_then(Value::as_str)
                == Some(text)
        })
    }

    fn wait_sent_to_live(&self, text: &str) {
        assert!(
            common::wait_until(Duration::from_secs(15), || self.sent_to_live(text)),
            "Live không nhận được {text:?}"
        );
    }

    fn hears(&mut self, pcm: [u8; 4]) {
        let frame = next_audio_frame(&self.rt, &mut self.audio);
        assert!(frame.windows(4).any(|window| window == pcm), "{frame:?}");
    }

    fn state(&mut self) -> Value {
        self.client.call("voice.call.get", json!({}))["active"]["state"].take()
    }

    fn wait_state(&mut self, wanted: &str) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while self.state() != wanted {
            assert!(Instant::now() < deadline, "cuộc gọi không về {wanted}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// `spoken` của mọi tin nhắn trong phiên, theo thứ tự.
    fn spoken(client: &mut Client, session_id: &str) -> Vec<(String, bool)> {
        let snapshot = client.call("session.get", json!({ "session_id": session_id }));
        snapshot["items"]
            .as_array()
            .expect("items")
            .iter()
            .filter_map(|item| {
                let body = &item["body"];
                let text = match body["type"].as_str()? {
                    "user_message" => &body["content"][0]["text"],
                    "assistant_message" => &body["text"],
                    _ => return None,
                };
                Some((text.as_str()?.to_owned(), body["spoken"] == true))
            })
            .collect()
    }
}

fn turn_complete() -> Value {
    json!({ "serverContent": { "turnComplete": true } })
}

/// Gemini đóng lượt nghe của nó sau khi agent đã trả lời xong: câu trả lời phải
/// chờ, nếu không dấu đóng lượt đó sẽ làm mất tiếng.
#[test]
fn a_fast_reply_waits_until_the_listening_turn_ends_and_is_then_heard() {
    let mut call = LiveCall::start(&["Trả lời nhanh.", "Gõ tay."], &[(HOLD, 60_000)]);
    call.fake.send_json(input_transcript("Xin chào"));
    wait_turn_state(&mut call.client, &call.session_id, "completed");
    std::thread::sleep(Duration::from_millis(300));
    assert!(!call.sent_to_live("Trả lời nhanh."), "gửi quá sớm");
    call.fake.send_json(turn_complete());
    call.wait_sent_to_live("Trả lời nhanh.");
    call.fake.send_json(audio_reply(&[1, 2, 3, 4], true));
    call.hears([1, 2, 3, 4]);
    let topic = format!("session:{}", call.session_id);
    let read = call.client.event_where(&topic, "item.updated", |data| {
        data["body"]["type"] == "assistant_message" && data["body"]["spoken"] == true
    });
    assert_eq!(read["body"]["text"], "Trả lời nhanh.", "{read}");

    // Một tin gõ tay trong lúc gọi không phải là lời nói.
    call.client.call(
        "turn.start",
        json!({
            "session_id": call.session_id,
            "content": [{ "type": "text", "text": "Tin gõ" }],
        }),
    );
    assert!(common::wait_until(Duration::from_secs(20), || {
        call.mock.requests().len() == 2
    }));
    wait_turn_state(&mut call.client, &call.session_id, "completed");
    let expected = [
        ("Xin chào".to_owned(), true),
        ("Trả lời nhanh.".to_owned(), true),
        ("Tin gõ".to_owned(), false),
        ("Gõ tay.".to_owned(), false),
    ];
    let LiveCall {
        mut client,
        profile,
        session_id,
        ..
    } = call;
    assert_eq!(LiveCall::spoken(&mut client, &session_id), expected);
    client.close();
    let (mut client, _) = Client::open(&profile);
    assert_eq!(LiveCall::spoken(&mut client, &session_id), expected);
    client.close();
}

/// Lượt nghe không đóng: sau thời gian chờ câu trả lời vẫn được gửi, và dấu
/// kết thúc tới muộn của lượt cũ không cắt tiếng.
#[test]
fn a_listening_turn_that_ends_late_does_not_cut_the_reply() {
    let mut call = LiveCall::start(&["Đã chờ đủ."], &[(HOLD, 200)]);
    call.fake.send_json(input_transcript("Xin chào"));
    call.wait_sent_to_live("Đã chờ đủ.");
    call.fake
        .send_json(json!({ "serverContent": { "interrupted": true } }));
    call.fake.send_json(turn_complete());
    call.fake.settle();
    assert_eq!(call.state(), "speaking");
    call.fake.send_json(audio_reply(&[5, 6, 7, 8], false));
    call.hears([5, 6, 7, 8]);

    // Mảnh chép lặp và khung `finished` rỗng không phải là lời chen ngang.
    call.fake.send_json(json!({
        "serverContent": { "inputTranscription": { "text": "Xin chào" } }
    }));
    call.fake.send_json(json!({
        "serverContent": { "inputTranscription": { "text": "", "finished": true } }
    }));
    call.fake.settle();
    assert_eq!(call.state(), "speaking");
    call.fake.send_json(audio_reply(&[9, 9, 9, 9], true));
    call.hears([9, 9, 9, 9]);
    call.wait_state("listening");
    assert_eq!(call.mock.requests().len(), 1);
    call.client.close();
}

#[test]
fn a_call_survives_a_short_loss_of_its_window_and_ends_after_a_long_one() {
    let mut call = LiveCall::start(&["không dùng"], &[(LOST, 1_500)]);
    let target = json!({ "kind": "session", "session_id": call.session_id });
    drop(call.audio);
    let (call_id, url) = start_call(&mut call.client, &target);
    assert_eq!(call_id, call.call_id);
    let audio = connect_audio(&call.rt, &url);
    std::thread::sleep(Duration::from_millis(2_500));
    let now = call.client.call("voice.call.get", json!({}));
    assert_eq!(now["active"]["call_id"], call_id.as_str(), "{now}");
    drop(audio);
    let ended = call
        .client
        .event_where("voice", "call.updated", |data| data["state"] == "ended");
    assert_eq!(
        ended["reason"], "Mất kết nối âm thanh của cuộc gọi.",
        "{ended}"
    );
    assert!(call.client.call("voice.call.get", json!({}))["active"].is_null());
    call.client.close();
}

#[test]
fn a_call_that_no_window_joins_ends_with_its_ticket() {
    let (_fake, _mock, _profile, mut client) = open_host(&["không dùng"], &[(TICKET, 400)]);
    let (_, session_id) = create_session(&mut client, "Không ai nối");
    subscribe_voice_and_session(&mut client, &session_id);
    start_call(
        &mut client,
        &json!({ "kind": "session", "session_id": session_id }),
    );
    let ended = client.event_where("voice", "call.updated", |data| data["state"] == "ended");
    assert_eq!(
        ended["reason"], "Kết nối âm thanh của cuộc gọi đã hết hạn.",
        "{ended}"
    );
    client.close();
}

/// Gemini thật có khi không gửi `finished`; mỗi câu vẫn vào lịch sử một lần.
#[test]
fn assistant_history_keeps_each_sentence_once_without_a_finished_mark() {
    let (fake, _mock, _profile, mut client) = open_host(&["không dùng"], &[]);
    let history = client.call("assistant.history.list", json!({}));
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "assistant", "since": history["watermark"] }] }),
    );
    let (call_id, _url) = start_call(&mut client, &json!({ "kind": "assistant" }));
    fake.wait_setup();
    let heard = |text: &str| json!({ "serverContent": { "inputTranscription": { "text": text } } });
    let said = |text: &str| json!({ "serverContent": { "outputTranscription": { "text": text } } });
    fake.send_json(heard("Mấy"));
    fake.send_json(heard(" giờ rồi?"));
    fake.send_json(said("Bây giờ"));
    fake.send_json(audio_reply(&[1, 2, 3, 4], false));
    fake.send_json(said(" là ba giờ."));
    fake.send_json(turn_complete());
    fake.send_json(heard("Cảm ơn."));
    client.event_where("assistant", "transcript.updated", |data| {
        data["text"] == "Cảm ơn."
    });
    client.call("voice.call.stop", json!({ "call_id": call_id }));
    let history = client.call("assistant.history.list", json!({}));
    let lines: Vec<_> = history["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|entry| (entry["speaker"].as_str(), entry["text"].as_str()))
        .collect();
    let mut wanted = vec![
        (Some("user"), Some("Mấy giờ rồi?")),
        (Some("assistant"), Some("Bây giờ là ba giờ.")),
        (Some("user"), Some("Cảm ơn.")),
    ];
    if lines.first() != wanted.first() {
        wanted.reverse();
    }
    assert_eq!(lines, wanted);
    client.close();
}

#[test]
fn a_typed_message_wakes_the_assistant_without_a_call_until_nobody_types() {
    let fake = FakeLive::start();
    let profile = ProfileFixture::new();
    write_catalog(&profile, 1, fake.port);
    let (mut client, _) = Client::open_with_env(
        &profile,
        &[
            (
                "WINDAGENT_TEST_GEMINI_BASE_URL",
                format!("http://127.0.0.1:{}", fake.port),
            ),
            ("WINDAGENT_TEST_ASSISTANT_QUIET_MS", "1500".to_string()),
        ],
    );
    client.subscribe(&["assistant", "voice"]);

    client.call("assistant.text.send", json!({ "text": "Mấy giờ rồi?" }));
    fake.wait_for("typed message", |value| {
        value.to_string().contains("Mấy giờ rồi?")
    });
    let asked = client.event("assistant", "history.added");
    assert_eq!(asked["speaker"], "user", "{asked}");
    assert_eq!(asked["spoken"], false, "{asked}");
    fake.send_json(json!({
        "serverContent": {
            "outputTranscription": { "text": "Chín giờ." },
            "turnComplete": true,
        }
    }));
    let answer = client.event("assistant", "history.added");
    assert_eq!(answer["speaker"], "assistant", "{answer}");
    assert_eq!(answer["text"], "Chín giờ.", "{answer}");
    let call = client.call("voice.call.get", json!({}));
    assert!(call["active"].is_null(), "{call}");

    client.event_where("assistant", "status.changed", |status| {
        status["state"] == "idle"
    });
    assert!(client.topic_events("voice").is_empty());
    // Gõ tiếp thì trợ lý thức dậy lần nữa.
    client.call("assistant.text.send", json!({ "text": "Còn đó không?" }));
    fake.wait_for("second message", |value| {
        value.to_string().contains("Còn đó không?")
    });
    client.close();
}
