use super::*;

pub const WAIT: Duration = Duration::from_secs(2);

pub struct Wire {
    pub(crate) stream: TcpStream,
    pub(crate) decoder: FrameDecoder,
}

impl Wire {
    pub async fn connect(port: u16) -> Self {
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .expect("nối cổng guestd");
        Self {
            stream,
            decoder: FrameDecoder::new(),
        }
    }

    pub async fn send(&mut self, frame: Frame, payload: &[u8]) {
        let bytes = encode_frame(&frame, payload).expect("mã hóa khung");
        self.stream.write_all(&bytes).await.expect("ghi khung");
        self.stream.flush().await.expect("flush khung");
    }

    pub async fn recv(&mut self, wait: Duration) -> Option<(Frame, Vec<u8>)> {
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

    pub async fn expect_frame(&mut self, wait: Duration) -> (Frame, Vec<u8>) {
        self.recv(wait).await.expect("hết hạn chờ khung từ hub")
    }

    pub async fn expect_request(&mut self, wait: Duration) -> (u64, Op, Vec<u8>) {
        match self.expect_frame(wait).await {
            (Frame::Request { id, op }, payload) => (id, op, payload),
            (other, _) => panic!("mong đợi Request, nhận {other:?}"),
        }
    }

    pub async fn reply_ok(&mut self, id: u64, reply: Reply) {
        self.send(
            Frame::Response {
                id,
                result: OpResult::Ok(reply),
            },
            &[],
        )
        .await;
    }

    pub async fn reply_err(&mut self, id: u64, error: OpError) {
        self.send(
            Frame::Response {
                id,
                result: OpResult::Err(error),
            },
            &[],
        )
        .await;
    }

    pub async fn expect_closed(&mut self, wait: Duration) -> bool {
        let mut buf = [0u8; 64];
        matches!(
            tokio::time::timeout(wait, self.stream.read(&mut buf)).await,
            Ok(Ok(0) | Err(_))
        )
    }
}

pub(crate) fn make_hello(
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

pub async fn handshake_ok(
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
