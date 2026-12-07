mod common;

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use poc_p5_stream::{ChatClient, ChatError, ChatEvent, ChatMessage, ChatRequest, Usage};
use tokio_util::sync::CancellationToken;

fn request() -> ChatRequest {
    ChatRequest {
        model: "mock-model".into(),
        messages: vec![ChatMessage::user("hello")],
    }
}

async fn status_error(base_url: &str, path: &str) -> ChatError {
    let client = ChatClient::new(format!("{base_url}{path}"));
    client
        .stream(&request(), CancellationToken::new(), |_| {})
        .await
        .unwrap_err()
}

#[tokio::test]
async fn e1_text_deltas_arrive_incrementally() {
    let server = common::start_mock().await;
    let client = ChatClient::new(format!("{}/text", server.base_url));

    let started = Instant::now();
    let mut stamps = Vec::new();
    let mut events = Vec::new();
    client
        .stream(&request(), CancellationToken::new(), |event| {
            if matches!(event, ChatEvent::TextDelta(_)) {
                stamps.push(started.elapsed());
            }
            events.push(event);
        })
        .await
        .expect("stream");
    let ended = started.elapsed();

    let text: String = events
        .iter()
        .filter_map(|event| match event {
            ChatEvent::TextDelta(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "tok0 tok1 tok2 tok3 tok4 ");
    assert_eq!(stamps.len(), 5);
    assert!(stamps[0] < ended, "first delta must precede stream end");
    assert!(
        ended - stamps[0] >= Duration::from_millis(200),
        "deltas were buffered: first={:?} end={ended:?}",
        stamps[0]
    );
    assert!(stamps.windows(2).all(|pair| pair[0] < pair[1]));
    assert!(events.contains(&ChatEvent::Finish {
        reason: "stop".into()
    }));
    assert!(events.contains(&ChatEvent::Usage(Usage {
        prompt_tokens: 3,
        completion_tokens: 5,
        total_tokens: 8
    })));
    println!(
        "E1 first delta at {:?}, last delta at {:?}, stream ended at {ended:?}",
        stamps[0], stamps[4]
    );
}

#[tokio::test]
async fn e2_tool_call_arguments_reassemble() {
    let server = common::start_mock().await;
    let client = ChatClient::new(format!("{}/tools", server.base_url));

    let mut id = None;
    let mut name = None;
    let mut arguments = String::new();
    let mut indices = Vec::new();
    client
        .stream(&request(), CancellationToken::new(), |event| {
            if let ChatEvent::ToolCallDelta {
                index,
                id: call_id,
                name: function_name,
                arguments_delta,
            } = event
            {
                indices.push(index);
                if call_id.is_some() {
                    id = call_id;
                }
                if function_name.is_some() {
                    name = function_name;
                }
                arguments.push_str(&arguments_delta);
            }
        })
        .await
        .expect("stream");

    assert_eq!(id.as_deref(), Some("call_abc"));
    assert_eq!(name.as_deref(), Some("get_weather"));
    assert_eq!(indices, vec![0, 0, 0, 0, 0]);
    let parsed: serde_json::Value =
        serde_json::from_str(&arguments).expect("reassembled arguments are valid JSON");
    assert_eq!(parsed["city"], "Shanghai");
    assert_eq!(parsed["unit"], "c");
    assert_eq!(parsed["note"], "split across chunks");
    println!(
        "E2 reassembled {} argument bytes: {arguments}",
        arguments.len()
    );
}

#[tokio::test]
async fn e3_cancellation_is_fast_and_closes_connection() {
    let server = common::start_mock().await;
    let client = ChatClient::new(format!("{}/forever", server.base_url));
    let cancel = CancellationToken::new();
    let task_cancel = cancel.clone();
    let (first_tx, first_rx) = tokio::sync::oneshot::channel();

    let task = tokio::spawn(async move {
        let mut first_tx = Some(first_tx);
        client
            .stream(&request(), task_cancel, |event| {
                if matches!(event, ChatEvent::TextDelta(_))
                    && let Some(tx) = first_tx.take()
                {
                    let _ = tx.send(());
                }
            })
            .await
    });

    first_rx.await.expect("first delta");
    let cancel_at = Instant::now();
    cancel.cancel();
    let result = task.await.expect("client task");
    let elapsed = cancel_at.elapsed();

    assert!(
        matches!(&result, Err(ChatError::Cancelled)),
        "unexpected result: {result:?}"
    );
    assert!(
        elapsed < Duration::from_millis(100),
        "cancellation took {elapsed:?}"
    );

    let mut observed = false;
    for _ in 0..100 {
        if server.mock.disconnects.load(Ordering::SeqCst) > 0 {
            observed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(observed, "server never observed the connection closing");
    println!(
        "E3 cancel returned after {elapsed:?}; server observed {} disconnect(s)",
        server.mock.disconnects.load(Ordering::SeqCst)
    );
}

#[tokio::test]
async fn e4_status_classification_and_retry_after_clamp() {
    let server = common::start_mock().await;
    let base = &server.base_url;

    assert!(matches!(
        status_error(base, "/status/401").await,
        ChatError::Auth
    ));
    assert!(matches!(
        status_error(base, "/status/403").await,
        ChatError::Auth
    ));
    match status_error(base, "/ratelimit/7").await {
        ChatError::RateLimited(delay) => assert_eq!(delay, Duration::from_secs(7)),
        other => panic!("expected RateLimited(7s), got {other:?}"),
    }
    match status_error(base, "/ratelimit/1").await {
        ChatError::RateLimited(delay) => assert_eq!(delay, Duration::from_secs(5)),
        other => panic!("expected RateLimited(5s), got {other:?}"),
    }
    assert!(matches!(
        status_error(base, "/status/503").await,
        ChatError::Overloaded(None)
    ));
    assert!(matches!(
        status_error(base, "/status/500").await,
        ChatError::Server(500)
    ));
    match status_error(base, "/status/400").await {
        ChatError::Client(400, body) => assert!(body.contains("mock 400"), "{body}"),
        other => panic!("expected Client(400), got {other:?}"),
    }
    println!("E4 all status classes classified as expected");
}

#[tokio::test]
async fn e5_stall_times_out_without_retry() {
    let server = common::start_mock().await;
    let client = ChatClient::new(format!("{}/stall", server.base_url))
        .with_idle_timeout(Duration::from_millis(200));

    let mut deltas = 0;
    let started = Instant::now();
    let result = client
        .stream(&request(), CancellationToken::new(), |event| {
            if matches!(event, ChatEvent::TextDelta(_)) {
                deltas += 1;
            }
        })
        .await;
    let elapsed = started.elapsed();

    assert_eq!(deltas, 1, "expected one delta before the stall");
    assert!(
        matches!(&result, Err(ChatError::Timeout)),
        "unexpected result: {result:?}"
    );
    assert!(
        (Duration::from_millis(200)..Duration::from_secs(3)).contains(&elapsed),
        "timeout fired after {elapsed:?}"
    );
    assert_eq!(server.mock.requests.load(Ordering::SeqCst), 1);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        server.mock.requests.load(Ordering::SeqCst),
        1,
        "the client retried after timing out"
    );
    println!("E5 timed out after {elapsed:?} with exactly one server request");
}

/// CLI surface: `stream` reads the key from Credential Manager and prints only
/// the model output (never the key).
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_stream_uses_stored_credential_without_printing_it() {
    use std::process::Command;

    use poc_p5_stream::cred;

    let provider = "poc-cli-e2e";
    let secret = "sk-poc-cli-e2e-secret";
    let server = common::start_mock().await;
    cred::write_secret(provider, secret).expect("seed credential");

    let output = Command::new(env!("CARGO_BIN_EXE_poc-p5-stream"))
        .args([
            "stream",
            provider,
            &format!("{}/text", server.base_url),
            "mock-model",
            "hello",
        ])
        .output()
        .expect("run cli");
    let _ = cred::delete_secret(provider);

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "CLI failed; stderr: {stderr}");
    assert_eq!(stdout.trim(), "tok0 tok1 tok2 tok3 tok4");
    assert!(!stdout.contains(secret), "key leaked to stdout");
    assert!(!stderr.contains(secret), "key leaked to stderr");
    assert!(stderr.contains("[finish stop]"), "stderr: {stderr}");
    println!("CLI streamed the mock response without exposing the key");
}
