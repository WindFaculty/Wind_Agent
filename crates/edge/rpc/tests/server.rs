//! The server seen from the wire.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncWriteExt as _, DuplexStream};
use tokio::sync::Notify;
use tokio::time::timeout;
use windagent_api_v4::error::{ApiError, ErrorCode};
use windagent_api_v4::ns::model::{ModelRefresh, ModelRefreshResult};
use windagent_api_v4::ns::session::{SessionCompact, SessionDelete, SessionEvent, SessionTopic};
use windagent_api_v4::ns::system::SystemHealth;
use windagent_api_v4::value::Empty;
use windagent_rpc::{EventHub, HostDescription, Jobs, Router, Server, frame};

#[derive(Default)]
struct Host {
    deleted: AtomicU32,
    release: Notify,
}

struct Fixture {
    server: Arc<Server<Host>>,
    host: Arc<Host>,
    hub: Arc<EventHub>,
}

fn fixture() -> Fixture {
    let host = Arc::new(Host::default());
    let hub = Arc::new(EventHub::default());
    let jobs = Jobs::new(Arc::clone(&hub));
    let mut router = Router::<Host>::default();
    jobs.register(&mut router);
    router.handle::<SystemHealth, _, _>(|_, _| async { Ok(Empty {}) });
    router.handle::<SessionDelete, _, _>(|host, params| async move {
        match params.session_id.as_str() {
            "slow" => host.release.notified().await,
            "panic" => panic!("expected by the test"),
            "missing" => return Err(ApiError::new(ErrorCode::NotFound, "Không có phiên.")),
            _ => {}
        }
        host.deleted.fetch_add(1, Ordering::SeqCst);
        Ok(Empty {})
    });
    let model_jobs = Arc::clone(&jobs);
    router.handle::<SessionCompact, _, _>(move |host, _params| {
        let accepted = jobs.start::<SessionCompact, _, _>("Nén lịch sử", |_| async move {
            host.release.notified().await;
            Ok(Empty {})
        });
        async { Ok(accepted) }
    });
    router.handle::<ModelRefresh, _, _>(move |host, _params| {
        let accepted = model_jobs.start::<ModelRefresh, _, _>("Làm mới danh mục", |_| async move {
            host.release.notified().await;
            Ok(ModelRefreshResult { models: 3 })
        });
        async { Ok(accepted) }
    });
    let server = Server::new(Arc::clone(&host), router, Arc::clone(&hub), || {
        HostDescription {
            build_id: "b1".into(),
            host_version: "1.0.0".into(),
            services: Vec::new(),
        }
    });
    Fixture { server, host, hub }
}

struct Client {
    stream: DuplexStream,
    next: u64,
}

impl Client {
    fn open(server: &Arc<Server<Host>>) -> Self {
        let (stream, host) = tokio::io::duplex(1 << 20);
        let server = Arc::clone(server);
        tokio::spawn(async move {
            let (input, output) = tokio::io::split(host);
            let _ = server.serve(None, input, output).await;
        });
        Self { stream, next: 0 }
    }

    async fn greeted(server: &Arc<Server<Host>>) -> Self {
        let mut client = Self::open(server);
        let reply = client.call("system.handshake", hello(4)).await;
        assert_eq!(reply["result"]["api_version"], 4);
        client
    }

    async fn send(&mut self, method: &str, params: Value, request_id: Option<&str>) -> u64 {
        self.next += 1;
        let mut message = json!({
            "jsonrpc": "2.0", "id": self.next, "method": method, "params": params,
        });
        if let Some(request_id) = request_id {
            message["request_id"] = json!(request_id);
        }
        let body = serde_json::to_vec(&message).unwrap();
        frame::write(&mut self.stream, &body).await.unwrap();
        self.next
    }

    async fn read(&mut self) -> Value {
        let body = timeout(
            Duration::from_secs(5),
            frame::read(&mut self.stream, 1 << 24),
        )
        .await
        .expect("no message arrived")
        .unwrap()
        .expect("connection closed");
        serde_json::from_slice(&body).unwrap()
    }

    async fn call(&mut self, method: &str, params: Value) -> Value {
        self.send(method, params, None).await;
        self.read().await
    }

    async fn command(&mut self, method: &str, params: Value, request_id: &str) -> Value {
        self.send(method, params, Some(request_id)).await;
        self.read().await
    }
}

fn hello(version: u32) -> Value {
    json!({"api_version": version, "client": {"name": "test", "version": "1"}})
}

fn say(hub: &EventHub, text: &str) {
    let event = SessionEvent::ItemText {
        item_id: "i".into(),
        text: text.into(),
    };
    hub.publish::<SessionTopic>(Some("s"), &event);
}

fn code(reply: &Value) -> &str {
    reply["error"]["data"]["code"]
        .as_str()
        .unwrap_or("no error")
}

#[tokio::test]
async fn handshake_comes_first_and_lists_what_is_connected() {
    let fixture = fixture();
    let mut client = Client::open(&fixture.server);
    assert_eq!(
        code(&client.call("system.health", json!({})).await),
        "invalid_state"
    );
    assert_eq!(
        code(&client.call("system.handshake", hello(5)).await),
        "version_mismatch"
    );
    let reply = client.call("system.handshake", hello(4)).await;
    let methods = reply["result"]["methods"].as_array().unwrap();
    assert!(methods.contains(&json!("session.delete")));
    assert!(methods.contains(&json!("event.subscribe")));
    assert!(!methods.contains(&json!("session.create")));
    assert_eq!(
        code(&client.call("session.create", json!({})).await),
        "unsupported"
    );
    assert_eq!(
        client.call("system.health", json!({})).await["result"],
        json!({})
    );
    assert_eq!(
        code(&client.call("system.health", json!({"x": 1})).await),
        "invalid_params"
    );
}

#[tokio::test]
async fn a_repeated_command_runs_once_even_across_connections() {
    let fixture = fixture();
    let params = json!({"session_id": "slow"});
    let mut first = Client::greeted(&fixture.server).await;
    first
        .send("session.delete", params.clone(), Some("r1"))
        .await;
    // Answered after the delete was read, because requests are read in order.
    assert_eq!(
        first.call("system.health", json!({})).await["result"],
        json!({})
    );
    drop(first);

    let mut second = Client::greeted(&fixture.server).await;
    second
        .send("session.delete", params.clone(), Some("r1"))
        .await;
    fixture.host.release.notify_one();
    assert_eq!(second.read().await["result"], json!({}));
    assert_eq!(
        second.command("session.delete", params, "r1").await["result"],
        json!({})
    );
    assert_eq!(fixture.host.deleted.load(Ordering::SeqCst), 1);

    let other = json!({"session_id": "other"});
    assert_eq!(
        code(&second.command("session.delete", other.clone(), "r1").await),
        "invalid_params"
    );
    assert_eq!(
        code(&second.call("session.delete", other).await),
        "invalid_params"
    );
}

#[tokio::test]
async fn failures_and_panics_are_answered() {
    let fixture = fixture();
    let mut client = Client::greeted(&fixture.server).await;
    let missing = json!({"session_id": "missing"});
    assert_eq!(
        code(&client.command("session.delete", missing, "a").await),
        "not_found"
    );
    let panic = json!({"session_id": "panic"});
    assert_eq!(
        code(&client.command("session.delete", panic, "b").await),
        "internal"
    );
    assert_eq!(
        client.call("system.health", json!({})).await["result"],
        json!({})
    );
}

#[tokio::test]
async fn events_continue_after_a_lost_connection() {
    let fixture = fixture();
    let mut client = Client::greeted(&fixture.server).await;
    say(&fixture.hub, "trước");
    let reply = client
        .command(
            "event.subscribe",
            json!({"topics": [{"topic": "session:s"}]}),
            "a",
        )
        .await;
    let start = reply["result"]["topics"][0]["watermark"].clone();
    assert_eq!(start["seq"], 1);
    say(&fixture.hub, "một");
    let event = client.read().await;
    assert_eq!(event["method"], "event");
    assert_eq!(event["params"]["data"]["text"], "một");
    drop(client);

    say(&fixture.hub, "hai");
    let mut client = Client::greeted(&fixture.server).await;
    let since = json!({"epoch": start["epoch"], "seq": 2});
    let topics = json!({"topics": [{"topic": "session:s", "since": since}]});
    let reply = client.command("event.subscribe", topics, "b").await;
    assert_eq!(reply["result"]["topics"][0]["resync_required"], false);
    assert_eq!(client.read().await["params"]["data"]["text"], "hai");

    let since = json!({"epoch": "another-process", "seq": 2});
    let topics = json!({"topics": [{"topic": "session:s", "since": since}]});
    let reply = client.command("event.subscribe", topics, "c").await;
    assert_eq!(reply["result"]["topics"][0]["resync_required"], true);

    let stop = json!({"topics": ["session:s"]});
    client.command("event.unsubscribe", stop, "d").await;
    say(&fixture.hub, "ba");
    assert_eq!(
        client.call("system.health", json!({})).await["result"],
        json!({})
    );

    for topic in ["session", "approval:x", "nothing", "session:"] {
        let topics = json!({"topics": [{"topic": topic}]});
        let reply = client.command("event.subscribe", topics, topic).await;
        assert_eq!(code(&reply), "invalid_params", "{topic}");
    }
}

#[tokio::test]
async fn an_invalidated_topic_asks_for_a_new_snapshot() {
    let fixture = fixture();
    say(&fixture.hub, "một");
    let before = fixture.hub.watermark::<SessionTopic>(Some("s"));
    fixture.hub.invalidate::<SessionTopic>(Some("s"));
    let mut client = Client::greeted(&fixture.server).await;
    let topics = json!({"topics": [{"topic": "session:s", "since": before}]});
    client.command("event.subscribe", topics, "a").await;
    say(&fixture.hub, "hai");
    let event = client.read().await;
    // One number is skipped, which is how a client sees that it missed something.
    assert_eq!(event["params"]["seq"].as_u64(), Some(before.seq.get() + 2));

    let after = fixture.hub.watermark::<SessionTopic>(Some("s"));
    assert_eq!(after.seq.get(), before.seq.get() + 2);
}

#[tokio::test]
async fn a_flood_of_events_does_not_block_requests() {
    let fixture = fixture();
    let mut client = Client::greeted(&fixture.server).await;
    let topics = json!({"topics": [{"topic": "session:s"}]});
    client.command("event.subscribe", topics, "a").await;
    for index in 0..3000 {
        say(&fixture.hub, &index.to_string());
    }
    let id = client.send("system.health", json!({}), None).await;
    let mut before = 0;
    let mut next = 0;
    loop {
        let message = client.read().await;
        if message["id"] == id {
            before = next;
        } else {
            assert_eq!(message["params"]["data"]["text"], next.to_string());
            next += 1;
        }
        if next == 3000 && before > 0 {
            break;
        }
    }
    assert!(before < 3000, "the reply waited for every event");
}

#[tokio::test]
async fn jobs_report_progress_and_can_be_cancelled() {
    let fixture = fixture();
    let mut client = Client::greeted(&fixture.server).await;
    let params = json!({"session_id": "s"});
    let first = client.command("session.compact", params.clone(), "a").await;
    let first = first["result"]["job_id"].clone();
    let second = client.command("session.compact", params, "b").await;
    let second = second["result"]["job_id"].clone();

    let topic = format!("job:{}", first.as_str().unwrap());
    let topics = json!({"topics": [{"topic": topic}]});
    client.command("event.subscribe", topics, "c").await;
    let cancelled = client
        .command("job.cancel", json!({"job_id": first}), "d")
        .await;
    // The event and the reply may arrive in either order.
    let other = client.read().await;
    let event = if cancelled.get("id").is_some() {
        other
    } else {
        cancelled
    };
    assert_eq!(event["params"]["data"]["state"], "cancelled");
    let again = client
        .command("job.cancel", json!({"job_id": first}), "e")
        .await;
    assert_eq!(code(&again), "job_not_cancellable");

    fixture.host.release.notify_waiters();
    let page = client.call("job.list", json!({"limit": 1})).await["result"].clone();
    assert_eq!(page["items"][0]["job_id"], second);
    let rest = client
        .call("job.list", json!({"cursor": page["next_cursor"]}))
        .await;
    assert_eq!(rest["result"]["items"][0]["job_id"], first);
    assert!(rest["result"].get("next_cursor").is_none());
}

#[tokio::test]
async fn a_job_result_keeps_the_type_declared_by_its_method() {
    let fixture = fixture();
    let mut client = Client::greeted(&fixture.server).await;
    let accepted = client.command("model.refresh", json!({}), "r").await;
    let job_id = accepted["result"]["job_id"].clone();
    fixture.host.release.notify_waiters();
    let job = loop {
        let reply = client.call("job.get", json!({"job_id": job_id})).await;
        match reply["result"]["state"].as_str() {
            Some("succeeded") => break reply["result"].clone(),
            Some("failed") => panic!("job failed: {reply}"),
            _ => tokio::time::sleep(Duration::from_millis(5)).await,
        }
    };
    assert_eq!(job["result"], json!({"models": 3}));
}

/// Its end cannot be found, so nothing after it could be read either.
#[tokio::test]
async fn a_frame_over_the_limit_ends_only_its_own_connection() {
    let fixture = fixture();
    let mut other = Client::greeted(&fixture.server).await;
    let (mut stream, host) = tokio::io::duplex(1 << 10);
    let (input, output) = tokio::io::split(host);
    let length = u32::try_from(windagent_rpc::MAX_FRAME_BYTES).unwrap() + 1;
    stream.write_all(&length.to_le_bytes()).await.unwrap();
    let served = timeout(
        Duration::from_secs(5),
        fixture.server.serve(None, input, output),
    );
    let error = served.await.expect("the connection ends").unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    let answer = other.call("system.health", json!({})).await;
    assert_eq!(answer["result"], json!({}));
}
