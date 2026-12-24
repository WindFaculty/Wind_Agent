#![cfg(windows)]

use std::time::{Duration, Instant};

use serde_json::json;
use tokio::time::timeout;
use windagent_ipc::{
    Bootstrap, Connection, Incoming, IpcError, PipeClient, PipeListener, RpcError,
};

#[tokio::test]
async fn pipe_roundtrip_bootstrap_notifications_and_parallel_requests() {
    let listener = PipeListener::bind("build-pipe").expect("bind");
    assert!(listener.name().starts_with(r"\\.\pipe\"));
    assert!(!format!("{:?}", listener.bootstrap()).contains(listener.token()));

    // The child gets the pipe name and token together in one stdin JSON line.
    let bootstrap = listener.bootstrap();
    let mut line = Vec::new();
    bootstrap.write(&mut line).expect("write bootstrap");
    let parsed = Bootstrap::read(&mut line.as_slice()).expect("read bootstrap");
    assert_eq!(parsed, bootstrap);

    let accept = tokio::spawn(async move { listener.accept().await });
    let (client, mut client_in) = PipeClient::connect_bootstrap(&parsed, "build-pipe")
        .await
        .expect("client connect");
    let (server, mut server_in) = accept.await.expect("join").expect("server accept");

    assert_eq!(parsed.token.len(), 64);
    let service = tokio::spawn(async move {
        let mut requests = 0usize;
        while let Some(incoming) = server_in.recv().await {
            match incoming {
                Incoming::Notification(note) => {
                    assert_eq!(note.method, "ready");
                }
                Incoming::Request(ctx) => {
                    requests += 1;
                    let n = ctx
                        .params()
                        .and_then(|params| params.get("n"))
                        .and_then(serde_json::Value::as_i64)
                        .unwrap_or(0);
                    ctx.respond(Ok(json!({ "echo": n }))).expect("respond");
                    if requests == 100 {
                        break;
                    }
                }
            }
        }
        requests
    });

    client
        .notify("ready", Some(json!({ "ok": true })))
        .await
        .expect("notify");
    let mut tasks = Vec::new();
    for n in 0..100i64 {
        let client = client.clone();
        tasks.push(tokio::spawn(async move {
            let value = client
                .request("echo", Some(json!({ "n": n })))
                .await
                .expect("request");
            assert_eq!(value["echo"], n);
        }));
    }
    for task in tasks {
        task.await.expect("join request");
    }
    assert_eq!(service.await.expect("join service"), 100);
    client.notify("last", None).await.expect("notify last");
    client.close();
    server.close();
    assert!(
        timeout(Duration::from_secs(2), client_in.recv())
            .await
            .expect("client closed timeout")
            .is_none()
    );
}

#[tokio::test]
async fn wrong_token_or_build_id_is_rejected_and_the_listener_continues() {
    let listener = PipeListener::bind("build-good").expect("bind");
    let bootstrap = listener.bootstrap();

    let accept = tokio::spawn(async move { listener.accept().await });
    let wrong = PipeClient::connect(&bootstrap.pipe_name, "build-good-2", "wrong-token")
        .await
        .unwrap_err();
    assert!(matches!(wrong, IpcError::AuthFailed), "{wrong}");
    assert!(!wrong.to_string().contains("wrong-token"));
    assert!(!wrong.to_string().contains(&bootstrap.token));
    let server_err = accept.await.expect("join").unwrap_err();
    assert!(matches!(server_err, IpcError::AuthFailed));
}

#[tokio::test]
async fn wrong_build_id_uses_the_same_listener_and_reports_both_sides() {
    let listener = PipeListener::bind("build-local").expect("bind");
    let bootstrap = listener.bootstrap();
    let accept = tokio::spawn(async move { listener.accept().await });
    let client_err = PipeClient::connect(&bootstrap.pipe_name, "build-other", &bootstrap.token)
        .await
        .unwrap_err();
    assert!(matches!(
        client_err,
        IpcError::BuildMismatch { local, remote }
            if local == "build-other" && remote == "build-local"
    ));
    let server_err = accept.await.expect("join").unwrap_err();
    assert!(matches!(
        server_err,
        IpcError::BuildMismatch { local, remote }
            if local == "build-local" && remote == "build-other"
    ));
}

#[tokio::test]
async fn listener_survives_a_failed_handshake_and_serves_the_next_client() {
    let listener = PipeListener::bind("build-retry").expect("bind");
    let bootstrap = listener.bootstrap();
    let name = bootstrap.pipe_name.clone();
    let token = bootstrap.token.clone();

    let accept = tokio::spawn(async move {
        let first = listener.accept().await;
        let second = listener.accept().await;
        (first, second)
    });
    let wrong = PipeClient::connect(&name, "build-retry", "bad-token")
        .await
        .unwrap_err();
    assert!(matches!(wrong, IpcError::AuthFailed));
    let (client, _incoming) = PipeClient::connect(&name, "build-retry", &token)
        .await
        .expect("second client");
    let (first, second) = accept.await.expect("join");
    assert!(matches!(first, Err(IpcError::AuthFailed)));
    let (server, _server_in) = second.expect("second accepted");
    client
        .notify("ping", None)
        .await
        .expect("usable connection");
    client.close();
    server.close();
}

#[tokio::test]
async fn first_pipe_instance_prevents_squatting() {
    let name = format!(
        r"\\.\pipe\windagent-ipc-squat-{}",
        windagent_ipc::new_token().expect("token")
    );
    let listener =
        PipeListener::bind_named(&name, "build-squat", "token-squat").expect("first bind");
    let squat = PipeListener::bind_named(&name, "build-squat", "token-other");
    assert!(matches!(squat, Err(IpcError::Io(_))));
    // The owner still serves clients while the failed bind changed nothing.
    let bootstrap = listener.bootstrap();
    let accept = tokio::spawn(async move { listener.accept().await });
    let (client, _incoming) =
        PipeClient::connect(&bootstrap.pipe_name, "build-squat", &bootstrap.token)
            .await
            .expect("owner accepts");
    let (server, _server_in) = accept.await.expect("join").expect("accepted");
    client.notify("ok", None).await.expect("send");
    client.close();
    server.close();
}

#[tokio::test]
async fn a_client_dying_mid_request_cancels_the_server_context() {
    let listener = PipeListener::bind("build-die").expect("bind");
    let bootstrap = listener.bootstrap();
    let accept = tokio::spawn(async move { listener.accept().await });
    let (client, _incoming) =
        PipeClient::connect(&bootstrap.pipe_name, "build-die", &bootstrap.token)
            .await
            .expect("client");
    let (server, mut server_in) = accept.await.expect("join").expect("server");
    let request = tokio::spawn({
        let client = client.clone();
        async move { client.request("slow", None).await }
    });
    let Some(Incoming::Request(ctx)) = server_in.recv().await else {
        panic!("expected request");
    };
    client.close();
    timeout(Duration::from_secs(2), ctx.cancelled().cancelled())
        .await
        .expect("context cancelled");
    let error = timeout(Duration::from_secs(2), request)
        .await
        .expect("request timeout")
        .expect("join")
        .unwrap_err();
    assert!(matches!(error, IpcError::Closed));
    assert!(
        timeout(Duration::from_secs(2), server_in.recv())
            .await
            .expect("server close timeout")
            .is_none()
    );
    server.close();
}

#[tokio::test]
async fn handshake_times_out_after_five_seconds() {
    let (_peer, silent) = tokio::io::duplex(1024);
    let started = Instant::now();
    let error = Connection::server(silent, "build-timeout", "token-timeout")
        .await
        .unwrap_err();
    let elapsed = started.elapsed();
    assert!(matches!(error, IpcError::Timeout), "{error}");
    assert!(
        elapsed >= Duration::from_millis(4500) && elapsed < Duration::from_secs(8),
        "handshake timeout took {elapsed:?}"
    );
}

#[tokio::test]
async fn rpc_errors_round_trip() {
    let listener = PipeListener::bind("build-rpc").expect("bind");
    let bootstrap = listener.bootstrap();
    let accept = tokio::spawn(async move { listener.accept().await });
    let (client, _incoming) =
        PipeClient::connect(&bootstrap.pipe_name, "build-rpc", &bootstrap.token)
            .await
            .expect("client");
    let (server, mut server_in) = accept.await.expect("join").expect("server");
    let handler = tokio::spawn(async move {
        let Some(Incoming::Request(ctx)) = server_in.recv().await else {
            panic!("request");
        };
        ctx.respond(Err(
            RpcError::new(-32601, "missing").with_data(json!({"method": "x"}))
        ))
        .expect("respond");
    });
    let error = client.request("x", None).await.unwrap_err();
    match error {
        IpcError::Rpc(rpc) => {
            assert_eq!(rpc.code, -32601);
            assert_eq!(rpc.message, "missing");
            assert_eq!(rpc.data, Some(json!({"method": "x"})));
        }
        other => panic!("unexpected error: {other:?}"),
    }
    handler.await.expect("join handler");
    client.close();
    server.close();
}
