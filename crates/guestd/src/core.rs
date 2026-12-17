//! Trạng thái chia sẻ của daemon: ledger, kết nối hiện tại (và các exec
//! đang stream tới nó), các watch cùng tập đường dẫn bẩn.
//!
//! `Core` cài [`ExecObserver`] và [`WatchObserver`] để backend đẩy output,
//! exit và thay đổi tệp vào ledger/kết nối một cách nhất quán: mọi khung gửi
//! ra đều đi qua kênh của kết nối đang hoạt động, dưới cùng một mutex với
//! ledger nên thứ tự `Output` trước `Exit` được giữ.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::mpsc::Sender;

use windagent_guestd_proto::{
    ErrorCode, Event, ExecState, ExitInfo, Frame, OUTPUT_CHUNK_BYTES, OpResult, Reply, Stream,
    encode_frame,
};

use crate::backend::{ExecObserver, WatchObserver};
use crate::dirty::DirtySet;
use crate::ledger::{Ledger, op_error};

/// Trạng thái một luồng của exec đang được stream tới kết nối hiện tại.
/// `Some(offset)` = offset kế tiếp cần gửi; `None` = không stream luồng đó.
#[derive(Debug, Clone)]
struct Attachment {
    stdout_next: Option<u64>,
    stderr_next: Option<u64>,
    exit_sent: bool,
}

struct ConnState {
    conn_id: u64,
    tx: Sender<Vec<u8>>,
    attachments: HashMap<String, Attachment>,
}

struct WatchSlot {
    dirty: DirtySet,
}

struct Inner {
    ledger: Ledger,
    conn: Option<ConnState>,
    next_conn_id: u64,
    watches: HashMap<String, WatchSlot>,
    next_watch_id: u64,
}

pub struct Core {
    inner: Mutex<Inner>,
}

impl Default for Core {
    fn default() -> Self {
        Self::new()
    }
}

fn send_frame(conn: &ConnState, frame: &Frame, payload: &[u8]) {
    match encode_frame(frame, payload) {
        Ok(bytes) => {
            // Kênh unbounded; lỗi chỉ khi luồng ghi đã dừng (kết nối mất).
            let _ = conn.tx.send(bytes);
        }
        Err(e) => eprintln!("[guestd] không mã hóa được khung: {e}"),
    }
}

fn send_output_chunks(
    conn: &ConnState,
    exec_id: &str,
    stream: Stream,
    start_offset: u64,
    bytes: &[u8],
) {
    let mut offset = start_offset;
    for chunk in bytes.chunks(OUTPUT_CHUNK_BYTES) {
        send_frame(
            conn,
            &Frame::Event(Event::Output {
                exec_id: exec_id.to_string(),
                stream,
                offset,
            }),
            chunk,
        );
        offset += chunk.len() as u64;
    }
}

impl Core {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                ledger: Ledger::new(),
                conn: None,
                next_conn_id: 1,
                watches: HashMap::new(),
                next_watch_id: 1,
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ------------------------------------------------------------ kết nối

    /// Đăng ký kết nối TCP hiện tại; trả `conn_id`. Mọi attachment cũ bị xóa.
    pub fn register_connection(&self, tx: Sender<Vec<u8>>) -> u64 {
        let mut inner = self.lock();
        let conn_id = inner.next_conn_id;
        inner.next_conn_id += 1;
        inner.conn = Some(ConnState {
            conn_id,
            tx,
            attachments: HashMap::new(),
        });
        conn_id
    }

    pub fn unregister_connection(&self, conn_id: u64) {
        let mut inner = self.lock();
        if inner.conn.as_ref().is_some_and(|c| c.conn_id == conn_id) {
            inner.conn = None;
        }
    }

    pub fn send_response(&self, conn_id: u64, id: u64, result: &OpResult) {
        let inner = self.lock();
        if let Some(conn) = inner.conn.as_ref().filter(|c| c.conn_id == conn_id) {
            send_frame(
                conn,
                &Frame::Response {
                    id,
                    result: result.clone(),
                },
                b"",
            );
        }
    }

    pub fn running_execs(&self) -> u32 {
        self.lock().ledger.running_count()
    }

    pub fn ledger_snapshot(&self) -> Vec<windagent_guestd_proto::ExecRecord> {
        self.lock().ledger.list()
    }

    // ------------------------------------------------------------ dispatch hỗ trợ

    pub fn with_ledger<T>(&self, f: impl FnOnce(&mut Ledger) -> T) -> T {
        let mut inner = self.lock();
        f(&mut inner.ledger)
    }

    pub fn next_watch_id(&self) -> String {
        let mut inner = self.lock();
        let id = format!("w-{}", inner.next_watch_id);
        inner.next_watch_id += 1;
        id
    }

    pub fn insert_watch(&self, watch_id: String) {
        let mut inner = self.lock();
        inner.watches.insert(
            watch_id,
            WatchSlot {
                dirty: DirtySet::new(),
            },
        );
    }

    pub fn remove_watch(&self, watch_id: &str) -> bool {
        self.lock().watches.remove(watch_id).is_some()
    }

    pub fn has_watch(&self, watch_id: &str) -> bool {
        self.lock().watches.contains_key(watch_id)
    }

    pub fn drain_watch(&self, watch_id: &str) -> Option<(Vec<String>, bool)> {
        let mut inner = self.lock();
        let slot = inner.watches.get_mut(watch_id)?;
        Some(slot.dirty.drain())
    }

    // ------------------------------------------------------------ exec

    /// Gắn exec vào kết nối hiện tại từ offset 0 (exec mới spawn) hoặc theo
    /// offset chỉ định (`Attach`), phát lại output/exits còn thiếu rồi stream tiếp.
    ///
    /// `response`: nếu `Some((request_id, result))`, gửi `Response` TRƯỚC mọi
    /// output phát lại. Với `Attach`, `result` đã chứa `dropped_*`/state tính
    /// từ cùng mutex nên không có khe hở với output đến đồng thời.
    pub fn attach_exec(
        &self,
        conn_id: u64,
        exec_id: &str,
        stdout_offset: u64,
        stderr_offset: u64,
        response: Option<(u64, OpResult)>,
    ) {
        let mut inner = self.lock();
        let Some(entry) = inner.ledger.get(exec_id) else {
            if let Some((id, _)) = response {
                // Không tìm thấy: trả lỗi nếu là Attach; spawn nội bộ bỏ qua.
                let err = op_error(ErrorCode::NotFound, format!("không có exec '{exec_id}'"));
                if let Some(conn) = inner.conn.as_ref().filter(|c| c.conn_id == conn_id) {
                    send_frame(
                        conn,
                        &Frame::Response {
                            id,
                            result: OpResult::Err(err),
                        },
                        b"",
                    );
                }
            }
            return;
        };

        let state = entry.record.state.clone();
        let (dropped_stdout, bytes_stdout) = entry.stdout.read_from(stdout_offset);
        let (dropped_stderr, bytes_stderr) = entry.stderr.read_from(stderr_offset);
        let total_stdout = entry.stdout.total_len();
        let total_stderr = entry.stderr.total_len();

        let Some(conn) = inner.conn.as_mut().filter(|c| c.conn_id == conn_id) else {
            // Kết nối đã mất trong lúc xử lý: chỉ cần ledger đã có dữ liệu.
            return;
        };

        if let Some((id, result)) = response {
            send_frame(conn, &Frame::Response { id, result }, b"");
        }

        let start_stdout = stdout_offset + dropped_stdout;
        let start_stderr = stderr_offset + dropped_stderr;
        send_output_chunks(conn, exec_id, Stream::Stdout, start_stdout, &bytes_stdout);
        send_output_chunks(conn, exec_id, Stream::Stderr, start_stderr, &bytes_stderr);

        match state {
            ExecState::Running => {
                conn.attachments.insert(
                    exec_id.to_string(),
                    Attachment {
                        stdout_next: Some(total_stdout),
                        stderr_next: Some(total_stderr),
                        exit_sent: false,
                    },
                );
            }
            ExecState::Exited(exit) => {
                conn.attachments.remove(exec_id);
                send_frame(
                    conn,
                    &Frame::Event(Event::Exit {
                        exec_id: exec_id.to_string(),
                        exit,
                    }),
                    b"",
                );
            }
        }
    }

    /// Xử lý `Attach`: tính phát lại và gửi `Response::Attached` + output +
    /// `Exit` (nếu đã kết thúc) trong cùng một lần khóa.
    pub fn handle_attach(
        &self,
        conn_id: u64,
        request_id: u64,
        exec_id: &str,
        stdout_offset: u64,
        stderr_offset: u64,
    ) {
        let mut inner = self.lock();
        let Some(entry) = inner.ledger.get(exec_id) else {
            let err = op_error(ErrorCode::NotFound, format!("không có exec '{exec_id}'"));
            if let Some(conn) = inner.conn.as_ref().filter(|c| c.conn_id == conn_id) {
                send_frame(
                    conn,
                    &Frame::Response {
                        id: request_id,
                        result: OpResult::Err(err),
                    },
                    b"",
                );
            }
            return;
        };

        let state = entry.record.state.clone();
        let (dropped_stdout, bytes_stdout) = entry.stdout.read_from(stdout_offset);
        let (dropped_stderr, bytes_stderr) = entry.stderr.read_from(stderr_offset);
        let total_stdout = entry.stdout.total_len();
        let total_stderr = entry.stderr.total_len();

        let Some(conn) = inner.conn.as_mut().filter(|c| c.conn_id == conn_id) else {
            return;
        };

        send_frame(
            conn,
            &Frame::Response {
                id: request_id,
                result: OpResult::Ok(Reply::Attached {
                    state: state.clone(),
                    dropped_stdout,
                    dropped_stderr,
                }),
            },
            b"",
        );

        let start_stdout = stdout_offset + dropped_stdout;
        let start_stderr = stderr_offset + dropped_stderr;
        send_output_chunks(conn, exec_id, Stream::Stdout, start_stdout, &bytes_stdout);
        send_output_chunks(conn, exec_id, Stream::Stderr, start_stderr, &bytes_stderr);

        match state {
            ExecState::Running => {
                conn.attachments.insert(
                    exec_id.to_string(),
                    Attachment {
                        stdout_next: Some(total_stdout),
                        stderr_next: Some(total_stderr),
                        exit_sent: false,
                    },
                );
            }
            ExecState::Exited(exit) => {
                conn.attachments.remove(exec_id);
                send_frame(
                    conn,
                    &Frame::Event(Event::Exit {
                        exec_id: exec_id.to_string(),
                        exit,
                    }),
                    b"",
                );
            }
        }
    }

    pub fn remove_attachment(&self, conn_id: u64, exec_id: &str) {
        let mut inner = self.lock();
        if let Some(conn) = inner.conn.as_mut().filter(|c| c.conn_id == conn_id) {
            conn.attachments.remove(exec_id);
        }
    }
}

impl ExecObserver for Core {
    fn output(&self, exec_id: &str, stream: Stream, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let mut inner = self.lock();
        let Inner { ledger, conn, .. } = &mut *inner;

        let Some(entry) = ledger.get_mut(exec_id) else {
            return;
        };
        let old_len = entry.append_output(stream, bytes);
        let total = match stream {
            Stream::Stdout => entry.record.stdout_len,
            Stream::Stderr => entry.record.stderr_len,
        };

        let Some(conn) = conn.as_mut() else {
            return;
        };
        let next = match conn.attachments.get(exec_id) {
            Some(att) => match stream {
                Stream::Stdout => att.stdout_next,
                Stream::Stderr => att.stderr_next,
            },
            None => return,
        };
        let Some(next) = next else {
            return;
        };
        if next >= total {
            return;
        }
        if next == old_len {
            // Bình thường: stream trực tiếp phần vừa ghi.
            if let Some(att) = conn.attachments.get_mut(exec_id) {
                match stream {
                    Stream::Stdout => att.stdout_next = Some(total),
                    Stream::Stderr => att.stderr_next = Some(total),
                }
            }
            send_output_chunks(conn, exec_id, stream, next, bytes);
            return;
        }
        // Attachment bị tụt lại: bù phần còn trong ring.
        let (dropped, data) = match stream {
            Stream::Stdout => ledger
                .get(exec_id)
                .map(|e| e.stdout.read_from(next))
                .unwrap_or((0, Vec::new())),
            Stream::Stderr => ledger
                .get(exec_id)
                .map(|e| e.stderr.read_from(next))
                .unwrap_or((0, Vec::new())),
        };
        if let Some(att) = conn.attachments.get_mut(exec_id) {
            match stream {
                Stream::Stdout => att.stdout_next = Some(total),
                Stream::Stderr => att.stderr_next = Some(total),
            }
        }
        let send_start = next + dropped;
        send_output_chunks(conn, exec_id, stream, send_start, &data);
    }

    fn exited(&self, exec_id: &str, exit: ExitInfo) {
        let mut inner = self.lock();
        let Inner { ledger, conn, .. } = &mut *inner;
        let evicted = ledger.mark_exited(exec_id, exit.clone());
        let Some(conn) = conn.as_mut() else {
            return;
        };
        for id in evicted {
            conn.attachments.remove(&id);
        }
        if let Some(att) = conn.attachments.get_mut(exec_id)
            && !att.exit_sent
        {
            att.exit_sent = true;
            send_frame(
                conn,
                &Frame::Event(Event::Exit {
                    exec_id: exec_id.to_string(),
                    exit,
                }),
                b"",
            );
        }
    }
}

impl WatchObserver for Core {
    fn paths_dirty(&self, watch_id: &str, paths: Vec<String>) {
        let mut inner = self.lock();
        if let Some(slot) = inner.watches.get_mut(watch_id) {
            slot.dirty.insert_many(paths);
        }
    }

    fn overflow(&self, watch_id: &str) {
        let mut inner = self.lock();
        if let Some(slot) = inner.watches.get_mut(watch_id) {
            slot.dirty.mark_overflow();
        }
    }
}
