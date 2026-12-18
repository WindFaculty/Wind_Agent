//! Giao thức giữa host (runtime-host, `windagent-vm::guestd`) và
//! `windagent-guestd` — daemon dài hạn chạy trong guest microVM (G6 agent-vm).
//!
//! Đây là HỢP ĐỒNG CỐ ĐỊNH cho các worker: không đổi tên, kiểu hay ý nghĩa
//! trường mà không qua lead. Ý tưởng học từ `cua.env.v1` Process/Filesystem
//! (trycua/cua, MIT): tiến trình tách khỏi kết nối, nhiều tiến trình đồng thời,
//! ledger output có offset để nối lại, idempotency theo `request_id`.
//!
//! # Kênh truyền
//! Guest tự nối NGƯỢC về host qua TCP tới `WINDAGENT_GUESTD_ADDR`
//! (gateway của lưới guest, vd. `10.0.0.1:<port>`; cổng được mở riêng trong
//! chính sách mạng như `screen_port`). Kết nối đầu tiên gửi [`Hello`] kèm token
//! phiên; host so khớp hằng thời gian rồi trả [`HelloAck`]. Mất kết nối thì
//! guest nối lại với backoff ([`RECONNECT_BACKOFF_MS`]); các exec vẫn chạy và
//! output nằm trong ledger để host [`Op::Attach`] lại từ offset.
//! Tầng truyền được tách riêng để sau này đổi sang virtio-vsock.
//!
//! # Khung (frame)
//! `[u32 BE header_len][u32 BE payload_len][header JSON][payload bytes]`.
//! Header là một [`Frame`] (JSON); payload là byte thô (output, stdin) hoặc
//! rỗng. Giới hạn [`MAX_HEADER_BYTES`], [`MAX_PAYLOAD_BYTES`]; vượt giới hạn là
//! lỗi giao thức và bên nhận đóng kết nối.

use serde::{Deserialize, Serialize};

/// Phiên bản giao thức. Tăng khi đổi không tương thích.
pub const PROTO_VERSION: u32 = 1;
/// Header JSON tối đa của một khung.
pub const MAX_HEADER_BYTES: usize = 1024 * 1024;
/// Payload tối đa của một khung (output được chia khúc nhỏ hơn).
pub const MAX_PAYLOAD_BYTES: usize = 4 * 1024 * 1024;
/// Khúc output tối đa daemon gửi trong một [`Event::Output`].
pub const OUTPUT_CHUNK_BYTES: usize = 64 * 1024;
/// Dung lượng ring buffer mỗi luồng (stdout/stderr) của mỗi exec trong ledger.
pub const OUTPUT_RING_BYTES: usize = 2 * 1024 * 1024;
/// Số exec đã kết thúc giữ lại trong ledger (cũ nhất bị quên trước).
pub const FINISHED_EXECS_KEPT: usize = 64;
/// Số exec chạy đồng thời tối đa; vượt thì [`ErrorCode::Busy`].
pub const MAX_RUNNING_EXECS: usize = 32;
/// Backoff nối lại của guest: bắt đầu, nhân đôi, trần.
pub const RECONNECT_BACKOFF_MS: (u64, u64) = (100, 2000);
/// Host không nhận `Hello` hợp lệ trong thời gian này thì đóng kết nối.
pub const HELLO_TIMEOUT_MS: u64 = 5000;
/// Số đường dẫn tối đa trong một tập thay đổi; vượt thì `overflow = true`.
pub const MAX_DIRTY_PATHS: usize = 20_000;

/// Biến môi trường dịch vụ guestd nhận khi khởi chạy.
pub const ENV_ADDR: &str = "WINDAGENT_GUESTD_ADDR";
pub const ENV_TOKEN: &str = "WINDAGENT_GUESTD_TOKEN";
pub const ENV_SESSION: &str = "WINDAGENT_GUESTD_SESSION";
/// Tên dịch vụ nền nvx chạy guestd.
pub const SERVICE_NAME: &str = "guestd";
/// Đường dẫn tương đối trong thư mục chia sẻ `work\` nơi host đặt binary
/// guestd (thư mục `.windagent` không bị manifest/nhập theo dõi).
pub const SHARE_BINARY_REL: &str = ".windagent/bin/windagent-guestd";

// ---------------------------------------------------------------- bắt tay

/// Khung đầu tiên guest gửi sau khi nối TCP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub proto_version: u32,
    /// Token phiên (64 hex) host cấp qua [`ENV_TOKEN`].
    pub token: String,
    /// Session id host cấp qua [`ENV_SESSION`] (để host định tuyến/ghi log).
    pub session_id: String,
    pub guestd_version: String,
    /// Định danh lần boot của guest (`/proc/sys/kernel/random/boot_id`):
    /// đổi nghĩa là VM đã boot lại và ledger cũ không còn.
    pub boot_id: String,
    /// Số lần nối lại kể từ khi daemon khởi động (0 = lần đầu).
    pub reconnects: u32,
    pub capabilities: Vec<Capability>,
}

/// Năng lực daemon hỗ trợ (host chỉ dùng op tương ứng khi có).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    Exec,
    Pty,
    Watch,
    SyncCopy,
    Health,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloAck {
    pub accepted: bool,
    /// Lý do từ chối (token sai, sai phiên bản...). Host đóng kết nối sau đó.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

// ---------------------------------------------------------------- khung

/// Header JSON của một khung. `payload` đi kèm ngoài JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Frame {
    Hello(Hello),
    HelloAck(HelloAck),
    /// Host → guest. `id` do host cấp, tăng dần, duy nhất trên kết nối.
    Request {
        id: u64,
        op: Op,
    },
    /// Guest → host, trả lời đúng một `Request`.
    Response {
        id: u64,
        result: OpResult,
    },
    /// Guest → host, không gắn request (output, exit).
    Event(Event),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum OpResult {
    Ok(Reply),
    Err(OpError),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpError {
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    NotFound,
    InvalidArgument,
    /// Quá [`MAX_RUNNING_EXECS`] hoặc tài nguyên tạm hết.
    Busy,
    Unsupported,
    Internal,
}

// ---------------------------------------------------------------- op

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// Chạy lệnh `/bin/sh -c <command>` trong process group riêng
    /// (`setsid`), tách khỏi kết nối: mất kết nối không giết tiến trình.
    /// Output được stream ngay bằng [`Event::Output`] và lưu ledger.
    /// Idempotent theo `request_id`: gửi lại cùng `request_id` trả về exec cũ.
    Spawn(SpawnRequest),
    /// Ghi stdin; payload của khung là dữ liệu. `close = true` đóng stdin
    /// sau khi ghi. Exec không mở stdin → `InvalidArgument`.
    WriteStdin {
        exec_id: String,
        close: bool,
    },
    /// Gửi tín hiệu tới cả process group của exec.
    Signal {
        exec_id: String,
        signal: Signal,
    },
    /// Đổi kích thước PTY (chỉ exec có `pty`).
    Resize {
        exec_id: String,
        rows: u16,
        cols: u16,
    },
    /// Phát lại output từ offset (theo byte của từng luồng) rồi tiếp tục
    /// stream trực tiếp; dùng sau khi nối lại. Nếu offset đã rơi khỏi ring
    /// thì phát từ byte cũ nhất còn giữ và báo `dropped_*`.
    Attach {
        exec_id: String,
        stdout_offset: u64,
        stderr_offset: u64,
    },
    /// Danh sách exec đang chạy + đã kết thúc còn trong ledger.
    ListExecs,
    /// Bỏ exec đã kết thúc khỏi ledger (giải phóng buffer).
    Forget {
        exec_id: String,
    },
    /// Bắt đầu theo dõi thay đổi tệp dưới `root` (inotify đệ quy; dự phòng
    /// quét định kỳ). Bỏ qua thư mục có tên trong `exclude_dirs` ở mọi cấp.
    WatchStart {
        root: String,
        exclude_dirs: Vec<String>,
    },
    /// Lấy và XÓA tập đường dẫn (tương đối `root`) đã đổi từ lần lấy trước.
    DrainChanges {
        watch_id: String,
    },
    WatchStop {
        watch_id: String,
    },
    /// Sao chép trong guest giữa hai cây (vd. `/work` ↔ `/tmp/work`):
    /// từng đường dẫn tương đối trong `paths` được sao từ `src_root` sang
    /// `dst_root` (giữ mode, tạo thư mục cha, symlink sao dạng symlink);
    /// đường dẫn trong `delete` bị xóa ở `dst_root`. Đường dẫn tuyệt đối,
    /// có `..` hay thành phần rỗng → lỗi theo từng mục, không dừng cả lô.
    SyncCopy(SyncCopyRequest),
    Health,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpawnRequest {
    /// Khóa idempotency do host sinh (uuid).
    pub request_id: String,
    pub command: String,
    pub cwd: String,
    #[serde(default)]
    pub env: Vec<(String, String)>,
    /// Giữ stdin mở để host ghi sau (`WriteStdin`); `false` = stdin là /dev/null.
    #[serde(default)]
    pub stdin: bool,
    /// Chạy trong PTY (stdout và stderr gộp vào luồng stdout).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pty: Option<PtySize>,
    /// Hết hạn thì daemon gửi SIGTERM cho group, sau 2 s SIGKILL, và
    /// `Exit.timed_out = true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// Nhãn tự do của host (vd. tool_call_id) để nhận lại exec khi nối lại.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtySize {
    pub rows: u16,
    pub cols: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Signal {
    Int,
    Term,
    Kill,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncCopyRequest {
    pub src_root: String,
    pub dst_root: String,
    pub paths: Vec<String>,
    #[serde(default)]
    pub delete: Vec<String>,
}

// ---------------------------------------------------------------- reply

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reply", rename_all = "snake_case")]
pub enum Reply {
    Spawned {
        exec_id: String,
        pid: u32,
        /// `true` nếu `request_id` đã có và đây là exec cũ.
        existing: bool,
    },
    Done,
    Attached {
        state: ExecState,
        dropped_stdout: u64,
        dropped_stderr: u64,
    },
    Execs {
        execs: Vec<ExecRecord>,
    },
    Watching {
        watch_id: String,
    },
    Changes {
        paths: Vec<String>,
        /// Tràn ([`MAX_DIRTY_PATHS`] hoặc inotify overflow): host phải đồng
        /// bộ toàn cây.
        overflow: bool,
    },
    Synced(SyncCopyResult),
    Health(HealthInfo),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecRecord {
    pub exec_id: String,
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    pub pid: u32,
    pub command: String,
    pub cwd: String,
    pub started_ms: u64,
    pub state: ExecState,
    /// Tổng byte đã sinh của mỗi luồng (offset kế tiếp).
    pub stdout_len: u64,
    pub stderr_len: u64,
    pub pty: bool,
    pub stdin_open: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ExecState {
    Running,
    Exited(ExitInfo),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExitInfo {
    /// Mã thoát; `None` nếu chết vì tín hiệu.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<i32>,
    pub duration_ms: u64,
    pub timed_out: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncCopyResult {
    pub copied: u64,
    pub deleted: u64,
    /// `(đường dẫn, lỗi)` cho từng mục thất bại.
    pub errors: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthInfo {
    pub uptime_ms: u64,
    pub running_execs: u32,
    pub mem_total_kib: u64,
    pub mem_available_kib: u64,
    pub load1_x100: u32,
    pub online_cpus: u32,
}

// ---------------------------------------------------------------- event

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// Một khúc output; payload của khung là dữ liệu. `offset` = vị trí byte
    /// đầu khúc trong luồng (tăng liên tục, không reset khi nối lại).
    Output {
        exec_id: String,
        stream: Stream,
        offset: u64,
    },
    /// Exec kết thúc. Gửi SAU mọi `Output` của exec đó.
    Exit { exec_id: String, exit: ExitInfo },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stream {
    Stdout,
    Stderr,
}

// ---------------------------------------------------------------- mã hóa khung

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameError {
    HeaderTooLarge(usize),
    PayloadTooLarge(usize),
    Json(String),
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FrameError::HeaderTooLarge(n) => write!(f, "header khung quá lớn: {n} byte"),
            FrameError::PayloadTooLarge(n) => write!(f, "payload khung quá lớn: {n} byte"),
            FrameError::Json(e) => write!(f, "header khung không phải JSON hợp lệ: {e}"),
        }
    }
}

impl std::error::Error for FrameError {}

/// Mã hóa một khung thành byte để ghi ra socket.
pub fn encode_frame(frame: &Frame, payload: &[u8]) -> Result<Vec<u8>, FrameError> {
    let header = serde_json::to_vec(frame).map_err(|e| FrameError::Json(e.to_string()))?;
    if header.len() > MAX_HEADER_BYTES {
        return Err(FrameError::HeaderTooLarge(header.len()));
    }
    if payload.len() > MAX_PAYLOAD_BYTES {
        return Err(FrameError::PayloadTooLarge(payload.len()));
    }
    let mut out = Vec::with_capacity(8 + header.len() + payload.len());
    out.extend_from_slice(&(header.len() as u32).to_be_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(&header);
    out.extend_from_slice(payload);
    Ok(out)
}

/// Bộ giải mã tăng dần: đẩy byte đọc được vào, lấy ra từng khung hoàn chỉnh.
#[derive(Debug, Default)]
pub struct FrameDecoder {
    buf: Vec<u8>,
}

impl FrameDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// `Ok(None)` = chưa đủ byte cho một khung. Lỗi = vi phạm giao thức (đóng
    /// kết nối); trạng thái bộ giải mã sau lỗi không còn dùng được.
    pub fn next_frame(&mut self) -> Result<Option<(Frame, Vec<u8>)>, FrameError> {
        if self.buf.len() < 8 {
            return Ok(None);
        }
        let header_len = u32::from_be_bytes(self.buf[0..4].try_into().expect("4 byte")) as usize;
        let payload_len = u32::from_be_bytes(self.buf[4..8].try_into().expect("4 byte")) as usize;
        if header_len > MAX_HEADER_BYTES {
            return Err(FrameError::HeaderTooLarge(header_len));
        }
        if payload_len > MAX_PAYLOAD_BYTES {
            return Err(FrameError::PayloadTooLarge(payload_len));
        }
        let total = 8 + header_len + payload_len;
        if self.buf.len() < total {
            return Ok(None);
        }
        let frame: Frame = serde_json::from_slice(&self.buf[8..8 + header_len])
            .map_err(|e| FrameError::Json(e.to_string()))?;
        let payload = self.buf[8 + header_len..total].to_vec();
        self.buf.drain(..total);
        Ok(Some((frame, payload)))
    }
}

/// Kiểm tra đường dẫn tương đối dùng trong `SyncCopy`/`DrainChanges`:
/// không rỗng, không tuyệt đối, không `..`/`.`/thành phần rỗng, không NUL,
/// không `\`. Hai phía dùng chung để từ chối giống nhau.
pub fn valid_relative_path(path: &str) -> bool {
    if path.is_empty() || path.starts_with('/') || path.contains('\0') || path.contains('\\') {
        return false;
    }
    path.split('/')
        .all(|part| !part.is_empty() && part != "." && part != "..")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(frame: Frame, payload: &[u8]) {
        let bytes = encode_frame(&frame, payload).expect("encode");
        let mut dec = FrameDecoder::new();
        // Đẩy từng byte một để thử ranh giới khung bất kỳ.
        let mut got = None;
        for b in &bytes {
            dec.push(std::slice::from_ref(b));
            if let Some(f) = dec.next_frame().expect("decode") {
                got = Some(f);
            }
        }
        let (f, p) = got.expect("đủ một khung");
        assert_eq!(f, frame);
        assert_eq!(p, payload);
        assert!(dec.next_frame().expect("rỗng").is_none());
    }

    #[test]
    fn khung_khu_hoi_cho_moi_loai() {
        roundtrip(
            Frame::Hello(Hello {
                proto_version: PROTO_VERSION,
                token: "ab".repeat(32),
                session_id: "s1".into(),
                guestd_version: "0.1.0".into(),
                boot_id: "b".into(),
                reconnects: 0,
                capabilities: vec![Capability::Exec, Capability::Watch],
            }),
            b"",
        );
        roundtrip(
            Frame::Request {
                id: 7,
                op: Op::Spawn(SpawnRequest {
                    request_id: "r1".into(),
                    command: "echo hi".into(),
                    cwd: "/tmp/work".into(),
                    env: vec![("A".into(), "1".into())],
                    stdin: true,
                    pty: Some(PtySize { rows: 24, cols: 80 }),
                    timeout_ms: Some(1000),
                    tag: Some("call_1".into()),
                }),
            },
            b"",
        );
        roundtrip(
            Frame::Request {
                id: 8,
                op: Op::WriteStdin {
                    exec_id: "e1".into(),
                    close: true,
                },
            },
            b"input\n",
        );
        roundtrip(
            Frame::Response {
                id: 7,
                result: OpResult::Ok(Reply::Spawned {
                    exec_id: "e1".into(),
                    pid: 42,
                    existing: false,
                }),
            },
            b"",
        );
        roundtrip(
            Frame::Response {
                id: 9,
                result: OpResult::Err(OpError {
                    code: ErrorCode::NotFound,
                    message: "không có exec".into(),
                }),
            },
            b"",
        );
        roundtrip(
            Frame::Event(Event::Output {
                exec_id: "e1".into(),
                stream: Stream::Stderr,
                offset: 10,
            }),
            &[0, 159, 146, 150],
        );
        roundtrip(
            Frame::Event(Event::Exit {
                exec_id: "e1".into(),
                exit: ExitInfo {
                    code: None,
                    signal: Some(15),
                    duration_ms: 5,
                    timed_out: true,
                },
            }),
            b"",
        );
    }

    #[test]
    fn hai_khung_lien_nhau_trong_mot_lan_doc() {
        let mut bytes = encode_frame(
            &Frame::Request {
                id: 1,
                op: Op::ListExecs,
            },
            b"",
        )
        .unwrap();
        bytes.extend(
            encode_frame(
                &Frame::Request {
                    id: 2,
                    op: Op::Health,
                },
                b"x",
            )
            .unwrap(),
        );
        let mut dec = FrameDecoder::new();
        dec.push(&bytes);
        assert!(matches!(
            dec.next_frame().unwrap(),
            Some((Frame::Request { id: 1, .. }, _))
        ));
        assert!(
            matches!(dec.next_frame().unwrap(), Some((Frame::Request { id: 2, .. }, p)) if p == b"x")
        );
        assert!(dec.next_frame().unwrap().is_none());
    }

    #[test]
    fn tu_choi_khung_qua_lon_va_json_hong() {
        let mut dec = FrameDecoder::new();
        dec.push(&((MAX_HEADER_BYTES as u32) + 1).to_be_bytes());
        dec.push(&0u32.to_be_bytes());
        assert!(matches!(
            dec.next_frame(),
            Err(FrameError::HeaderTooLarge(_))
        ));

        let mut dec = FrameDecoder::new();
        dec.push(&2u32.to_be_bytes());
        dec.push(&((MAX_PAYLOAD_BYTES as u32) + 1).to_be_bytes());
        assert!(matches!(
            dec.next_frame(),
            Err(FrameError::PayloadTooLarge(_))
        ));

        let mut dec = FrameDecoder::new();
        dec.push(&2u32.to_be_bytes());
        dec.push(&0u32.to_be_bytes());
        dec.push(b"{]");
        assert!(matches!(dec.next_frame(), Err(FrameError::Json(_))));

        assert!(matches!(
            encode_frame(
                &Frame::Request {
                    id: 1,
                    op: Op::Health
                },
                &vec![0; MAX_PAYLOAD_BYTES + 1]
            ),
            Err(FrameError::PayloadTooLarge(_))
        ));
    }

    #[test]
    fn duong_dan_tuong_doi_hop_le() {
        for ok in ["a", "a/b.txt", "src/.hidden", "dir/..x"] {
            assert!(valid_relative_path(ok), "{ok}");
        }
        for bad in [
            "",
            "/etc/passwd",
            "../x",
            "a/../b",
            "a//b",
            "./a",
            "a/.",
            "a\\b",
            "a\0b",
        ] {
            assert!(!valid_relative_path(bad), "{bad:?}");
        }
    }

    #[test]
    fn json_dung_ten_the_snake_case() {
        let v = serde_json::to_value(Frame::Request {
            id: 3,
            op: Op::Signal {
                exec_id: "e".into(),
                signal: Signal::Term,
            },
        })
        .unwrap();
        assert_eq!(v["kind"], "request");
        assert_eq!(v["op"]["op"], "signal");
        assert_eq!(v["op"]["signal"], "term");
    }
}
