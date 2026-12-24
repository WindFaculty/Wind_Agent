//! `ModelService`: what the rest of the app asks of the gateway.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::http::HeaderMap;
use axum::routing::{get, post};
use futures_util::StreamExt;
use serde_json::{Value, json};
use windagent_gateway::{
    Gateway, LiveError, LiveEvent, LiveSocket, MemoryCredentials, ModelService, NoopUsageSink,
    Provider,
};
use windagent_testkit::TestServer;
use windagent_types::ProviderId;

const LIVE: &str = "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";

type Seen = Arc<Mutex<Vec<Value>>>;

/// Accepts the setup unless it asks for `refuse`, then repeats every message;
/// `bye` ends the conversation with an error.
async fn echo(mut socket: WebSocket, seen: Seen) {
    while let Some(Ok(Message::Text(text))) = socket.next().await {
        let value: Value = serde_json::from_str(&text).unwrap();
        seen.lock().unwrap().push(value.clone());
        let close = |reason: &'static str| {
            Message::Close(Some(CloseFrame {
                code: 1011,
                reason: reason.into(),
            }))
        };
        let answer = if value["setup"]["refuse"] == true {
            close("You exceeded your current quota")
        } else if value.get("setup").is_some() {
            Message::text(r#"{"setupComplete":{}}"#)
        } else if value["say"] == "bye" {
            close("overloaded")
        } else {
            Message::text(text)
        };
        let _ = socket.send(answer).await;
    }
    seen.lock().unwrap().push(json!("closed"));
}

async fn gateway(key: Option<&str>) -> (Gateway, Seen, TestServer) {
    let seen = Seen::default();
    let (upgrades, clips) = (seen.clone(), seen.clone());
    let app = Router::new()
        .route(
            LIVE,
            get(move |headers: HeaderMap, ws: WebSocketUpgrade| async move {
                assert_eq!(headers["x-goog-api-key"], "AIza-secret");
                ws.on_upgrade(move |socket| echo(socket, upgrades))
            }),
        )
        .route(
            "/v1beta/models/{call}",
            post(move |Json(body): Json<Value>| async move {
                clips.lock().unwrap().push(body);
                let parts = json!([{ "text": "Xin" }, { "text": "chào " }]);
                Json(json!({ "candidates": [{ "content": { "parts": parts } }] }))
            }),
        );
    let server = TestServer::start(app).await;
    let keys = Arc::new(MemoryCredentials::new());
    if let Some(key) = key {
        keys.insert(&ProviderId::from("gemini"), key);
    }
    let gemini = Provider::builtins()
        .into_iter()
        .find(|provider| provider.id.as_str() == "gemini")
        .unwrap();
    let provider = Provider {
        base_url: server.base_url.clone(),
        ..gemini
    };
    let model = serde_json::from_value(json!({
        "provider_id": "gemini", "model_id": "flash", "display_name": "Flash"
    }))
    .unwrap();
    let gateway = Gateway::single_provider(provider, model, keys, Arc::new(NoopUsageSink), false);
    (gateway, seen, server)
}

async fn next(live: &mut LiveSocket) -> LiveEvent {
    tokio::time::timeout(Duration::from_secs(10), live.events.recv())
        .await
        .expect("an event in time")
        .expect("an open conversation")
}

#[tokio::test]
async fn a_live_conversation_passes_messages_until_it_is_dropped() {
    let (gateway, seen, _server) = gateway(Some("AIza-secret")).await;
    let mut live = gateway.open_live(json!({ "setup": {} })).await.unwrap();
    live.out.send(json!({ "say": "xin chào" })).await.unwrap();
    let echoed = LiveEvent::Message(json!({ "say": "xin chào" }));
    assert_eq!(next(&mut live).await, echoed);
    drop(live);
    let ended = async {
        while seen.lock().unwrap().last() != Some(&json!("closed")) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), ended)
        .await
        .expect("the server sees the end");
}

#[tokio::test]
async fn a_live_conversation_says_why_it_ended() {
    let (gateway, _seen, _server) = gateway(Some("AIza-secret")).await;
    let mut live = gateway.open_live(json!({ "setup": {} })).await.unwrap();
    live.out.send(json!({ "say": "bye" })).await.unwrap();
    let LiveEvent::Closed { reason: Some(why) } = next(&mut live).await else {
        panic!("expected the end");
    };
    assert!(why.contains("(1011) overloaded"), "{why}");

    let refused = gateway
        .open_live(json!({ "setup": { "refuse": true } }))
        .await;
    let Err(LiveError::Refused(why)) = refused else {
        panic!("expected a refusal");
    };
    assert!(why.contains("exceeded your current quota"), "{why}");
}

#[tokio::test]
async fn calls_that_need_a_missing_key_are_refused_before_the_network() {
    let (gateway, seen, _server) = gateway(None).await;
    assert!(!gateway.has_key(&ProviderId::from("gemini")));
    let live = gateway.open_live(json!({ "setup": {} })).await;
    assert!(matches!(live, Err(LiveError::Key(_))));
    assert!(gateway.transcribe("m".into(), vec![1]).await.is_err());
    assert!(gateway.decider("gemini:gemini-decision-1").is_err());
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_clip_is_transcribed_and_deciders_are_named_backend_and_model() {
    let (gateway, seen, _server) = gateway(Some("AIza-secret")).await;
    let words = gateway.transcribe("models/flash".into(), vec![1, 2, 3]);
    assert_eq!(words.await.unwrap(), "Xin chào");
    let sent = seen.lock().unwrap()[0]["contents"][0]["parts"][1].clone();
    assert_eq!(sent["inline_data"]["data"], "AQID");

    assert_eq!(gateway.decider("Ollama: small").unwrap().model(), "small");
    for bad in ["small", "ollama:", "other:small"] {
        assert!(gateway.decider(bad).is_err(), "{bad}");
    }
}
