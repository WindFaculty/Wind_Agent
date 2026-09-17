//! WA03.P1.T1 / WA03-T04 — real Windows named-pipe transport evidence.
//!
//! These tests exercise the transport for real (not a mock): a listener
//! instance is created with a DACL, a client connects, frames are exchanged and
//! the fail-closed paths (denied peer, oversized frame, reconnect) are proven.
#![cfg(windows)]

use std::time::Duration;
use wind_platform::ipc::{
    control_pipe_name, FrameError, IpcError, NamedPipeClient, NamedPipeListener, PeerPolicy,
    PipeOptions,
};

fn channel(label: &str) -> String {
    format!(
        "test-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default()
    )
}

fn options() -> PipeOptions {
    PipeOptions::default().with_client_timeout(Duration::from_secs(2))
}

#[test]
fn framed_roundtrip_over_named_pipe() {
    let name = channel("roundtrip");
    let listener = NamedPipeListener::bind(&name, options()).expect("bind");
    let server = std::thread::spawn(move || {
        let mut connection = listener
            .accept(&PeerPolicy::current_user_only())
            .expect("accept");
        assert!(
            connection.peer().is_attributed(),
            "client pid must be attributed by the OS"
        );
        let request = connection.recv().expect("recv").expect("frame");
        assert_eq!(request, b"ping");
        connection.send(b"pong").expect("send");
        connection
    });

    let mut client = NamedPipeClient::connect(&name, &options()).expect("connect");
    client.send(b"ping").expect("client send");
    let response = client.recv().expect("client recv").expect("frame");
    assert_eq!(response, b"pong");
    server.join().expect("server thread");
}

#[test]
fn denied_peer_is_refused_before_any_payload() {
    let name = channel("denied");
    let listener = NamedPipeListener::bind(&name, options()).expect("bind");
    // The client and server run in the same process here, so the attributed
    // pid is this process. A strict allowlist that excludes it must fail
    // closed before a payload is read.
    let denied = std::process::id().wrapping_add(1);
    let handle = std::thread::spawn(move || listener.accept(&PeerPolicy::allow_pids([denied])));

    // The client may connect (OS ACL allows this user) but the server policy
    // drops it, so the connection is closed and the client read hits EOF.
    let mut client = NamedPipeClient::connect(&name, &options()).expect("connect");
    let denied_result = handle.join().expect("join");
    assert!(
        matches!(denied_result, Err(IpcError::Denied(_))),
        "expected a policy refusal"
    );
    assert!(matches!(client.recv(), Ok(None) | Err(_)));
}

#[test]
fn oversized_frame_is_rejected_without_reading_the_body() {
    let name = channel("oversize");
    let mut server_options = options();
    server_options.max_frame = 16;
    let listener = NamedPipeListener::bind(&name, server_options).expect("bind");
    let server = std::thread::spawn(move || {
        let mut connection = listener
            .accept(&PeerPolicy::current_user_only())
            .expect("accept");
        connection.recv()
    });

    let mut client = NamedPipeClient::connect(&name, &options()).expect("connect");
    client.send(&[7u8; 64]).expect("client send large frame");
    let result = server.join().expect("join");
    assert!(
        matches!(result, Err(FrameError::Oversized { .. })),
        "expected an oversize rejection, got {result:?}"
    );
}

#[test]
fn listener_accepts_a_second_client_after_reconnect() {
    let name = channel("reconnect");
    let listener = NamedPipeListener::bind(&name, options()).expect("bind");
    let server = std::thread::spawn(move || {
        for expected in [b"one".as_slice(), b"two".as_slice()] {
            let mut connection = listener
                .accept(&PeerPolicy::current_user_only())
                .expect("accept");
            let payload = connection.recv().expect("recv").expect("frame");
            assert_eq!(payload, expected);
            connection.send(b"ack").expect("send");
        }
    });

    for payload in [b"one".as_slice(), b"two".as_slice()] {
        let mut client = NamedPipeClient::connect(&name, &options()).expect("connect");
        client.send(payload).expect("send");
        assert_eq!(client.recv().expect("recv").as_deref(), Some(&b"ack"[..]));
    }
    server.join().expect("server thread");
}

#[test]
fn wrong_channel_name_is_rejected() {
    let error = NamedPipeListener::bind("bad/../name", options());
    assert!(matches!(error, Err(IpcError::InvalidName(_))));
    assert_eq!(control_pipe_name("abc"), r"\\.\pipe\wind-agent-abc");
}
