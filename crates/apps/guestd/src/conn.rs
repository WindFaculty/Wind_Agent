//! Vòng client TCP của guestd: nối ngược tới host, `Hello`/`HelloAck`,
//! sau đó một luồng ghi (mọi khung đi qua một kênh để không xen byte) và
//! vòng đọc giải khung bằng `FrameDecoder`.
//!
//! Mất kết nối → nối lại với backoff; exec vẫn chạy và output nằm trong
//! ledger. Kết nối mới không tự stream exec nào cho tới khi host gửi `Attach`.
//! Token sai (`HelloAck.accepted = false`) → thoát vòng với mã 3.

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windagent_guestd_proto::{
    Capability, Frame, FrameDecoder, HELLO_TIMEOUT_MS, Hello, HelloAck, PROTO_VERSION,
    RECONNECT_BACKOFF_MS, encode_frame,
};

use crate::backend::Backend;
use crate::core::Core;
use crate::dispatch::handle_request;

/// Cấu hình vòng client.
#[derive(Debug, Clone)]
pub struct ClientConfig {
    pub addr: String,
    pub token: String,
    pub session_id: String,
    pub guestd_version: String,
    pub boot_id: String,
    pub capabilities: Vec<Capability>,
    pub reconnect_backoff: (u64, u64),
}

impl ClientConfig {
    pub fn new(
        addr: impl Into<String>,
        token: impl Into<String>,
        session_id: impl Into<String>,
    ) -> Self {
        Self {
            addr: addr.into(),
            token: token.into(),
            session_id: session_id.into(),
            guestd_version: env!("CARGO_PKG_VERSION").to_string(),
            boot_id: default_boot_id(),
            capabilities: vec![
                Capability::Exec,
                Capability::Pty,
                Capability::Watch,
                Capability::SyncCopy,
                Capability::Health,
            ],
            reconnect_backoff: RECONNECT_BACKOFF_MS,
        }
    }
}

/// Đọc `boot_id` của guest; hệ điều hành khác Linux dùng chuỗi cố định cho test.
pub fn default_boot_id() -> String {
    #[cfg(target_os = "linux")]
    {
        match std::fs::read_to_string("/proc/sys/kernel/random/boot_id") {
            Ok(s) => {
                let s = s.trim();
                if s.is_empty() {
                    "linux-boot-id-khong-ro".to_string()
                } else {
                    s.to_string()
                }
            }
            Err(_) => "linux-boot-id-khong-ro".to_string(),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        "test-boot-id".to_string()
    }
}

enum Attempt {
    ConnectFailed,
    Disconnected,
    Rejected(String),
    Stopped,
}

fn timeout_error(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
    )
}

fn shutdown_connection(
    stream: &TcpStream,
    tx: Option<mpsc::Sender<Vec<u8>>>,
    writer: JoinHandle<()>,
) {
    drop(tx);
    let _ = stream.shutdown(std::net::Shutdown::Both);
    let _ = writer.join();
}

fn sleep_backoff(ms: u64, stop: &AtomicBool) {
    let deadline = Instant::now() + Duration::from_millis(ms);
    while !stop.load(Ordering::SeqCst) {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let remaining = deadline.saturating_duration_since(now);
        thread::sleep(remaining.min(Duration::from_millis(20)));
    }
}

/// Chạy vòng client mãi mãi (hoặc tới khi token bị từ chối / `stop` được bật).
/// Trả về mã thoát: `3` khi host từ chối `Hello`, `0` khi dừng bình thường.
pub fn run_client(
    config: &ClientConfig,
    backend: Arc<dyn Backend>,
    core: Arc<Core>,
    stop: Arc<AtomicBool>,
) -> u8 {
    let (start, max) = config.reconnect_backoff;
    let mut delay = start.min(max);
    let mut reconnects: u32 = 0;

    loop {
        if stop.load(Ordering::SeqCst) {
            return 0;
        }
        match connect_once(config, &backend, &core, reconnects, stop.as_ref()) {
            Attempt::Rejected(reason) => {
                eprintln!("[guestd] host từ chối Hello: {reason}");
                return 3;
            }
            Attempt::Stopped => return 0,
            Attempt::Disconnected => {
                reconnects = reconnects.saturating_add(1);
                delay = start.min(max);
                sleep_backoff(delay, stop.as_ref());
                delay = delay.saturating_mul(2).min(max);
            }
            Attempt::ConnectFailed => {
                reconnects = reconnects.saturating_add(1);
                sleep_backoff(delay, stop.as_ref());
                delay = delay.saturating_mul(2).min(max);
            }
        }
    }
}

fn connect_tcp(addr: &str) -> std::io::Result<TcpStream> {
    match addr.parse::<SocketAddr>() {
        Ok(sa) => TcpStream::connect_timeout(&sa, Duration::from_millis(HELLO_TIMEOUT_MS)),
        Err(_) => TcpStream::connect(addr),
    }
}

fn connect_once(
    config: &ClientConfig,
    backend: &Arc<dyn Backend>,
    core: &Arc<Core>,
    reconnects: u32,
    stop: &AtomicBool,
) -> Attempt {
    let mut stream = match connect_tcp(&config.addr) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[guestd] không nối được {}: {e}", config.addr);
            return Attempt::ConnectFailed;
        }
    };
    let _ = stream.set_nodelay(true);
    let mut write_stream = match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return Attempt::ConnectFailed,
    };

    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let writer: JoinHandle<()> = thread::spawn(move || {
        while let Ok(bytes) = rx.recv() {
            if write_stream.write_all(&bytes).is_err() {
                break;
            }
        }
    });

    let hello = Frame::Hello(Hello {
        proto_version: PROTO_VERSION,
        token: config.token.clone(),
        session_id: config.session_id.clone(),
        guestd_version: config.guestd_version.clone(),
        boot_id: config.boot_id.clone(),
        reconnects,
        capabilities: config.capabilities.clone(),
    });
    let hello_bytes = match encode_frame(&hello, b"") {
        Ok(b) => b,
        Err(e) => {
            eprintln!("[guestd] không mã hóa được Hello: {e}");
            shutdown_connection(&stream, Some(tx), writer);
            return Attempt::ConnectFailed;
        }
    };
    if tx.send(hello_bytes).is_err() {
        shutdown_connection(&stream, Some(tx), writer);
        return Attempt::ConnectFailed;
    }

    // Bắt tay: chờ đúng HelloAck đầu tiên trong HELLO_TIMEOUT_MS.
    let _ = stream.set_read_timeout(Some(Duration::from_millis(HELLO_TIMEOUT_MS)));
    let deadline = Instant::now() + Duration::from_millis(HELLO_TIMEOUT_MS);
    let mut decoder = FrameDecoder::new();
    let mut ack: Option<HelloAck> = None;
    let mut protocol_error = false;

    'handshake: loop {
        match decoder.next_frame() {
            Ok(Some((frame, _payload))) => match frame {
                Frame::HelloAck(got) => {
                    ack = Some(got);
                    break 'handshake;
                }
                _ => {
                    protocol_error = true;
                    break 'handshake;
                }
            },
            Ok(None) => {}
            Err(e) => {
                eprintln!("[guestd] khung hỏng khi bắt tay: {e}");
                protocol_error = true;
                break 'handshake;
            }
        }
        if stop.load(Ordering::SeqCst) {
            shutdown_connection(&stream, Some(tx), writer);
            return Attempt::Stopped;
        }
        if Instant::now() >= deadline {
            break;
        }
        let mut buf = [0u8; 4096];
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => decoder.push(&buf[..n]),
            Err(e) if timeout_error(&e) => continue,
            Err(_) => break,
        }
    }

    let Some(ack) = ack else {
        if protocol_error {
            eprintln!("[guestd] bắt tay thất bại: phản hồi không hợp lệ");
        }
        shutdown_connection(&stream, Some(tx), writer);
        return Attempt::ConnectFailed;
    };
    if !ack.accepted {
        let reason = ack.reason.unwrap_or_else(|| "không rõ lý do".to_string());
        shutdown_connection(&stream, Some(tx), writer);
        return Attempt::Rejected(reason);
    }

    // Đã bắt tay xong: kết nối này nhận stream của exec mới spawn.
    let conn_id = core.register_connection(tx);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
    eprintln!(
        "[guestd] đã nối tới host {} (conn {conn_id}, reconnects {reconnects})",
        config.addr
    );

    let mut fatal = false;
    'read: loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        loop {
            match decoder.next_frame() {
                Ok(Some((frame, payload))) => match frame {
                    Frame::Request { id, op } => {
                        handle_request(core, backend, conn_id, id, op, &payload);
                    }
                    _ => {
                        eprintln!("[guestd] host gửi khung không mong đợi");
                        fatal = true;
                        break 'read;
                    }
                },
                Ok(None) => break,
                Err(e) => {
                    eprintln!("[guestd] khung hỏng: {e}");
                    fatal = true;
                    break 'read;
                }
            }
        }
        let mut buf = [0u8; 16 * 1024];
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => decoder.push(&buf[..n]),
            Err(e) if timeout_error(&e) => continue,
            Err(_) => break,
        }
    }

    // `tx` đã nằm trong Core và bị drop khi unregister; đóng socket để luồng
    // ghi (nếu đang kẹt) thoát rồi mới join.
    core.unregister_connection(conn_id);
    shutdown_connection(&stream, None, writer);
    if fatal {
        eprintln!("[guestd] đóng kết nối do lỗi giao thức");
    }
    if stop.load(Ordering::SeqCst) {
        Attempt::Stopped
    } else {
        Attempt::Disconnected
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    use windagent_guestd_proto::{
        Event, ExecState, ExitInfo, Frame, FrameDecoder, Hello, HelloAck, Op, OpResult, Reply,
        SpawnRequest, Stream,
    };

    use crate::backend::Backend;
    use crate::backend::mock::FakeBackend;

    struct StopGuard(Arc<AtomicBool>);

    impl Drop for StopGuard {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    struct HostConn {
        stream: TcpStream,
        decoder: FrameDecoder,
    }

    impl HostConn {
        fn new(stream: TcpStream) -> Self {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            Self {
                stream,
                decoder: FrameDecoder::new(),
            }
        }

        fn read_frame(&mut self) -> (Frame, Vec<u8>) {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(frame) = self.decoder.next_frame().expect("khung hợp lệ") {
                    return frame;
                }
                assert!(Instant::now() < deadline, "hết giờ chờ khung từ guestd");
                let mut buf = [0u8; 8192];
                let n = self.stream.read(&mut buf).expect("đọc từ guestd");
                assert!(n > 0, "guestd đóng kết nối bất ngờ");
                self.decoder.push(&buf[..n]);
            }
        }

        fn send(&mut self, frame: &Frame, payload: &[u8]) {
            let bytes = encode_frame(frame, payload).expect("encode");
            self.stream.write_all(&bytes).expect("ghi tới guestd");
        }

        fn expect_hello(&mut self, expect_reconnects: u32) {
            let (frame, _) = self.read_frame();
            match frame {
                Frame::Hello(Hello {
                    proto_version,
                    reconnects,
                    ..
                }) => {
                    assert_eq!(proto_version, PROTO_VERSION);
                    assert_eq!(reconnects, expect_reconnects);
                }
                other => panic!("không phải Hello: {other:?}"),
            }
        }

        fn accept_hello(&mut self) {
            self.send(
                &Frame::HelloAck(HelloAck {
                    accepted: true,
                    reason: None,
                }),
                b"",
            );
        }
    }

    fn spawn_request(request_id: &str) -> SpawnRequest {
        SpawnRequest {
            request_id: request_id.into(),
            command: "echo hi".into(),
            cwd: "/tmp".into(),
            env: vec![],
            stdin: false,
            pty: None,
            timeout_ms: None,
            tag: None,
        }
    }

    #[test]
    fn vong_ket_noi_day_du_ngat_noi_attach_va_exit_dung_thu_tu() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().unwrap().to_string();

        let core = Arc::new(Core::new());
        let backend = Arc::new(FakeBackend::new());
        let backend_dyn: Arc<dyn Backend> = backend.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let guard = StopGuard(stop.clone());

        let mut config = ClientConfig::new(addr, "token-ok", "session-1");
        config.reconnect_backoff = (5, 50);

        let client_core = core.clone();
        let client_stop = stop.clone();
        let client =
            thread::spawn(move || run_client(&config, backend_dyn, client_core, client_stop));

        // --- Kết nối 1: Hello, Spawn, nhận một phần output rồi ngắt.
        let (stream1, _) = listener.accept().expect("accept 1");
        let mut host = HostConn::new(stream1);
        host.expect_hello(0);
        host.accept_hello();
        host.send(
            &Frame::Request {
                id: 1,
                op: Op::Spawn(spawn_request("req-1")),
            },
            b"",
        );
        let (frame, _) = host.read_frame();
        let exec_id = match frame {
            Frame::Response {
                id: 1,
                result:
                    OpResult::Ok(Reply::Spawned {
                        exec_id,
                        existing: false,
                        ..
                    }),
            } => exec_id,
            other => panic!("không phải Spawned: {other:?}"),
        };
        backend.emit_output(&exec_id, Stream::Stdout, b"hello-");
        let (frame, payload) = host.read_frame();
        match frame {
            Frame::Event(Event::Output {
                exec_id: got,
                stream: Stream::Stdout,
                offset: 0,
            }) => {
                assert_eq!(got, exec_id);
                assert_eq!(payload, b"hello-");
            }
            other => panic!("không phải Output: {other:?}"),
        }
        // Ngắt kết nối giữa chừng; exec vẫn chạy.
        drop(host);

        // Output sinh khi mất kết nối chỉ vào ledger.
        backend.emit_output(&exec_id, Stream::Stdout, b"world");

        // --- Kết nối 2: Hello lại, chưa Attach thì không tự stream gì.
        let (stream2, _) = listener.accept().expect("accept 2");
        let mut host = HostConn::new(stream2);
        host.expect_hello(1);
        host.accept_hello();

        // Gửi Attach từ offset 6 (đã nhận "hello-").
        host.send(
            &Frame::Request {
                id: 2,
                op: Op::Attach {
                    exec_id: exec_id.clone(),
                    stdout_offset: 6,
                    stderr_offset: 0,
                },
            },
            b"",
        );
        let (frame, _) = host.read_frame();
        match frame {
            Frame::Response {
                id: 2,
                result:
                    OpResult::Ok(Reply::Attached {
                        state: ExecState::Running,
                        dropped_stdout: 0,
                        dropped_stderr: 0,
                    }),
            } => {}
            other => panic!("không phải Attached (hoặc có stream tự động?): {other:?}"),
        }
        // Phần còn lại "world" được phát lại từ ledger.
        let (frame, payload) = host.read_frame();
        match frame {
            Frame::Event(Event::Output {
                exec_id: got,
                stream: Stream::Stdout,
                offset: 6,
            }) => {
                assert_eq!(got, exec_id);
                assert_eq!(payload, b"world");
            }
            other => panic!("không phải replay Output: {other:?}"),
        }
        // Stream trực tiếp tiếp tục sau Attach.
        backend.emit_output(&exec_id, Stream::Stdout, b"!");
        let (frame, payload) = host.read_frame();
        match frame {
            Frame::Event(Event::Output {
                offset: 11,
                stream: Stream::Stdout,
                ..
            }) => assert_eq!(payload, b"!"),
            other => panic!("không phải live Output: {other:?}"),
        }
        // Exit sau mọi Output.
        backend.emit_exit(
            &exec_id,
            ExitInfo {
                code: Some(0),
                signal: None,
                duration_ms: 12,
                timed_out: false,
            },
        );
        let (frame, _) = host.read_frame();
        match frame {
            Frame::Event(Event::Exit { exec_id: got, exit }) => {
                assert_eq!(got, exec_id);
                assert_eq!(exit.code, Some(0));
                assert_eq!(exit.duration_ms, 12);
            }
            other => panic!("không phải Exit: {other:?}"),
        }

        // Dừng client.
        stop.store(true, Ordering::SeqCst);
        drop(host);
        let code = client.join().expect("client thread");
        assert_eq!(code, 0);
        std::mem::forget(guard);
    }

    #[test]
    fn token_sai_thoat_voi_ma_3_va_khong_thu_lai() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().unwrap().to_string();

        let core = Arc::new(Core::new());
        let backend = Arc::new(FakeBackend::new());
        let backend_dyn: Arc<dyn Backend> = backend.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let mut config = ClientConfig::new(addr, "token-sai", "session-1");
        config.reconnect_backoff = (5, 50);

        let client = thread::spawn(move || run_client(&config, backend_dyn, core, stop));

        let (stream, _) = listener.accept().expect("accept");
        let mut host = HostConn::new(stream);
        host.expect_hello(0);
        host.send(
            &Frame::HelloAck(HelloAck {
                accepted: false,
                reason: Some("token sai".into()),
            }),
            b"",
        );
        drop(host);

        let code = client.join().expect("client thread");
        assert_eq!(code, 3);

        // Không nối lại lần nữa.
        listener.set_nonblocking(true).unwrap();
        assert!(listener.accept().is_err());
    }
}
