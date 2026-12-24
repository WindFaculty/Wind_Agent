use super::*;
use tokio::net::TcpStream;
use windagent_guestd_proto::{ExecRecord, ExecState, HealthInfo, MAX_HEADER_BYTES, SpawnRequest};

use super::session::handle_event;
use super::test_support::*;

mod bind;
mod flow;

async fn expect_rejected_and_closed(wire: &mut Wire) {
    match wire.expect_frame(WAIT).await.0 {
        Frame::HelloAck(ack) => {
            assert!(!ack.accepted, "phải từ chối: {ack:?}");
            assert!(
                ack.reason
                    .as_deref()
                    .is_some_and(|reason| !reason.is_empty()),
                "phải có lý do từ chối: {ack:?}"
            );
        }
        other => panic!("mong đợi HelloAck từ chối, nhận {other:?}"),
    }
    assert!(
        wire.expect_closed(WAIT).await,
        "kết nối bị từ chối phải được đóng"
    );
}

fn spawn_req(request_id: &str) -> SpawnRequest {
    SpawnRequest {
        request_id: request_id.to_string(),
        command: "echo hi".to_string(),
        cwd: "/tmp/work".to_string(),
        env: Vec::new(),
        stdin: false,
        pty: None,
        timeout_ms: None,
        tag: None,
    }
}

fn exit_code(code: i32) -> ExitInfo {
    ExitInfo {
        code: Some(code),
        signal: None,
        duration_ms: 5,
        timed_out: false,
    }
}

fn sample_health() -> HealthInfo {
    HealthInfo {
        uptime_ms: 1234,
        running_execs: 1,
        mem_total_kib: 2048,
        mem_available_kib: 1024,
        load1_x100: 50,
        online_cpus: 2,
    }
}

async fn next_event(handle: &mut ExecHandle) -> ExecEvent {
    tokio::time::timeout(WAIT, handle.next_event())
        .await
        .expect("hết hạn chờ event")
        .expect("handle còn event")
}

async fn collect_until_exit(handle: &mut ExecHandle) -> (Vec<(Stream, u64, Vec<u8>)>, ExitInfo) {
    let deadline = Instant::now() + WAIT;
    let mut outputs = Vec::new();
    loop {
        let event = tokio::time::timeout_at(deadline, handle.next_event())
            .await
            .expect("hết hạn chờ event")
            .expect("handle còn event");
        match event {
            ExecEvent::Output {
                stream,
                offset,
                data,
            } => outputs.push((stream, offset, data)),
            ExecEvent::Exit(exit) => return (outputs, exit),
            ExecEvent::Lost { reason } => panic!("nhận Lost bất ngờ: {reason}"),
        }
    }
}
