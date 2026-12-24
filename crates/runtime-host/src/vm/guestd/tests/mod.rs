use super::*;
use tokio::net::TcpStream;
use windagent_guestd_proto::{ExecRecord, ExecState, HealthInfo, MAX_HEADER_BYTES, SpawnRequest};

use super::session::handle_event;

mod bind;
mod flow;

pub(crate) const WAIT: Duration = Duration::from_secs(2);

pub(crate) struct Wire {
    stream: TcpStream,
    decoder: FrameDecoder,
}

impl Wire {
    pub(crate) async fn connect(port: u16) -> Self {
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .expect("nối cổng guestd");
        Self {
            stream,
            decoder: FrameDecoder::new(),
        }
    }

    pub(crate) async fn send(&mut self, frame: Frame, payload: &[u8]) {
        let bytes = encode_frame(&frame, payload).expect("mã hóa khung");
        self.stream.write_all(&bytes).await.expect("ghi khung");
        self.stream.flush().await.expect("flush khung");
    }

    pub(crate) async fn recv(&mut self, wait: Duration) -> Option<(Frame, Vec<u8>)> {
        let deadline = Instant::now() + wait;
        loop {
            match self.decoder.next_frame() {
                Ok(Some(frame)) => return Some(frame),
                Ok(None) => {}
                Err(error) => panic!("khung từ hub hỏng: {error}"),
            }
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .filter(|remaining| !remaining.is_zero())?;
            let mut buf = [0u8; 16 * 1024];
            match tokio::time::timeout(remaining, self.stream.read(&mut buf)).await {
                Ok(Ok(0)) | Ok(Err(_)) | Err(_) => return None,
                Ok(Ok(n)) => self.decoder.push(&buf[..n]),
            }
        }
    }

    pub(crate) async fn expect_frame(&mut self, wait: Duration) -> (Frame, Vec<u8>) {
        self.recv(wait).await.expect("hết hạn chờ khung từ hub")
    }

    pub(crate) async fn expect_request(&mut self, wait: Duration) -> (u64, Op, Vec<u8>) {
        match self.expect_frame(wait).await {
            (Frame::Request { id, op }, payload) => (id, op, payload),
            (other, _) => panic!("mong đợi Request, nhận {other:?}"),
        }
    }

    pub(crate) async fn reply_ok(&mut self, id: u64, reply: Reply) {
        self.send(
            Frame::Response {
                id,
                result: OpResult::Ok(reply),
            },
            &[],
        )
        .await;
    }

    pub(crate) async fn reply_err(&mut self, id: u64, error: OpError) {
        self.send(
            Frame::Response {
                id,
                result: OpResult::Err(error),
            },
            &[],
        )
        .await;
    }

    pub(crate) async fn expect_closed(&mut self, wait: Duration) -> bool {
        let mut buf = [0u8; 64];
        matches!(
            tokio::time::timeout(wait, self.stream.read(&mut buf)).await,
            Ok(Ok(0) | Err(_))
        )
    }
}

fn make_hello(
    session_id: &str,
    token: &str,
    boot_id: &str,
    reconnects: u32,
    version: &str,
) -> Hello {
    Hello {
        proto_version: PROTO_VERSION,
        token: token.to_string(),
        session_id: session_id.to_string(),
        guestd_version: version.to_string(),
        boot_id: boot_id.to_string(),
        reconnects,
        capabilities: vec![
            Capability::Exec,
            Capability::Pty,
            Capability::Watch,
            Capability::SyncCopy,
            Capability::Health,
        ],
    }
}

pub(crate) async fn handshake_ok(
    port: u16,
    session_id: &str,
    token: &str,
    boot_id: &str,
    reconnects: u32,
) -> Wire {
    let mut wire = Wire::connect(port).await;
    wire.send(
        Frame::Hello(make_hello(
            session_id,
            token,
            boot_id,
            reconnects,
            "0.1.0-test",
        )),
        &[],
    )
    .await;
    match wire.expect_frame(WAIT).await.0 {
        Frame::HelloAck(ack) => assert!(ack.accepted, "phải chấp nhận Hello: {ack:?}"),
        other => panic!("mong đợi HelloAck, nhận {other:?}"),
    }
    wire
}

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
