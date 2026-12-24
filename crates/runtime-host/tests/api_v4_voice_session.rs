//! Gọi thoại với phiên trò chuyện qua một máy chủ Gemini Live giả trên 127.0.0.1.

mod common;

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
